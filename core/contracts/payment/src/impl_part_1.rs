//! PaymentContract entry points and helpers, part 1 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    /// Initializes the payment contract with a single admin and default multisig config.
    ///
    /// # Arguments
    /// * `admin` - The initial admin address
    ///
    /// # Panics
    /// Panics if the contract has already been initialized.
    pub fn initialize(env: Env, admin: Address) {
        admin.require_auth();
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::MultiSigConfig))
        {
            panic!("already initialized");
        }
        let config = MultiSigConfig {
            admins: Vec::from_array(&env, [admin.clone()]),
            required_signatures: 1,
            total_admins: 1,
            proposal_ttl: 604800,
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
        // Keep Admin key for backward compat
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::Admin), &admin);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::SchemaVersion),
            &INITIAL_SCHEMA_VERSION,
        );
        (AdminAdded { admin }).publish(&env);
    }

    /// Keeper maintenance (the issue's `batch_bump_critical_escrows_and_payments`;
    /// Soroban caps contract function names at 32 characters): extends storage
    /// for every payment in `ids` that still holds funds (`Pending`) so it
    /// outlives the payment's expiry plus the dispute grace period. Unknown and
    /// finished payments are skipped. Anyone may call it; it only extends TTLs.
    ///
    /// Returns how many payments were critical and bumped.
    ///
    /// # Errors
    /// `InvalidBatchSize` for more than [`MAX_TTL_BUMP_BATCH`] ids.
    pub fn batch_bump_critical(env: Env, ids: Vec<u64>) -> Result<u32, Error> {
        if ids.len() > MAX_TTL_BUMP_BATCH {
            return Err(Error::Basic(BasicError::InvalidBatchSize));
        }
        let mut bumped = 0u32;
        for payment_id in ids.iter() {
            if Self::keep_payment_alive(&env, payment_id) > 0 {
                bumped += 1;
            }
        }
        Ok(bumped)
    }

    /// Storage tier of a payment: `Pending` holds funds
    /// (`CriticalActiveLock`), a partial refund is still live
    /// (`StandardActive`), the rest are finished (`TerminalAuditRecord`).
    pub(crate) fn payment_storage_tier(status: &PaymentStatus) -> StorageTier {
        match status {
            PaymentStatus::Pending => StorageTier::CriticalActiveLock,
            PaymentStatus::PartialRefunded => StorageTier::StandardActive,
            PaymentStatus::Completed | PaymentStatus::Refunded | PaymentStatus::Cancelled => {
                StorageTier::TerminalAuditRecord
            }
        }
    }

    /// Payments are kept in instance storage, which shares one TTL. For a
    /// payment that still holds funds, extend that TTL so it outlives the
    /// payment's expiry plus [`PAYMENT_DISPUTE_GRACE_SECS`]. Returns the TTL
    /// target, or 0 when the payment is unknown or not critical.
    pub(crate) fn keep_payment_alive(env: &Env, payment_id: u64) -> u32 {
        let payment: Payment = match env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            Some(payment) => payment,
            None => return 0,
        };
        let tier = Self::payment_storage_tier(&payment.status);
        if tier != StorageTier::CriticalActiveLock {
            return 0;
        }
        storage::extend_instance_until(env, tier, payment.expires_at, PAYMENT_DISPUTE_GRACE_SECS)
    }

    /// Returns the current schema version of the contract storage.
    ///
    /// # Returns
    /// The current schema version as a `u32`.
    pub fn get_schema_version(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::SchemaVersion))
            .unwrap_or(INITIAL_SCHEMA_VERSION)
    }

    /// Migrates the contract storage schema to a target version.
    ///
    /// Every data transformation registered for the versions between the
    /// current schema version and `target_version` is executed **before**
    /// `target_version` is written to storage. If a single entry cannot be
    /// migrated the call returns `Error::Basic(BasicError::SchemaMigrationFailed)`
    /// and the whole transaction is reverted, so the stored version can never
    /// be bumped on top of partially migrated (or corrupted) state.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the migration (must be in the multisig admin list)
    /// * `target_version` - The schema version to migrate to
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin, the target version
    /// is not greater than the current version, multisig is not initialized, or a data
    /// migration step failed.
    pub fn migrate_schema(env: Env, admin: Address, target_version: u32) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        Self::require_no_migration_in_progress(&env)?;
        let current = Self::get_schema_version(env.clone());
        if current >= target_version {
            return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
        }

        // Issue #88: run every data migration first. `target_version` is only
        // persisted once all transformations have completed successfully.
        Self::run_data_migrations(&env, current, target_version)?;

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::SchemaVersion), &target_version);
        Ok(())
    }

    /// Runs the data transformations registered for every schema version step
    /// between `from_version` (exclusive) and `to_version` (inclusive).
    ///
    /// # Arguments
    /// * `from_version` - The currently stored schema version.
    /// * `to_version` - The requested schema version.
    ///
    /// # Returns
    /// `Ok(())` when all steps completed, or `SchemaMigrationFailed` if any
    /// entry could not be transformed (in which case the caller reverts).
    pub(crate) fn run_data_migrations(env: &Env, from_version: u32, to_version: u32) -> Result<(), Error> {
        let mut version = from_version;
        while version < to_version {
            let next_version = version + 1;
            // v2: every stored payment must be reachable through the customer
            // index, the merchant index and the paged merchant index. Versions
            // without a registered data transformation are no-ops.
            if next_version == 2 {
                Self::migrate_v1_to_v2(env)?;
            }
            // v3: the token whitelist moves from one instance `Vec` to
            // sharded persistent entries.
            if next_version == 3 {
                Self::migrate_v2_to_v3(env);
            }
            version = next_version;
        }
        Ok(())
    }

    /// v1 -> v2 data migration: backfills the per-customer and per-merchant
    /// payment indexes for payments stored before those indexes existed.
    ///
    /// # Returns
    /// `Ok(())` when every payment in `1..=PaymentKey::Counter` could be read
    /// and indexed, otherwise `SchemaMigrationFailed`.
    /// v2 -> v3: moves the legacy instance whitelist into sharded persistent
    /// storage. Idempotent; a contract that never had a whitelist is a no-op.
    pub(crate) fn migrate_v2_to_v3(env: &Env) {
        let legacy: Option<Vec<Address>> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AllowedTokens));
        if let Some(tokens) = legacy {
            Self::store_allowed_tokens(env, &tokens);
        }
    }

    pub(crate) fn migrate_v1_to_v2(env: &Env) -> Result<(), Error> {
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Counter))
            .unwrap_or(0);

        for payment_id in 1..=counter {
            Self::migrate_payment_v1_to_v2(env, payment_id)?;
        }

        Ok(())
    }

    /// v1 -> v2 for one payment: index it for its customer and merchant.
    /// Idempotent (the index helpers skip ids already present).
    pub(crate) fn migrate_payment_v1_to_v2(env: &Env, payment_id: u64) -> Result<(), Error> {
        let payment: Payment = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
            .ok_or(Error::Basic(BasicError::SchemaMigrationFailed))?;

        // Corrupted record: the id and the indexed party must agree.
        if payment.id != payment_id {
            return Err(Error::Basic(BasicError::SchemaMigrationFailed));
        }

        Self::index_payment_for_customer(env, &payment.customer, payment_id);
        Self::index_payment_for_merchant(env, &payment.merchant, payment_id);
        Ok(())
    }

    /// Appends `payment_id` to the customer's payment index when missing.
    pub(crate) fn index_payment_for_customer(env: &Env, customer: &Address, payment_id: u64) {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(
                customer.clone(),
            )))
            .unwrap_or(0);
        if Self::index_contains(
            env,
            count,
            |index| DataKey::Customer(CustomerDataKey::Payments(customer.clone(), index)),
            payment_id,
        ) {
            return;
        }
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Payments(customer.clone(), count)),
            &payment_id,
        );
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::PaymentCount(customer.clone())),
            &(count + 1),
        );
    }

    /// Appends `payment_id` to the merchant's flat and paged payment indexes
    /// when missing.
    pub(crate) fn index_payment_for_merchant(env: &Env, merchant: &Address, payment_id: u64) {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                merchant.clone(),
            )))
            .unwrap_or(0);
        if !Self::index_contains(
            env,
            count,
            |index| DataKey::Merchant(MerchantDataKey::Payments(merchant.clone(), index)),
            payment_id,
        ) {
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::Payments(merchant.clone(), count)),
                &payment_id,
            );
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::PaymentCount(merchant.clone())),
                &(count + 1),
            );
        }
        Self::index_payment_in_merchant_page(env, merchant, payment_id);
    }

    /// Number of payment ids stored per paged merchant index page.
    pub(crate) const MERCHANT_PAYMENT_PAGE_SIZE: u64 = 100;

    /// Appends `payment_id` to the merchant's paged payment index, starting a
    /// new page when the current one is full.
    pub(crate) fn index_payment_in_merchant_page(env: &Env, merchant: &Address, payment_id: u64) {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                merchant.clone(),
            )))
            .unwrap_or(0);
        let last_page = if total == 0 {
            0
        } else {
            (total - 1) / Self::MERCHANT_PAYMENT_PAGE_SIZE
        };
        let mut page: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                merchant.clone(),
                last_page,
            )))
            .unwrap_or_else(|| Vec::new(env));

        for i in 0..page.len() {
            if page.get(i) == Some(payment_id) {
                return;
            }
        }

        if page.len() as u64 >= Self::MERCHANT_PAYMENT_PAGE_SIZE {
            page = Vec::new(env);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                    merchant.clone(),
                    last_page + 1,
                )),
                &page,
            );
        }
        page.push_back(payment_id);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                merchant.clone(),
                last_page,
            )),
            &page,
        );
    }

    /// Returns `true` when `payment_id` is already stored in one of the `count`
    /// slots addressed by `key_at`.
    pub(crate) fn index_contains<F>(env: &Env, count: u64, key_at: F, payment_id: u64) -> bool
    where
        F: Fn(u64) -> DataKey,
    {
        if count == 0 {
            return false;
        }
        // Healthy indexes are append-only, so the newest slot is checked first.
        for index in (0..count).rev() {
            if env.storage().instance().get::<DataKey, u64>(&key_at(index)) == Some(payment_id) {
                return true;
            }
        }
        false
    }

    /// Migrates the schema to [`LATEST_SCHEMA_VERSION`] a batch of records at
    /// a time, so contracts with many records stay within Soroban's
    /// per-transaction CPU and write-entry limits.
    ///
    /// The first call creates a persistent [`MigrationCursor`] over payment
    /// ids `1..=payment counter` and blocks state-changing entry points with
    /// `MigrationInProgress`. Each call migrates at most `batch_size` records
    /// (capped at [`MAX_MIGRATION_BATCH`]) and advances the cursor. When the
    /// cursor passes the last record, the non-record steps run, the schema
    /// version is written and the guard is lifted. Every per-record step is
    /// idempotent, so retrying a batch is safe. Read-only queries keep working
    /// throughout.
    ///
    /// # Errors
    /// `NotAnAdmin`, `SchemaAlreadyAtTarget` (nothing to migrate),
    /// `InvalidMigrationBatch` for a batch size of 0, `SchemaMigrationFailed`
    /// for a corrupted record.
    pub fn migrate_schema_step(
        env: Env,
        admin: Address,
        batch_size: u32,
    ) -> Result<MigrationCursor, Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if batch_size == 0 {
            return Err(Error::Basic(BasicError::InvalidMigrationBatch));
        }

        let mut cursor = match Self::get_migration_cursor(env.clone()).filter(|c| !c.completed) {
            Some(cursor) => cursor,
            None => {
                let from_version = Self::get_schema_version(env.clone());
                if from_version >= LATEST_SCHEMA_VERSION {
                    return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
                }
                let target_max_id: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Payment(PaymentKey::Counter))
                    .unwrap_or(0);
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::MigrationInProgress), &true);
                MigrationCursor {
                    from_version,
                    to_version: LATEST_SCHEMA_VERSION,
                    next_record_id: 1,
                    target_max_id,
                    records_migrated: 0,
                    completed: false,
                }
            }
        };

        let batch = batch_size.min(MAX_MIGRATION_BATCH) as u64;
        let end = cursor
            .next_record_id
            .saturating_add(batch)
            .min(cursor.target_max_id.saturating_add(1));
        for payment_id in cursor.next_record_id..end {
            if cursor.from_version < 2 {
                Self::migrate_payment_v1_to_v2(&env, payment_id)?;
            }
            cursor.records_migrated += 1;
        }
        cursor.next_record_id = end;

        if cursor.next_record_id > cursor.target_max_id {
            // Steps that are not per record.
            if cursor.from_version < 3 {
                Self::migrate_v2_to_v3(&env);
            }
            cursor.completed = true;
            env.storage().instance().set(
                &DataKey::Config(ConfigKey::SchemaVersion),
                &cursor.to_version,
            );
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::MigrationInProgress));
        }
        storage::set_persistent(&env, &DataKey::Config(ConfigKey::MigrationCursor), &cursor);
        Ok(cursor)
    }

    /// Progress of the current (or last) batched migration, if any.
    pub fn get_migration_cursor(env: Env) -> Option<MigrationCursor> {
        storage::get_persistent(&env, &DataKey::Config(ConfigKey::MigrationCursor))
    }

    pub(crate) fn require_no_migration_in_progress(env: &Env) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&DataKey::Config(ConfigKey::MigrationInProgress))
            .unwrap_or(false)
        {
            return Err(Error::Basic(BasicError::MigrationInProgress));
        }
        Ok(())
    }

    /// Simulates a schema migration and returns an impact report without
    /// modifying any storage (Issue #89).
    ///
    /// The report includes the number of records that would be converted and a
    /// gas estimate for the migration, letting admins rehearse the migration
    /// against a live deployment before executing it for real.
    ///
    /// This function is read-only: calling it repeatedly with the same target
    /// version returns an identical report and never advances the schema
    /// version.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment.
    /// * `target_version` - The schema version the migration would move storage to.
    ///
    /// # Returns
    /// A `MigrationReport` describing the migration impact.
    pub fn dry_run_migrate_schema(env: Env, target_version: u32) -> MigrationReport {
        let current_version = Self::get_schema_version(env.clone());
        let payment_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Counter))
            .unwrap_or(0);
        let subscription_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Counter))
            .unwrap_or(0);
        let converted_records = payment_count.saturating_add(subscription_count);
        let gas_estimate = MIGRATION_BASE_GAS
            .saturating_add(MIGRATION_GAS_PER_RECORD.saturating_mul(converted_records));
        MigrationReport {
            current_version,
            target_version,
            converted_records,
            gas_estimate,
            dry_run: true,
        }
    }

    /// Sets the verification level for a specific merchant.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this change (must be in the multisig admin list)
    /// * `merchant` - The merchant whose verification level is being set
    /// * `level` - The new verification level to assign
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin or multisig is not initialized.
    pub fn set_merchant_verification_level(
        env: Env,
        admin: Address,
        merchant: Address,
        level: MerchantVerificationLevel,
    ) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::VerificationLevel(merchant)),
            &level,
        );

        Ok(())
    }

    /// Retrieves the verification level for a given merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    ///
    /// # Returns
    /// The merchant's verification level, defaulting to `Unverified` if not set.
    pub fn get_merchant_verification_level(
        env: Env,
        merchant: Address,
    ) -> MerchantVerificationLevel {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::VerificationLevel(
                merchant,
            )))
            .unwrap_or(MerchantVerificationLevel::Unverified)
    }

    /// Configures the transaction limits for a specific verification tier.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this change (must be in the multisig admin list)
    /// * `limits` - The tier limits to store, including the tier level and its associated limits
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin or multisig is not initialized.
    pub fn set_verification_tier_limits(
        env: Env,
        admin: Address,
        limits: VerificationTierLimits,
    ) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::VerificationTierLimit(limits.level.clone())),
            &limits,
        );

        Ok(())
    }

    /// Retrieves the transaction limits configured for a given verification tier.
    ///
    /// # Arguments
    /// * `level` - The verification tier level to query
    ///
    /// # Returns
    /// `Some(VerificationTierLimits)` if configured for the tier, or `None` otherwise.
    pub fn get_tier_limits(
        env: Env,
        level: MerchantVerificationLevel,
    ) -> Option<VerificationTierLimits> {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::VerificationTierLimit(
                level,
            )))
    }

    /// Returns the current multisig configuration.
    ///
    /// # Returns
    /// The `MultiSigConfig` containing admin list, required signatures, and proposal TTL.
    ///
    /// # Panics
    /// Panics if the multisig configuration has not been initialized.
    pub fn get_multisig_config(env: Env) -> MultiSigConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .expect("MultiSig not initialized")
    }

    /// Proposes a new admin action for multisig approval.
    ///
    /// # Arguments
    /// * `proposer` - The admin proposing the action (must be in the multisig admin list)
    /// * `action_type` - The type of action being proposed
    /// * `target` - The target address for the action
    /// * `data` - Arbitrary data payload for the action
    ///
    /// # Returns
    /// `Ok(proposal_id)` on success, or an error if the proposer is not an admin
    /// or multisig is not initialized.
    pub fn propose_action(
        env: Env,
        proposer: Address,
        action_type: ActionType,
        target: Address,
        data: Bytes,
    ) -> Result<String, Error> {
        proposer.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&proposer) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::LargePaymentCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::LargePaymentCounter), &counter);

        let proposal_id = PaymentContract::u64_to_string(&env, counter);
        let now = env.ledger().timestamp();

        let mut approvals = Vec::new(&env);
        approvals.push_back(proposer.clone());

        let proposal = AdminProposal {
            id: proposal_id.clone(),
            proposer: proposer.clone(),
            action_type: action_type.clone(),
            target,
            data,
            approvals,
            approval_count: 1,
            executed: false,
            rejected: false,
            created_at: now,
            expires_at: now + config.proposal_ttl,
        };

        env.storage().instance().set(
            &DataKey::State(StateDataKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        (ActionProposed {
            proposal_id: proposal_id.clone(),
            proposer,
            action_type,
        })
        .publish(&env);

        Ok(proposal_id)
    }

    /// Approves a pending admin proposal.
    ///
    /// # Arguments
    /// * `approver` - The admin approving the proposal (must be in the multisig admin list)
    /// * `proposal_id` - The ID of the proposal to approve
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the approver is not an admin, the proposal
    /// is not found, has already been executed/rejected, is expired, or was already approved
    /// by this admin.
    pub fn approve_action(env: Env, approver: Address, proposal_id: String) -> Result<(), Error> {
        approver.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&approver) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Proposal(ProposalError::NotFound))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Proposal(ProposalError::AlreadyExecuted));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Proposal(ProposalError::Expired));
        }

        if proposal.approvals.contains(&approver) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        proposal.approvals.push_back(approver.clone());
        proposal.approval_count += 1;

        env.storage().instance().set(
            &DataKey::State(StateDataKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        (ActionApproved {
            proposal_id,
            approver,
            approval_count: proposal.approval_count,
        })
        .publish(&env);

        Ok(())
    }

    /// Executes a fully approved admin proposal.
    ///
    /// # Arguments
    /// * `proposal_id` - The ID of the proposal to execute
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the proposal is not found, has already been
    /// executed/rejected, is expired, or has not reached the required signature threshold.
    pub fn execute_action(env: Env, proposal_id: String) -> Result<(), Error> {
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Proposal(ProposalError::NotFound))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Proposal(ProposalError::AlreadyExecuted));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Proposal(ProposalError::Expired));
        }

        if proposal.approval_count < config.required_signatures {
            return Err(Error::Proposal(ProposalError::ThresholdNotMet));
        }

        proposal.executed = true;
        env.storage().instance().set(
            &DataKey::State(StateDataKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        PaymentContract::dispatch_action(&env, &proposal)?;

        (ActionExecuted { proposal_id }).publish(&env);

        Ok(())
    }

    /// Rejects a pending admin proposal, preventing its execution.
    ///
    /// # Arguments
    /// * `rejecter` - The admin rejecting the proposal (must be in the multisig admin list)
    /// * `proposal_id` - The ID of the proposal to reject
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the rejecter is not an admin, the proposal
    /// is not found, or has already been executed/rejected.
    pub fn reject_action(env: Env, rejecter: Address, proposal_id: String) -> Result<(), Error> {
        rejecter.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&rejecter) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Proposal(ProposalError::NotFound))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Proposal(ProposalError::AlreadyExecuted));
        }

        proposal.rejected = true;
        env.storage().instance().set(
            &DataKey::State(StateDataKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        (ActionRejected {
            proposal_id,
            rejected_by: rejecter,
        })
        .publish(&env);

        Ok(())
    }

    /// Adds a new admin to the multisig configuration.
    ///
    /// # Arguments
    /// * `caller` - The existing admin adding the new admin (must be in the multisig admin list)
    /// * `new_admin` - The address of the new admin to add
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin or multisig is not initialized.
    /// No-op if the address is already an admin.
    pub fn add_admin(env: Env, caller: Address, new_admin: Address) -> Result<(), Error> {
        caller.require_auth();

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if !config.admins.contains(&new_admin) {
            config.admins.push_back(new_admin.clone());
            config.total_admins += 1;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
            (AdminAdded { admin: new_admin }).publish(&env);
        }

        Ok(())
    }

    /// Removes an admin from the multisig configuration.
    ///
    /// # Arguments
    /// * `caller` - The existing admin performing the removal (must be in the multisig admin list)
    /// * `admin` - The address of the admin to remove
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin, the target is not
    /// an admin, removing them would leave fewer admins than required signatures, or multisig
    /// is not initialized.
    pub fn remove_admin(env: Env, caller: Address, admin: Address) -> Result<(), Error> {
        caller.require_auth();

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if config.total_admins <= config.required_signatures {
            return Err(Error::Basic(BasicError::InsufficientAdmins));
        }

        let mut new_admins = Vec::new(&env);
        for a in config.admins.iter() {
            if a != admin {
                new_admins.push_back(a);
            }
        }

        if new_admins.len() == config.admins.len() {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        config.admins = new_admins;
        config.total_admins -= 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
        (AdminRemoved { admin }).publish(&env);

        Ok(())
    }

    /// Updates the required number of admin signatures for multisig proposals.
    ///
    /// # Arguments
    /// * `caller` - The admin updating the requirement (must be in the multisig admin list)
    /// * `required` - The new number of required signatures (must be > 0 and <= total admins)
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the caller is not an admin, the required count
    /// is invalid, or multisig is not initialized.
    pub fn update_required_signatures(
        env: Env,
        caller: Address,
        required: u32,
    ) -> Result<(), Error> {
        caller.require_auth();

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if required == 0 || required > config.total_admins {
            return Err(Error::Basic(BasicError::InsufficientAdmins));
        }

        config.required_signatures = required;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);

        Ok(())
    }

    /// Creates a new payment from a customer to a merchant.
    ///
    /// # Arguments
    /// * `customer` - The customer making the payment (must authorize)
    /// * `merchant` - The merchant receiving the payment
    /// * `amount` - The payment amount in base token units
    /// * `token` - The SPL token address for the payment
    /// * `currency` - The fiat currency associated with the payment
    /// * `expiration_duration` - Seconds until the payment expires (0 for no expiration)
    /// * `metadata` - Arbitrary metadata string for the payment
    ///
    /// # Returns
    /// `Ok(payment_id)` on success, or an error if the token is not allowed, currency is
    /// invalid, metadata is too large, the customer is flagged, rate limits are exceeded,
    /// or the contract is paused.
    pub fn create_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_payment")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        customer.require_auth();
        PaymentContract::do_create_payment(
            &env,
            customer,
            merchant,
            amount,
            token,
            currency,
            expiration_duration,
            metadata,
        )
    }

    /// Creates a payment without publishing the merchant vault at invoice creation.
    /// The commitment is SHA-256 of the vault address XDR followed by a 32-byte secret XDR.
    pub fn create_private_payment(
        env: Env,
        customer: Address,
        ephemeral_invoice_commitment: BytesN<32>,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_private_payment")?;
        customer.require_auth();
        let commitment_key = DataKey::Payment(PaymentKey::UsedPrivatePaymentCommitment(
            ephemeral_invoice_commitment.clone(),
        ));
        if env.storage().instance().has(&commitment_key) {
            return Err(Error::Payment(PaymentError::HashMismatch));
        }
        let payment_id = PaymentContract::do_create_payment(
            &env,
            customer,
            env.current_contract_address(),
            amount,
            token,
            currency,
            expiration_duration,
            metadata,
        )?;
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::PrivatePaymentCommitment(payment_id)),
            &EphemeralInvoiceRoute {
                ephemeral_invoice_commitment,
            },
        );
        env.storage().instance().set(&commitment_key, &true);
        Ok(payment_id)
    }

    /// Reveals and settles a private payment for its committed merchant vault.
    pub fn complete_private_payment(
        env: Env,
        vault: Address,
        secret: BytesN<32>,
        payment_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "complete_private_payment")?;
        vault.require_auth();
        Self::require_merchant_not_paused(&env, &vault)?;

        let route: EphemeralInvoiceRoute = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PrivatePaymentCommitment(
                payment_id,
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))?;
        let mut reveal = vault.clone().to_xdr(&env);
        reveal.append(&secret.to_xdr(&env));
        if env.crypto().sha256(&reveal).to_bytes() != route.ephemeral_invoice_commitment {
            return Err(Error::Payment(PaymentError::HashMismatch));
        }

        let payment_key = DataKey::Payment(PaymentKey::Data(payment_id));
        let mut payment: Payment = env
            .storage()
            .instance()
            .get(&payment_key)
            .ok_or(Error::Payment(PaymentError::NotFound))?;
        payment.merchant = vault.clone();
        env.storage().instance().set(&payment_key, &payment);
        env.storage()
            .instance()
            .remove(&DataKey::Payment(PaymentKey::PrivatePaymentCommitment(
                payment_id,
            )));

        let threshold = PaymentContract::get_large_payment_threshold(env.clone());
        if threshold > 0 && payment.amount > threshold {
            return PaymentContract::propose_large_payment(env, vault, payment_id);
        }

        PaymentContract::do_complete_payment(&env, payment_id)?;
        Self::accrue_relayer_stipend(&env, &vault, payment_id)?;
        Ok(())
    }

    /// Schedules a future payment by escrowing tokens until the scheduled time.
    ///
    /// # Arguments
    /// * `customer` - The customer scheduling the payment (must authorize)
    /// * `merchant` - The merchant who will receive the payment
    /// * `token` - The SPL token address for the payment
    /// * `amount` - The payment amount in base token units
    /// * `scheduled_at` - The ledger timestamp at which the payment should be executed
    ///
    /// # Returns
    /// `Ok(payment_id)` on success, or an error if the amount is non-positive, the scheduled
    /// time is in the past, or the contract is paused.
    pub fn schedule_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        amount: i128,
        scheduled_at: u64,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "schedule_payment")?;
        customer.require_auth();
        if amount <= 0 {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        let now = env.ledger().timestamp();
        if scheduled_at <= now {
            return Err(Error::Payment(PaymentError::InvalidScheduleTime));
        }
        if !Self::is_token_allowed(&env, &token) {
            return Err(Error::Payment(PaymentError::TokenNotAllowed));
        }

        let token_client = token::Client::new(&env, &token);
        let contract_address = env.current_contract_address();
        token_client.transfer_from(&contract_address, &customer, &contract_address, &amount);

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ScheduledPaymentCounter))
            .unwrap_or(0);
        let payment_id = counter + 1;
        let scheduled = ScheduledPayment {
            payment_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            token: token.clone(),
            amount,
            scheduled_at,
            executed: false,
            cancelled: false,
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::ScheduledPayment(payment_id)),
            &scheduled,
        );
        env.storage().instance().set(
            &DataKey::State(StateDataKey::ScheduledPaymentCounter),
            &payment_id,
        );
        Self::increase_token_liability(&env, &token, amount);

        (PaymentCreated {
            payment_id,
            customer,
            merchant,
            amount,
        })
        .publish(&env);

        // Funds are now held: storage must outlive the payment's deadline.
        Self::keep_payment_alive(&env, payment_id);

        Ok(payment_id)
    }

    /// Executes a previously scheduled payment once its scheduled time has passed.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the scheduled payment to execute
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, has been cancelled,
    /// was already executed, is not yet due, the customer is flagged, spend limits are
    /// exceeded, or the contract is paused.
    pub fn execute_scheduled_payment(env: Env, payment_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "execute_scheduled_payment")?;
        let mut scheduled: ScheduledPayment = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ScheduledPayment(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;
        if scheduled.cancelled {
            return Err(Error::Payment(PaymentError::ScheduledPaymentCancelled));
        }
        if scheduled.executed {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }
        if env.ledger().timestamp() < scheduled.scheduled_at {
            return Err(Error::Payment(PaymentError::NotYetDue));
        }

        // Check customer spend limit (#282)
        PaymentContract::check_and_update_spend_limit(&env, &scheduled.customer, scheduled.amount)?;

        Self::settle_or_accumulate(
            &env,
            scheduled.merchant.clone(),
            scheduled.token.clone(),
            scheduled.amount,
        )?;
        Self::decrease_token_liability(&env, &scheduled.token, scheduled.amount);
        scheduled.executed = true;
        env.storage().instance().set(
            &DataKey::State(StateDataKey::ScheduledPayment(payment_id)),
            &scheduled,
        );
        Ok(())
    }

    /// Cancels a scheduled payment and refunds the escrowed tokens to the customer.
    ///
    /// # Arguments
    /// * `caller` - The customer who scheduled the payment, or an admin (must authorize)
    /// * `payment_id` - The ID of the scheduled payment to cancel
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, has already been
    /// executed or cancelled, the caller is unauthorized, or the contract is paused.
    pub fn cancel_scheduled_payment(
        env: Env,
        caller: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "cancel_scheduled_payment")?;
        caller.require_auth();
        let mut scheduled: ScheduledPayment = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ScheduledPayment(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;
        if scheduled.executed {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }
        if scheduled.cancelled {
            return Err(Error::Payment(PaymentError::ScheduledPaymentCancelled));
        }
        if caller != scheduled.customer {
            let stored_admin: Address = env
                .storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::Admin))
                .ok_or(Error::Basic(BasicError::Unauthorized))?;
            if caller != stored_admin {
                return Err(Error::Basic(BasicError::Unauthorized));
            }
        }

        let token_client = token::Client::new(&env, &scheduled.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&contract_address, &scheduled.customer, &scheduled.amount);
        Self::decrease_token_liability(&env, &scheduled.token, scheduled.amount);
        scheduled.cancelled = true;
        env.storage().instance().set(
            &DataKey::State(StateDataKey::ScheduledPayment(payment_id)),
            &scheduled,
        );
        Ok(())
    }

    /// Retrieves the details of a scheduled payment.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the scheduled payment to retrieve
    ///
    /// # Returns
    /// `Ok(ScheduledPayment)` on success, or `Error::Payment(NotFound)` if not found.
    pub fn get_scheduled_payment(env: Env, payment_id: u64) -> Result<ScheduledPayment, Error> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ScheduledPayment(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))
    }

    pub(crate) fn settle_or_accumulate(
        env: &Env,
        merchant: Address,
        token: Address,
        amount: i128,
    ) -> Result<(), Error> {
        // If merchant has a payout schedule for this token and it's not Immediate, accumulate
        if let Some(mut schedule) =
            env.storage()
                .instance()
                .get::<DataKey, PayoutSchedule>(&DataKey::Merchant(
                    MerchantDataKey::PayoutSchedule(merchant.clone()),
                ))
        {
            if schedule.token == token && schedule.frequency != PayoutFrequency::Immediate {
                schedule.accumulated += amount;
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::PayoutSchedule(merchant.clone())),
                    &schedule,
                );
                Self::increase_token_liability(env, &token, amount);
                return Ok(());
            }
        }

        // Otherwise perform immediate transfer
        let token_client = token::Client::new(env, &token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&contract_address, &merchant, &amount);
        Ok(())
    }

    /// Configures a merchant's payout schedule for accumulating payments before settlement.
    ///
    /// # Arguments
    /// * `merchant` - The merchant configuring the payout schedule (must authorize)
    /// * `frequency` - How often payouts should occur (Immediate, Daily, Weekly, Monthly)
    /// * `token` - The SPL token address to accumulate for payouts
    ///
    /// # Returns
    /// `Ok(())` on success.
    pub fn set_payout_schedule(
        env: Env,
        merchant: Address,
        frequency: PayoutFrequency,
        token: Address,
    ) -> Result<(), Error> {
        merchant.require_auth();
        let now = env.ledger().timestamp();
        let next = match frequency {
            PayoutFrequency::Immediate => now,
            PayoutFrequency::Daily => now + SECONDS_PER_DAY,
            PayoutFrequency::Weekly => now + SECONDS_PER_DAY * 7,
            PayoutFrequency::Monthly => now + SECONDS_PER_DAY * 30,
        };
        let schedule = PayoutSchedule {
            merchant: merchant.clone(),
            token: token.clone(),
            frequency,
            next_payout_at: next,
            accumulated: 0,
        };
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::PayoutSchedule(merchant)),
            &schedule,
        );
        Ok(())
    }

    /// Retrieves the payout schedule configuration for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    ///
    /// # Returns
    /// `Some(PayoutSchedule)` if configured, or `None` otherwise.
    pub fn get_payout_schedule(env: Env, merchant: Address) -> Option<PayoutSchedule> {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PayoutSchedule(
                merchant,
            )))
    }

    /// Triggers an accumulated payout for a merchant, transferring held funds.
    ///
    /// # Arguments
    /// * `merchant` - The merchant requesting the payout (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payout schedule is not found, the payout
    /// period has not elapsed, or there is nothing to settle.
    pub fn trigger_scheduled_payout(env: Env, merchant: Address) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        merchant.require_auth();
        let mut schedule: PayoutSchedule = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PayoutSchedule(
                merchant.clone(),
            )))
            .ok_or(Error::Payment(PaymentError::PayoutScheduleNotFound))?;
        let now = env.ledger().timestamp();
        if now < schedule.next_payout_at {
            return Err(Error::Payment(PaymentError::PayoutNotYetDue));
        }
        if schedule.accumulated == 0 {
            return Err(Error::Payment(PaymentError::NothingToSettle));
        }

        // Issue #109: Checks-Effects-Interactions (CEI) pattern
        // Effect: Update internal accounting balances and payout schedule before external token transfer
        let payout_amount = schedule.accumulated;
        schedule.accumulated = 0;
        let period = match schedule.frequency {
            PayoutFrequency::Immediate => SECONDS_PER_DAY,
            PayoutFrequency::Daily => SECONDS_PER_DAY,
            PayoutFrequency::Weekly => SECONDS_PER_DAY * 7,
            PayoutFrequency::Monthly => SECONDS_PER_DAY * 30,
        };
        schedule.next_payout_at = schedule.next_payout_at + period;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::PayoutSchedule(merchant.clone())),
            &schedule,
        );
        Self::decrease_token_liability(&env, &schedule.token, payout_amount);

        // Interaction: External token transfer
        let token_client = token::Client::new(&env, &schedule.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&contract_address, &merchant, &payout_amount);
        Ok(())
    }

    /// Returns the accumulated token balance for a merchant's payout schedule.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    ///
    /// # Returns
    /// The accumulated balance in base token units, or 0 if no payout schedule exists.
    pub fn get_accumulated_balance(env: Env, merchant: Address) -> i128 {
        env.storage()
            .instance()
            .get::<DataKey, PayoutSchedule>(&DataKey::Merchant(MerchantDataKey::PayoutSchedule(
                merchant,
            )))
            .map(|s: PayoutSchedule| s.accumulated)
            .unwrap_or(0)
    }

    /// Detect structuring / smurfing: accumulate the payer's payment volume within
    /// a rolling window and flag when the total would have triggered `LargePaymentProposal`
    /// if it had been sent as a single payment.
    ///
    /// Window size defaults to 3600 seconds (1 hour); configurable via the same
    /// `large_payment_threshold` that governs single-payment timelocks.
    pub(crate) fn check_velocity_structuring(
        env: &Env,
        customer: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        let threshold = PaymentContract::get_large_payment_threshold(env.clone());
        // If no threshold is configured, structuring detection is disabled.
        if threshold <= 0 {
            return Ok(());
        }

        let now = env.ledger().timestamp();
        // Rolling window: 1 hour (3600 seconds).
        const VELOCITY_WINDOW_SECONDS: u64 = 3600;

        let window_start: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::VelocityWindowStart(
                customer.clone(),
            )))
            .unwrap_or(0);

        let window_volume: i128 = if now.saturating_sub(window_start) < VELOCITY_WINDOW_SECONDS {
            // Still within the rolling window — accumulate.
            env.storage()
                .instance()
                .get(&DataKey::Customer(CustomerDataKey::VelocityWindowVolume(
                    customer.clone(),
                )))
                .unwrap_or(0)
        } else {
            // Window has expired — start fresh.
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::VelocityWindowStart(customer.clone())),
                &now,
            );
            0
        };

        let new_volume = window_volume.saturating_add(amount);

        if new_volume > threshold {
            return Err(Error::Feature(FeatureError::StructuringDetected));
        }

        // Persist updated window state.
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::VelocityWindowVolume(customer.clone())),
            &new_volume,
        );
        if window_start == 0 || now.saturating_sub(window_start) >= VELOCITY_WINDOW_SECONDS {
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::VelocityWindowStart(customer.clone())),
                &now,
            );
        }

        Ok(())
    }

    pub(crate) fn do_create_payment(
        env: &Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
    ) -> Result<u64, Error> {
        Self::require_merchant_not_paused(env, &merchant)?;
        if !PaymentContract::is_token_allowed(env, &token) {
            return Err(Error::Payment(PaymentError::TokenNotAllowed));
        }

        // Validate currency
        if !PaymentContract::is_valid_currency(&currency) {
            return Err(Error::Basic(BasicError::InvalidCurrency));
        }

        // Validate metadata size
        if metadata.len() > MAX_METADATA_SIZE {
            return Err(Error::Basic(BasicError::MetadataTooLarge));
        }

        // Enforce sanctions/flag checks at creation entry point.
        if PaymentContract::is_address_flagged(env.clone(), customer.clone())
            && !PaymentContract::is_allowlisted(env, &customer)
        {
            return Err(Error::Basic(BasicError::AddressFlagged));
        }

        // Check rate limits and anti-fraud before processing
        PaymentContract::check_rate_limit_internal(env, &customer, amount)?;

        // Check merchant rate limits
        PaymentContract::check_merchant_rate_limit(env, &merchant, amount)?;

        // Issue #23: Enforce verification tier limits on 24-hour aggregate volume
        PaymentContract::check_and_update_daily_tier_volume(env, &merchant, amount)?;

        // Check customer spend limit (#217)
        PaymentContract::check_and_update_spend_limit(env, &customer, amount)?;

        // Issue #2: detect structuring / smurfing (split payments below threshold).
        PaymentContract::check_velocity_structuring(env, &customer, amount)?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Counter))
            .unwrap_or(0);
        let payment_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();
        let expires_at = if expiration_duration > 0 {
            current_timestamp + expiration_duration
        } else {
            0
        };

        let payment = Payment {
            id: payment_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            currency,
            status: PaymentStatus::Pending,
            created_at: current_timestamp,
            expires_at,
            metadata,
            notes: String::from_str(&env, ""),
            refunded_amount: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Counter), &payment_id);

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(
                customer.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Payments(customer.clone(), customer_count)),
            &payment_id,
        );
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::PaymentCount(customer)),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                merchant.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Payments(merchant.clone(), merchant_count)),
            &payment_id,
        );
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::PaymentCount(merchant.clone())),
            &(merchant_count + 1),
        );

        // Paged merchant payment index (100 entries per page)
        {
            const PAGE_SIZE: u64 = 100;
            let page_num = merchant_count / PAGE_SIZE;
            let mut page: Vec<u64> = env
                .storage()
                .instance()
                .get(&DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                    merchant.clone(),
                    page_num,
                )))
                .unwrap_or_else(|| Vec::new(&env));
            page.push_back(payment_id);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(merchant, page_num)),
                &page,
            );
        }

        // Update global analytics
        let mut analytics: PaymentAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentAnalytics))
            .unwrap_or(PaymentAnalytics {
                total_payments_created: 0,
                total_payments_completed: 0,
                total_payments_cancelled: 0,
                total_payments_refunded: 0,
                total_volume: 0,
                total_refunded_volume: 0,
                unique_customers: 0,
                unique_merchants: 0,
            });
        analytics.total_payments_created += 1;
        analytics.total_volume += amount;
        if customer_count == 0 {
            analytics.unique_customers += 1;
        }
        if merchant_count == 0 {
            analytics.unique_merchants += 1;
            let global_count: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::GlobalMerchantCount))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::GlobalList(global_count)),
                &payment.merchant.clone(),
            );
            env.storage().instance().set(
                &DataKey::Config(ConfigKey::GlobalMerchantCount),
                &(global_count + 1),
            );
        }
        env.storage()
            .instance()
            .set(&DataKey::Feature(FeatureKey::PaymentAnalytics), &analytics);

        // Update merchant analytics
        let mut m_analytics: MerchantAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::Analytics(
                payment.merchant.clone(),
            )))
            .unwrap_or(MerchantAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_completed: 0,
                total_cancelled: 0,
                total_refunded: 0,
                total_refunded_volume: 0,
            });
        m_analytics.total_payments += 1;
        m_analytics.total_volume += amount;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Analytics(payment.merchant.clone())),
            &m_analytics,
        );

        // Update customer analytics
        let mut c_analytics: CustomerAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::Analytics(
                payment.customer.clone(),
            )))
            .unwrap_or(CustomerAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_refunds: 0,
                avg_transaction_size: 0,
                peak_hour: 0,
                top_merchant: None,
                top_merchant_volume: 0,
                first_payment_at: 0,
                last_payment_at: 0,
            });
        c_analytics.total_payments += 1;
        c_analytics.total_volume += amount;
        c_analytics.avg_transaction_size =
            c_analytics.total_volume / (c_analytics.total_payments as i128);
        if c_analytics.first_payment_at == 0 {
            c_analytics.first_payment_at = current_timestamp;
        }
        c_analytics.last_payment_at = current_timestamp;

        // Track peak hour (UTC hour 0-23)
        let hour = ((current_timestamp / 3600) % 24) as u32;
        let hour_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::HourCount(
                payment.customer.clone(),
                hour,
            )))
            .unwrap_or(0)
            + 1;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::HourCount(payment.customer.clone(), hour)),
            &hour_count,
        );
        let peak_hour_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::HourCount(
                payment.customer.clone(),
                c_analytics.peak_hour,
            )))
            .unwrap_or(0);
        if hour_count > peak_hour_count
            || (hour_count == peak_hour_count && hour == c_analytics.peak_hour)
        {
            c_analytics.peak_hour = hour;
        }

        // Track per-merchant volume and update top merchant
        let prev_merchant_vol: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::MerchantVolume(
                payment.customer.clone(),
                payment.merchant.clone(),
            )))
            .unwrap_or(0);
        if prev_merchant_vol == 0 {
            // New merchant for this customer — add to list
            let m_count: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Customer(CustomerDataKey::MerchantCount(
                    payment.customer.clone(),
                )))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::MerchantList(
                    payment.customer.clone(),
                    m_count,
                )),
                &payment.merchant,
            );
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::MerchantCount(payment.customer.clone())),
                &(m_count + 1),
            );
        }
        let new_merchant_vol = prev_merchant_vol + amount;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::MerchantVolume(
                payment.customer.clone(),
                payment.merchant.clone(),
            )),
            &new_merchant_vol,
        );
        if new_merchant_vol > c_analytics.top_merchant_volume {
            c_analytics.top_merchant = Some(payment.merchant.clone());
            c_analytics.top_merchant_volume = new_merchant_vol;
        }

        // Track monthly volume (30-day bucket)
        let month_bucket = (current_timestamp / 2_592_000) * 2_592_000;
        let prev_monthly: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::MonthlyVolume(
                payment.customer.clone(),
                month_bucket,
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::MonthlyVolume(
                payment.customer.clone(),
                month_bucket,
            )),
            &(prev_monthly + amount),
        );

        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Analytics(payment.customer.clone())),
            &c_analytics,
        );

        PaymentContract::update_merchant_bucket(
            env,
            payment.merchant.clone(),
            current_timestamp,
            1,
            amount,
            0,
            0,
        );
        PaymentContract::update_platform_daily_bucket(env, current_timestamp, amount, 0, 0);

        (PaymentCreated {
            payment_id,
            customer: payment.customer,
            merchant: payment.merchant.clone(),
            amount: payment.amount,
        })
        .publish(&env);

        // Funds are now held: storage must outlive the payment's deadline.
        Self::keep_payment_alive(&env, payment_id);
        Self::increase_token_liability(env, &token, amount);

        Ok(payment_id)
    }

    /// Retrieves a payment by its ID.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to retrieve
    ///
    /// # Returns
    /// The `Payment` record.
    ///
    /// # Panics
    /// Panics if the payment is not found.
    pub fn get_payment(env: &Env, payment_id: u64) -> Payment {
        storage::extend_instance(env);
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
            .expect("Payment not found")
    }
}
