//! RefundContract entry points and helpers, part 1 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    pub(crate) const BATCH_DECISION_LIMIT: u32 = 50;

    pub(crate) const INITIAL_SCHEMA_VERSION: u32 = 1;

    /// Maximum number of records a single paginated query may return (Issue #87).
    ///
    /// Requesting more than this is silently clamped so a caller can never ask
    /// for a result set that would exceed Soroban's ledger entry size limit.
    pub(crate) const MAX_QUERY_PAGE_SIZE: u64 = 100;

    /// Clamps a caller supplied page size to `MAX_QUERY_PAGE_SIZE`.
    pub(crate) fn clamp_page_size(limit: u64) -> u64 {
        core::cmp::min(limit, Self::MAX_QUERY_PAGE_SIZE)
    }

    /// Initialize the refund contract with an admin address.
    ///
    /// Sets up the default refund policy (30-day window, 100% refund),
    /// admin approval settings, and appeal window.
    ///
    /// # Panics
    /// Panics if the contract has already been initialized.
    pub fn initialize(env: Env, admin: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic!("Already initialized");
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&SystemKey::SchemaVersion, &Self::INITIAL_SCHEMA_VERSION);

        // Set default refund policy (30 days, 100% refund)
        let mut default_tiers = Vec::new(&env);
        default_tiers.push_back(RefundTier {
            days_from_purchase: 30,
            max_refund_bps: 10000,
        });
        let default_policy = RefundPolicy {
            merchant: admin.clone(), // Placeholder, will be overridden per merchant
            tiers: default_tiers,
            active: true,
            created_at: env.ledger().timestamp(),
            updated_at: env.ledger().timestamp(),
            default_window_seconds: 30 * 24 * 60 * 60, // 30 days
        };
        env.storage()
            .instance()
            .set(&DataKey::DefaultRefundPolicy, &default_policy);

        // Store default settings for admin separately
        Self::set_inherit_from_parent_inner(&env, &admin, false);
        Self::set_requires_admin_approval_inner(&env, &admin, true);
        Self::set_auto_approve_below_inner(&env, &admin, 0);
        Self::set_auto_approve_below_ceiling_inner(&env, 0);
        env.storage()
            .instance()
            .set(&DataKey::AppealWindowSeconds, &604800u64);
    }

    /// Get the current schema version of the contract.
    ///
    /// Returns the schema version number. Defaults to `INITIAL_SCHEMA_VERSION` if not set.
    pub fn get_schema_version(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&SystemKey::SchemaVersion)
            .unwrap_or(Self::INITIAL_SCHEMA_VERSION)
    }

    /// Migrate the contract schema to a new version.
    ///
    /// Every data transformation registered for the versions between the
    /// current schema version and `target_version` is executed **before**
    /// `target_version` is written to storage. If a single refund record cannot
    /// be migrated the call returns `Error::Ext(ExtError::SchemaMigrationFailed)`
    /// and the whole transaction is reverted, so the stored version can never be
    /// bumped on top of partially migrated (or corrupted) state.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized and match stored admin).
    /// * `target_version` - The target schema version to migrate to.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `SchemaAlreadyAtTarget` if the current version is already at or past the target.
    /// Returns `SchemaMigrationFailed` if a data migration step failed, leaving the
    /// stored version untouched.
    pub fn migrate_schema(env: Env, admin: Address, target_version: u32) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        Self::require_no_migration_in_progress(&env)?;
        let current = Self::get_schema_version(env.clone());
        if current >= target_version {
            return Err(Error::Ext(ExtError::SchemaAlreadyAtTarget));
        }

        // Issue #88: run every data migration first. `target_version` is only
        // persisted once all transformations have completed successfully.
        Self::run_data_migrations(&env, current, target_version)?;

        env.storage()
            .instance()
            .set(&SystemKey::SchemaVersion, &target_version);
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
        let refund_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);
        let gas_estimate = MIGRATION_BASE_GAS
            .saturating_add(MIGRATION_GAS_PER_RECORD.saturating_mul(refund_count));
        MigrationReport {
            current_version,
            target_version,
            converted_records: refund_count,
            gas_estimate,
            dry_run: true,
        }
    }

    /// Migrates the schema to [`LATEST_SCHEMA_VERSION`] a batch of refunds at a
    /// time, so contracts with many refunds stay within Soroban's
    /// per-transaction CPU and write-entry limits.
    ///
    /// The first call creates a persistent [`MigrationCursor`] over refund ids
    /// `1..=refund counter` and blocks state-changing entry points with
    /// `MigrationInProgress`. Each call migrates at most `batch_size` refunds
    /// (capped at [`MAX_MIGRATION_BATCH`]). After the last one, the non-record
    /// steps run, the schema version is written and the guard is lifted. Every
    /// step is idempotent, so retrying a batch is safe; read-only queries keep
    /// working throughout.
    ///
    /// # Errors
    /// `Unauthorized`, `SchemaAlreadyAtTarget`, `InvalidMigrationBatch` for a
    /// batch size of 0, `SchemaMigrationFailed` for a corrupted record.
    pub fn migrate_schema_step(
        env: Env,
        admin: Address,
        batch_size: u32,
    ) -> Result<MigrationCursor, Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if batch_size == 0 {
            return Err(Error::Ext(ExtError::InvalidMigrationBatch));
        }

        let mut cursor = match Self::get_migration_cursor(env.clone()).filter(|c| !c.completed) {
            Some(cursor) => cursor,
            None => {
                let from_version = Self::get_schema_version(env.clone());
                if from_version >= LATEST_SCHEMA_VERSION {
                    return Err(Error::Ext(ExtError::SchemaAlreadyAtTarget));
                }
                let target_max_id: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::RefundCounter)
                    .unwrap_or(0);
                env.storage()
                    .instance()
                    .set(&SystemKey::MigrationInProgress, &true);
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
        for refund_id in cursor.next_record_id..end {
            if cursor.from_version < 2 {
                // Legacy records first: the v2 step reads them as `Refund`.
                Self::migrate_legacy_refund(&env, refund_id)?;
                Self::migrate_refund_v1_to_v2(&env, refund_id)?;
            }
            cursor.records_migrated += 1;
        }
        cursor.next_record_id = end;

        if cursor.next_record_id > cursor.target_max_id {
            if cursor.from_version < 3 {
                Self::migrate_v2_to_v3(&env);
            }
            cursor.completed = true;
            env.storage()
                .instance()
                .set(&SystemKey::SchemaVersion, &cursor.to_version);
            env.storage().instance().remove(&SystemKey::MigrationInProgress);
        }
        storage::set_persistent(&env, &SystemKey::MigrationCursor, &cursor);
        Ok(cursor)
    }

    /// Progress of the current (or last) batched migration, if any.
    pub fn get_migration_cursor(env: Env) -> Option<MigrationCursor> {
        storage::get_persistent(&env, &SystemKey::MigrationCursor)
    }

    pub(crate) fn require_no_migration_in_progress(env: &Env) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&SystemKey::MigrationInProgress)
            .unwrap_or(false)
        {
            return Err(Error::Ext(ExtError::MigrationInProgress));
        }
        Ok(())
    }

    /// Runs the data transformations registered for every schema version step
    /// between `from_version` (exclusive) and `to_version` (inclusive).
    ///
    /// # Arguments
    /// * `from_version` - The currently stored schema version.
    /// * `to_version` - The requested schema version.
    ///
    /// # Errors
    /// Returns `SchemaMigrationFailed` if any stored entry could not be
    /// transformed, in which case the caller reverts every write made so far.
    pub(crate) fn run_data_migrations(env: &Env, from_version: u32, to_version: u32) -> Result<(), Error> {
        let mut version = from_version;
        while version < to_version {
            let next_version = version + 1;
            // v2: every stored refund must be reachable through the status index
            // and the customer's history index, and rejected refunds must carry
            // their rejection timestamp. Versions without a registered data
            // transformation are no-ops.
            if next_version == 2 {
                // Refunds written before `reason_code` existed are rewritten
                // first: migrate_v1_to_v2 reads each record as `Refund`, which
                // traps on the old shape.
                Self::migrate_legacy_refunds(env)?;
                Self::migrate_v1_to_v2(env)?;
            }
            // v3: arbitrator lists and supported-token entries move from
            // instance to persistent storage.
            if next_version == 3 {
                Self::migrate_v2_to_v3(env);
            }
            version = next_version;
        }
        Ok(())
    }

    /// v1 -> v2 data migration: backfills the per-status index, the customer
    /// history index and the rejection bookkeeping of stored refunds.
    ///
    /// # Errors
    /// Returns `SchemaMigrationFailed` if a refund referenced by the refund
    /// counter cannot be read, or if its id does not match the indexed record.
    pub(crate) fn migrate_v1_to_v2(env: &Env) -> Result<(), Error> {
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);

        for refund_id in 1..=counter {
            Self::migrate_refund_v1_to_v2(env, refund_id)?;
        }

        Ok(())
    }

    /// v1 -> v2 for one refund: status index, rejection timestamp, customer
    /// history. Idempotent.
    pub(crate) fn migrate_refund_v1_to_v2(env: &Env, refund_id: u64) -> Result<(), Error> {
        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Ext(ExtError::SchemaMigrationFailed))?;

        // Corrupted record: the id and the stored record must agree.
        if refund.id != refund_id {
            return Err(Error::Ext(ExtError::SchemaMigrationFailed));
        }

        // Status index membership (RefundsByStatus / RefundStatusIndex).
        if !env
            .storage()
            .instance()
            .has(&DataKey::RefundStatusIndex(refund_id))
        {
            Self::add_to_status_index(env, refund.status.clone(), refund_id);
        }

        // Rejection bookkeeping used by the appeal window checks.
        if refund.status == RefundStatus::Rejected
            && !env
                .storage()
                .instance()
                .has(&SystemKey::RefundRejectedAt(refund_id))
        {
            let rejected_at = refund.rejected_at.unwrap_or(refund.requested_at);
            env.storage()
                .instance()
                .set(&SystemKey::RefundRejectedAt(refund_id), &rejected_at);
        }

        // Per-customer history index.
        Self::index_refund_for_customer(env, &refund.customer, refund_id);
        Ok(())
    }

    /// Appends `refund_id` to the customer's refund history when missing.
    ///
    /// Honours the hot/archive split so the migration never inflates instance
    /// storage beyond `CUSTOMER_HISTORY_HOT_CAP` entries.
    pub(crate) fn index_refund_for_customer(env: &Env, customer: &Address, refund_id: u64) {
        let count = Self::get_customer_refund_count(env, customer);
        if Self::customer_history_contains(env, customer, count, refund_id) {
            return;
        }
        Self::append_customer_refund_history(env, customer, refund_id);
    }

    /// Returns `true` when `refund_id` is present in the customer's history
    /// index, looking into the archive for entries that aged out of hot storage.
    pub(crate) fn customer_history_contains(
        env: &Env,
        customer: &Address,
        count: u64,
        refund_id: u64,
    ) -> bool {
        if count == 0 {
            return false;
        }
        // Healthy histories are append-only, so the newest slot is checked first.
        for index in (0..count).rev() {
            if Self::get_customer_refund_id_at(env, customer, index) == Some(refund_id) {
                return true;
            }
        }
        false
    }

    /// Propose a new admin, starting a two-step rotation (Issue #389).
    ///
    /// The current admin designates `new_admin` as pending. The rotation only
    /// completes once `new_admin` calls [`Self::accept_admin`], so a typo'd or
    /// unreachable address can never brick admin control of the contract.
    ///
    /// # Arguments
    /// * `admin` - The current admin (must be authorized and match stored admin).
    /// * `new_admin` - The address to propose as the next admin.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the current admin.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        env.storage()
            .instance()
            .set(&DataKey::PendingAdminProposedAt, &env.ledger().timestamp());

        (AdminRotationProposed {
            current_admin: admin,
            pending_admin: new_admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Accept a pending admin rotation, finalizing the transition (Issue #389).
    ///
    /// Must be called by the address previously proposed via
    /// [`Self::propose_admin`], after [`ADMIN_ROTATION_DELAY_SECS`] has elapsed.
    /// Replaces `DataKey::Admin` with the caller and clears the pending slot.
    ///
    /// # Errors
    /// Returns `NoPendingAdmin` if no rotation has been proposed.
    /// Returns `NotPendingAdmin` if the caller is not the proposed admin.
    /// Returns `AdminRotationDelayNotElapsed` if the security delay is active.
    pub fn accept_admin(env: Env, new_admin: Address) -> Result<(), Error> {
        new_admin.require_auth();

        let pending: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::Ext(ExtError::NoPendingAdmin))?;
        if pending != new_admin {
            return Err(Error::Ext(ExtError::NotPendingAdmin));
        }

        let proposed_at: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdminProposedAt)
            .unwrap_or(env.ledger().timestamp());
        if env.ledger().timestamp().saturating_sub(proposed_at) < ADMIN_ROTATION_DELAY_SECS {
            return Err(Error::Ext(ExtError::AdminRotationDelayNotElapsed));
        }

        let previous_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;

        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage()
            .instance()
            .remove(&DataKey::PendingAdminProposedAt);

        (AdminRotationAccepted {
            previous_admin,
            new_admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Get the address currently proposed as the next admin, if any.
    pub fn get_pending_admin(env: Env) -> Option<Address> {
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Withdraw a pending admin rotation (e.g. one proposed to a mistyped
    /// address). The current admin keeps control and the previously proposed
    /// address can no longer accept.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the current admin.
    /// Returns `NoPendingAdmin` if no rotation is pending.
    pub fn cancel_admin_proposal(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let cancelled_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .ok_or(Error::Ext(ExtError::NoPendingAdmin))?;
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage()
            .instance()
            .remove(&DataKey::PendingAdminProposedAt);

        (AdminRotationCancelled {
            admin,
            cancelled_admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Request a refund for a payment.
    ///
    /// Creates a new refund request with status `Requested` (or `Approved` if auto-approval
    /// conditions are met). Validates the token, policy, fraud signals, and eligibility.
    ///
    /// # Arguments
    /// * `merchant` - The merchant requesting the refund (must be authorized).
    /// * `payment_id` - The ID of the original payment.
    /// * `customer` - The customer receiving the refund.
    /// * `amount` - The refund amount in the smallest token unit.
    /// * `original_payment_amount` - The original payment amount.
    /// * `token` - The token address used for the refund.
    /// * `reason` - A human-readable reason for the refund.
    /// * `reason_code` - A canonical reason code for the refund.
    /// * `payment_created_at` - The timestamp when the original payment was created.
    ///
    /// # Returns
    /// The ID of the newly created refund.
    ///
    /// # Errors
    /// Returns errors for invalid amounts, unsupported tokens, policy violations,
    /// fraud signals, eligibility blocks, or payment ownership mismatches.
        /// Issue #292: Automated duplicate-charge fingerprint detection.

    /// Verifies two payments have identical parameters within duplicate_window_secs.
    pub fn verify_onchain_duplicate_payment(
        _env: &Env,
        primary_payment_id: u64,
        duplicate_payment_id: u64,
        t1: u64,
        t2: u64,
        duplicate_window_secs: u64,
    ) -> bool {
        if primary_payment_id == duplicate_payment_id {
            return false;
        }
        let time_diff = if t1 >= t2 { t1 - t2 } else { t2 - t1 };
        time_diff <= duplicate_window_secs
    }

    pub fn request_refund(
        env: Env,
        merchant: Address,
        payment_id: u64,
        customer: Address,
        amount: i128,
        original_payment_amount: i128,
        token: Address,
        reason: String,
        reason_code: RefundReasonCode,
        payment_created_at: u64,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "request_refund")?;
        // Require merchant authentication
        merchant.require_auth();

        // Issue #191: validate token against supported registry if registry is non-empty
        let token_count: u64 = env
            .storage()
            .instance()
            .get(&TokenKey::TokenCount)
            .unwrap_or(0);
        if token_count > 0 {
            let supported: Option<SupportedRefundToken> = Self::load_supported_token(&env, &token);
            match supported {
                Some(t) if t.active => {}
                _ => return Err(Error::Ext(ExtError::UnsupportedRefundToken)),
            }
        }

        Self::create_refund(
            env,
            merchant,
            payment_id,
            customer,
            amount,
            original_payment_amount,
            token,
            reason,
            reason_code,
            payment_created_at,
            false,
        )
    }

    /// Retrieve a refund by its ID.
    ///
    /// # Arguments
    /// * `refund_id` - The unique identifier of the refund.
    ///
    /// # Returns
    /// The `Refund` record if found.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if no refund exists with the given ID.
    pub fn get_refund(env: &Env, refund_id: u64) -> Result<Refund, Error> {
        storage::extend_instance(env);
        // Retrieve refund from storage by ID
        env.storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))
    }

    /// Approve a pending refund request.
    ///
    /// Changes the refund status from `Requested` to `Approved` and emits a `RefundApprovedEvent` event.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized).
    /// * `refund_id` - The ID of the refund to approve.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InvalidStatus` if the refund is not in `Requested` status.
    /// Returns `RefundWindowExpired` if the refund's TTL has expired.
    /// Returns `MerchantQuotaExceeded` if the merchant's remaining quota is below the amount.
    pub fn approve_refund(env: Env, admin: Address, refund_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "approve_refund")?;
        // Require admin authentication
        admin.require_auth();

        Self::approve_refund_internal(&env, admin, refund_id)
    }

    /// Issue #3: Register a pending settlement-escrow lock for a payment.
    ///
    /// When the funds for `payment_id` are still held in a time-delayed
    /// settlement tranche or cross-contract escrow, call this before (or at
    /// the same time as) approving the refund.  Any subsequently approved
    /// refund on this payment will have its payout blocked until
    /// `release_escrow_lock` is called.
    ///
    /// # Arguments
    /// * `admin` - Contract admin (must be authorized).
    /// * `payment_id` - The payment whose funds are escrowed.
    /// * `escrow_id` - The upstream escrow that must be released first.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    pub fn set_payment_escrow_lock(
        env: Env,
        admin: Address,
        payment_id: u64,
        escrow_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "set_payment_escrow_lock")?;
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&SystemKey::PaymentEscrowLock(payment_id), &escrow_id);
        Ok(())
    }

    /// Issue #3: Clear the settlement-escrow lock for a payment, unblocking
    /// any pending refund payouts.
    ///
    /// Call this once the upstream escrow/settlement tranche has been
    /// released.  After this, `process_refund` on any approved refund for
    /// `payment_id` will proceed normally.
    ///
    /// For every approved refund on the payment that still carries the lock
    /// reference, this function clears `escrow_lock_ref` on the `Refund`
    /// record so that process_refund can proceed without re-checking the
    /// global lock.
    ///
    /// # Arguments
    /// * `admin` - Contract admin (must be authorized).
    /// * `payment_id` - The payment whose escrow lock is being cleared.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    pub fn release_escrow_lock(
        env: Env,
        admin: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "release_escrow_lock")?;
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        // Remove the global lock entry.
        env.storage()
            .instance()
            .remove(&SystemKey::PaymentEscrowLock(payment_id));
        // Walk all approved refunds for this payment and clear the per-refund
        // lock reference so process_refund can proceed without re-checking.
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);
        for refund_id in 1..=counter {
            if let Some(mut refund) = env
                .storage()
                .instance()
                .get::<DataKey, Refund>(&DataKey::Refund(refund_id))
            {
                if refund.payment_id == payment_id
                    && refund.status == RefundStatus::Approved
                    && refund.escrow_lock_ref.is_some()
                {
                    refund.escrow_lock_ref = None;
                    env.storage()
                        .instance()
                        .set(&DataKey::Refund(refund_id), &refund);
                }
            }
        }
        Ok(())
    }

    /// Reject a pending refund request.
    ///
    /// Moves the refund to `PendingAppeal` status with an appeal window, and emits a
    /// `RefundDeniedEvent` event. The customer can file an appeal within the appeal window.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized).
    /// * `refund_id` - The ID of the refund to reject.
    /// * `rejection_reason` - A human-readable reason for the rejection.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InvalidStatus` if the refund is not in `Requested` status.
    pub fn reject_refund(
        env: Env,
        admin: Address,
        refund_id: u64,
        rejection_reason: String,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "reject_refund")?;
        // Require admin authentication
        admin.require_auth();
        // The merchant's guaranteed rebuttal window must have run.
        Self::require_rebuttal_window_closed(&env, refund_id)?;

        Self::begin_refund_rejection(&env, admin, refund_id, rejection_reason)
    }

    /// Finalize a denied refund after its appeal window has expired.
    ///
    /// Moves the refund from `PendingAppeal` to `Rejected` status if the appeal window
    /// has elapsed, and emits a `RefundDeniedEvent` event.
    ///
    /// # Arguments
    /// * `refund_id` - The ID of the refund to finalize.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if the refund does not exist.
    /// Returns `RefundNotRejected` if the refund is not in `PendingAppeal` status.
    /// Returns `InvalidStatus` if the appeal window has not yet expired.
    pub fn finalize_denial(env: Env, refund_id: u64) -> Result<(), Error> {
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if refund.status != RefundStatus::PendingAppeal {
            return Err(Error::Core(CoreError::RefundNotRejected));
        }

        let appeal_deadline = refund
            .appeal_deadline
            .ok_or(Error::Core(CoreError::RefundNotRejected))?;
        let now = env.ledger().timestamp();
        if now < appeal_deadline {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        Self::remove_from_status_index(&env, RefundStatus::PendingAppeal, refund_id)?;

        // Keep the original denial time (set in begin_refund_rejection);
        // finalizing must not reopen the appeal window.
        let denied_at = refund.rejected_at.unwrap_or(now);
        refund.status = RefundStatus::Rejected;
        refund.rejected_at = Some(denied_at);
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(&env, RefundStatus::Rejected, refund_id);
        Self::release_payment_refund_usage(&env, refund.payment_id, refund.amount);
        Self::record_payment_rejection(&env, refund.payment_id);
        // Issue #4: increment the exponential-backoff denial counter for this customer.
        Self::record_customer_denied_attempt(&env, &refund.customer);
        env.storage()
            .instance()
            .set(&SystemKey::RefundRejectedAt(refund_id), &denied_at);

        let rejected_by = refund
            .rejected_by
            .clone()
            .unwrap_or(env.current_contract_address());

        (RefundDeniedEvent {
            refund_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            amount: refund.amount,
            reason_code: refund.reason_code.clone(),
            rejected_by,
            rejected_at: now,
            rejection_reason: soroban_sdk::String::from_str(&env, "appeal window expired"),
        })
        .publish(&env);

        Self::invoke_hooks(&env, RefundEventType::Rejected, refund_id);

        Ok(())
    }

    /// Let a payment's merchant override the denial of a refund on that
    /// payment, approving it instead.
    ///
    /// Only the merchant recorded on the refund (the merchant of the original
    /// payment) may override; any other address is rejected even if it is a
    /// merchant elsewhere. Works on refunds that are denied but not
    /// permanently (`PendingAppeal` or `Rejected`), and not while an
    /// arbitration case on the refund is still open.
    ///
    /// # Errors
    /// Returns `Unauthorized` if `merchant` is not the refund's merchant.
    /// Returns `RefundNotRejected` if the refund is not in an overridable denied state.
    /// Returns `InvalidStatus` if an arbitration case on the refund is open.
    /// Returns `ActiveRefundExists`, `RefundCapExceeded` or the payment cap
    /// errors if reinstating a finalized denial would breach those limits.
    pub fn merchant_override_denial(
        env: Env,
        merchant: Address,
        refund_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "merchant_override_denial")?;
        merchant.require_auth();

        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        // Only the merchant tied to the original payment may override.
        if refund.merchant != merchant {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let previous_status = refund.status.clone();
        if previous_status != RefundStatus::PendingAppeal
            && previous_status != RefundStatus::Rejected
        {
            return Err(Error::Core(CoreError::RefundNotRejected));
        }

        // An open arbitration case owns the outcome until the panel decides.
        if let Some(case_id) = env
            .storage()
            .instance()
            .get::<_, u64>(&ArbitrationKey::CaseByRefund(refund_id))
        {
            if let Some(case) = env
                .storage()
                .instance()
                .get::<_, ArbitrationCase>(&ArbitrationKey::ArbitrationCase(case_id))
            {
                if case.status == ArbitrationStatus::Open {
                    return Err(Error::Core(CoreError::InvalidStatus));
                }
            }
        }

        Self::require_merchant_active(&env, &merchant)?;

        if previous_status == RefundStatus::Rejected {
            // A finalized denial released this refund's share of the payment's
            // limits, so reserve it again before reinstating.
            Self::ensure_no_active_refund_for_payment(&env, refund.payment_id)?;
            Self::check_accumulated_refunds(
                &env,
                refund.payment_id,
                refund.amount,
                refund.original_payment_amount,
            )?;
            Self::check_payment_refund_cap(&env, refund.payment_id, refund.amount)?;
            Self::update_payment_refund_usage(&env, refund.payment_id, refund.amount);
        }

        Self::remove_from_status_index(&env, previous_status.clone(), refund_id)?;
        refund.status = RefundStatus::Approved;
        refund.approved_at = Some(env.ledger().timestamp());
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(&env, RefundStatus::Approved, refund_id);

        (MerchantOverrideApplied {
            refund_id,
            payment_id: refund.payment_id,
            merchant,
            previous_status,
        })
        .publish(&env);
        Self::invoke_hooks(&env, RefundEventType::Approved, refund_id);

        Ok(())
    }

    pub(crate) fn begin_refund_rejection(
        env: &Env,
        admin: Address,
        refund_id: u64,
        rejection_reason: String,
    ) -> Result<(), Error> {
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if refund.status != RefundStatus::Requested {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        Self::remove_from_status_index(env, RefundStatus::Requested, refund_id)?;

        let appeal_window: u64 = env
            .storage()
            .instance()
            .get(&DataKey::AppealWindowSeconds)
            .unwrap_or(604800);
        let now = env.ledger().timestamp();

        let mut profile = Self::get_customer_refund_profile(env.clone(), refund.customer.clone());
        profile.denied_refunds_count += 1;
        Self::save_customer_refund_profile(env, &refund.customer, profile);

        refund.status = RefundStatus::PendingAppeal;
        refund.rejected_by = Some(admin.clone());
        // Denial time: the appeal window runs from here and is not restarted
        // when the denial is later finalized.
        refund.rejected_at = Some(now);
        refund.appeal_deadline = Some(now.saturating_add(appeal_window));

        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(env, RefundStatus::PendingAppeal, refund_id);

        (RefundDeniedEvent {
            refund_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            amount: refund.amount,
            reason_code: refund.reason_code.clone(),
            rejected_by: admin,
            rejected_at: now,
            rejection_reason,
        })
        .publish(env);

        Ok(())
    }

    /// File an appeal against a rejected or pending-appeal refund.
    ///
    /// Creates a new appeal record and emits an `AppealFiledEvent` event. The customer
    /// must be the refund's customer and the refund must be in a rejected/pending-appeal state.
    ///
    /// # Arguments
    /// * `customer` - The customer filing the appeal (must be authorized).
    /// * `refund_id` - The ID of the refund being appealed.
    /// * `reason` - A human-readable reason for the appeal.
    ///
    /// # Returns
    /// The ID of the newly created appeal.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the refund's customer.
    /// Returns `RefundNotRejected` if the refund is not in an appealable state.
    /// Returns `AppealAlreadyFiled` if an appeal already exists for this refund.
    /// Returns `AppealWindowExpired` if the appeal window has passed.
    pub fn file_appeal(
        env: Env,
        customer: Address,
        refund_id: u64,
        reason: String,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "file_appeal")?;
        customer.require_auth();

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if refund.customer != customer {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if refund.status != RefundStatus::Rejected && refund.status != RefundStatus::PendingAppeal {
            return Err(Error::Core(CoreError::RefundNotRejected));
        }
        if env
            .storage()
            .instance()
            .has(&SystemKey::AppealByRefund(refund_id))
        {
            return Err(Error::Core(CoreError::AppealAlreadyFiled));
        }

        // Appeals are allowed only while now <= denied_at + appeal window,
        // whatever the refund's current status. The deadline fixed at denial
        // time wins; otherwise derive it from the recorded denial timestamp.
        let now = env.ledger().timestamp();
        let appeal_deadline = match refund.appeal_deadline {
            Some(deadline) => deadline,
            None => {
                let denied_at: u64 = refund
                    .rejected_at
                    .or_else(|| {
                        env.storage()
                            .instance()
                            .get(&SystemKey::RefundRejectedAt(refund_id))
                    })
                    .ok_or(Error::Core(CoreError::RefundNotRejected))?;
                let appeal_window: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::AppealWindowSeconds)
                    .unwrap_or(604800);
                denied_at.saturating_add(appeal_window)
            }
        };
        if now > appeal_deadline {
            return Err(Error::Core(CoreError::AppealWindowExpired));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::AppealCounter)
            .unwrap_or(0);
        let appeal_id = counter + 1;
        let appeal = RefundAppeal {
            appeal_id,
            refund_id,
            appellant: customer.clone(),
            reason,
            filed_at: now,
            resolved: false,
            outcome: None,
        };
        env.storage()
            .instance()
            .set(&SystemKey::Appeal(appeal_id), &appeal);
        env.storage()
            .instance()
            .set(&SystemKey::AppealCounter, &appeal_id);
        env.storage()
            .instance()
            .set(&SystemKey::AppealByRefund(refund_id), &appeal_id);

        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::AppealByCustomerCount(customer.clone()))
            .unwrap_or(0);
        env.storage().instance().set(
            &SystemKey::AppealByCustomer(customer.clone(), customer_count),
            &appeal_id,
        );
        env.storage().instance().set(
            &SystemKey::AppealByCustomerCount(customer.clone()),
            &(customer_count + 1),
        );

        (AppealFiledEvent {
            appeal_id,
            refund_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            appellant: customer,
            reason_code: refund.reason_code.clone(),
            filed_at: env.ledger().timestamp(),
        })
        .publish(&env);

        Ok(appeal_id)
    }

    /// Resolve an appeal by upholding or denying it.
    ///
    /// If upheld, the refund is approved and processed. If denied, the rejection becomes final.
    /// Emits an `AppealResolved` event.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized and be the contract admin).
    /// * `appeal_id` - The ID of the appeal to resolve.
    /// * `uphold` - `true` to uphold the appeal (approve refund), `false` to deny.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `AlreadyProcessed` if the appeal is already resolved.
    /// Returns `RefundNotFound` if the appeal or refund does not exist.
    /// Resolve a pending refund appeal.
    ///
    /// Issue #64: state-transition semantics are unambiguous:
    /// - `uphold = true` means the appeal is upheld in favor of the
    ///   customer (the original merchant denial is *overturned*): the
    ///   underlying `Refund` transitions to `RefundStatus::Approved` and is
    ///   processed.
    /// - `uphold = false` means the appeal is denied and the merchant's
    ///   original denial is *upheld*: the underlying `Refund` transitions
    ///   to the terminal `RefundStatus::PermanentlyDenied` state rather than
    ///   the pre-appeal `Rejected` state, so callers can distinguish "denied,
    ///   appeal pending/available" from "denied, appeal exhausted".
        /// Issue #294: Cross-contract escalation path for high-value or deadlocked refund appeals

    /// to the orchestrator governance council.
    pub fn escalate_appeal_to_orchestrator(
        env: Env,
        refund_id: u64,
        appellant: Address,
    ) -> Result<(), Error> {
        appellant.require_auth();
        let mut refund = Self::get_refund(&env, refund_id)?;
        if refund.customer != appellant && refund.merchant != appellant {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if refund.status != RefundStatus::PendingAppeal && refund.status != RefundStatus::Rejected {
            return Err(Error::Core(CoreError::InvalidStatus));
        }
        let source = refund.status.clone();
        Self::remove_from_status_index(&env, source.clone(), refund_id)?;
        env.storage().instance().set(&DataKey::SupremeSourceStatus(refund_id), &source);
        refund.status = RefundStatus::EscalatedToSupremeCouncil;
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);

        Self::add_to_status_index(&env, RefundStatus::EscalatedToSupremeCouncil, refund_id);

        (SupremeEscalationEvent {
            refund_id,
            appellant,
            amount: refund.amount,
            escalated_at: env.ledger().timestamp(),
        })
        .publish(&env);

        Ok(())
    }

    pub fn resolve_appeal(
        env: Env,
        admin: Address,
        appeal_id: u64,
        uphold: bool,
    ) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut appeal: RefundAppeal = env
            .storage()
            .instance()
            .get(&SystemKey::Appeal(appeal_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if appeal.resolved {
            return Err(Error::Core(CoreError::AlreadyProcessed));
        }

        if uphold {
            let mut refund: Refund = env
                .storage()
                .instance()
                .get(&DataKey::Refund(appeal.refund_id))
                .ok_or(Error::Core(CoreError::RefundNotFound))?;
            if refund.status != RefundStatus::Rejected
                && refund.status != RefundStatus::PendingAppeal
            {
                return Err(Error::Core(CoreError::RefundNotRejected));
            }

            Self::record_merchant_quota_usage(&env, &refund.merchant, refund.amount)?;
            let prior_status = refund.status.clone();
            Self::remove_from_status_index(&env, prior_status, refund.id)?;
            refund.status = RefundStatus::Approved;
            env.storage()
                .instance()
                .set(&DataKey::Refund(refund.id), &refund);
            Self::add_to_status_index(&env, RefundStatus::Approved, refund.id);

            Self::process_refund_internal(&env, admin.clone(), refund.id)?;
        } else {
            let mut refund: Refund = env
                .storage()
                .instance()
                .get(&DataKey::Refund(appeal.refund_id))
                .ok_or(Error::Core(CoreError::RefundNotFound))?;
            if refund.status != RefundStatus::Rejected
                && refund.status != RefundStatus::PendingAppeal
            {
                return Err(Error::Core(CoreError::RefundNotRejected));
            }

            // The appeal was explicitly denied, so the rejection is final
            // now — no need to wait out the rest of the appeal window.
            if refund.status == RefundStatus::PendingAppeal {
                Self::remove_from_status_index(&env, RefundStatus::PendingAppeal, refund.id)?;
                // Issue #64: the appeal was upheld against the customer, so
                // the merchant's denial is final — move to the distinct
                // `PermanentlyDenied` terminal state rather than reusing the
                // pre-appeal `Rejected` status.
                refund.status = RefundStatus::PermanentlyDenied;
                refund.rejected_at = Some(env.ledger().timestamp());
                env.storage()
                    .instance()
                    .set(&DataKey::Refund(refund.id), &refund);
                Self::add_to_status_index(&env, RefundStatus::PermanentlyDenied, refund.id);
                Self::release_payment_refund_usage(&env, refund.payment_id, refund.amount);
                Self::record_payment_rejection(&env, refund.payment_id);
            }
        }

        appeal.resolved = true;
        appeal.outcome = Some(uphold);
        env.storage()
            .instance()
            .set(&SystemKey::Appeal(appeal_id), &appeal);

        (AppealResolved {
            appeal_id,
            upheld: uphold,
            resolved_at: env.ledger().timestamp(),
        })
        .publish(&env);

        Ok(())
    }

    /// Retrieve an appeal by its ID.
    ///
    /// # Arguments
    /// * `appeal_id` - The unique identifier of the appeal.
    ///
    /// # Returns
    /// The `RefundAppeal` record if found.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if no appeal exists with the given ID.
    pub fn get_appeal(env: Env, appeal_id: u64) -> Result<RefundAppeal, Error> {
        env.storage()
            .instance()
            .get(&SystemKey::Appeal(appeal_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))
    }

    /// Get a page of appeals filed by a specific customer.
    ///
    /// Each appeal lives in its own ledger entry under
    /// `SystemKey::Appeal(appeal_id)`, indexed per customer through
    /// `SystemKey::AppealByCustomer(customer, index)`. Queries are paginated
    /// and the page size is capped at `MAX_QUERY_PAGE_SIZE` (Issue #87), so a
    /// customer with an arbitrarily long appeal history can never return a
    /// result set larger than a single ledger entry.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query appeals for.
    /// * `limit` - Maximum number of appeals to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of index slots to skip for pagination.
    ///
    /// # Returns
    /// A vector of at most `limit` `RefundAppeal` records filed by the customer,
    /// oldest first. Empty when `limit` is `0` or `offset` is out of range.
    pub fn get_appeals_by_customer(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<RefundAppeal> {
        Self::get_appeals_by_customer_internal(&env, &customer, limit, offset)
    }

    /// Number of appeals filed by a customer.
    ///
    /// Use this with [`Self::get_appeals_by_customer`] to page through the full
    /// appeal history.
    pub fn get_appeal_count_by_customer(env: Env, customer: Address) -> u64 {
        env.storage()
            .instance()
            .get(&SystemKey::AppealByCustomerCount(customer))
            .unwrap_or(0)
    }

    pub(crate) fn get_appeals_by_customer_internal(
        env: &Env,
        customer: &Address,
        limit: u64,
        offset: u64,
    ) -> Vec<RefundAppeal> {
        let mut appeals = Vec::new(env);
        let count = Self::get_appeal_count_by_customer(env.clone(), customer.clone());
        if limit == 0 || offset >= count {
            return appeals;
        }

        let end = core::cmp::min(count, offset.saturating_add(Self::clamp_page_size(limit)));
        let mut index = offset;
        while index < end {
            if let Some(appeal_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&SystemKey::AppealByCustomer(customer.clone(), index))
            {
                if let Some(appeal) = env
                    .storage()
                    .instance()
                    .get::<_, RefundAppeal>(&SystemKey::Appeal(appeal_id))
                {
                    appeals.push_back(appeal);
                }
            }
            index += 1;
        }

        appeals
    }

    /// Process an approved refund for payout.
    ///
    /// Changes the refund status from `Approved` to `Processed`, deducts platform fees,
    /// and emits a `RefundProcessed` event. Merchant quota is consumed at approval.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized).
    /// * `refund_id` - The ID of the refund to process.
    ///
    /// # Errors
    /// Returns `InvalidStatus` if the refund is not in `Approved` status.
    /// Returns `TotalRefundsExceedPayment` if processing would exceed the original payment.
    pub fn process_refund(env: Env, admin: Address, refund_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "process_refund")?;
        admin.require_auth();

        Self::process_refund_internal(&env, admin, refund_id)
    }

    /// Register an automatic refund trigger for a payment.
    ///
    /// Creates a trigger that automatically initiates a refund when a condition is met
    /// (e.g., fulfillment timeout or contract state match).
    ///
    /// # Arguments
    /// * `merchant` - The merchant registering the trigger (must be authorized).
    /// * `payment_id` - The payment ID to attach the trigger to.
    /// * `condition` - The condition that triggers the automatic refund.
    /// * `refund_bps` - The refund amount in basis points of the original payment (1-10000).
    ///
    /// # Returns
    /// The ID of the newly created trigger.
    ///
    /// # Errors
    /// Returns `InvalidPaymentId` if `payment_id` is 0.
    /// Returns `RefundExceedsPolicy` if `refund_bps` is out of valid range.
    /// Returns `Unauthorized` if the caller is not the payment's merchant.
    /// Returns `DuplicateAutoRefundTrigger` if an identical active trigger exists.
    /// Returns `TooManyTriggerConditions` if the condition has more than
    /// `MAX_TRIGGER_CONDITIONS` leaves or nests deeper than `MAX_TRIGGER_CONDITION_DEPTH`.
    pub fn register_auto_refund_trigger(
        env: Env,
        merchant: Address,
        payment_id: u64,
        condition: AutoRefundCondition,
        refund_bps: u32,
    ) -> Result<u64, Error> {
        merchant.require_auth();

        if payment_id == 0 {
            return Err(Error::Core(CoreError::InvalidPaymentId));
        }

        if let Err(_) = Self::validate_bps(refund_bps) {
            return Err(Error::Core(CoreError::RefundExceedsPolicy));
        }

        Self::validate_trigger_condition(&condition)?;

        let payment = Self::get_external_payment(&env, payment_id)?;
        if payment.merchant != merchant {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let trigger_count: u64 = env
            .storage()
            .instance()
            .get(&PolicyKey::AutoRefundTriggerCounter)
            .unwrap_or(0);

        let mut trigger_id = 1u64;
        while trigger_id <= trigger_count {
            if let Some(existing) = env
                .storage()
                .instance()
                .get::<PolicyKey, AutoRefundTrigger>(&PolicyKey::AutoRefundTrigger(trigger_id))
            {
                if existing.active
                    && existing.payment_id == payment_id
                    && existing.condition == condition
                {
                    return Err(Error::Ext(ExtError::DuplicateAutoRefundTrigger));
                }
            }
            trigger_id += 1;
        }

        let new_trigger_id = trigger_count + 1;
        let trigger = AutoRefundTrigger {
            trigger_id: new_trigger_id,
            payment_id,
            condition,
            refund_bps,
            active: true,
        };

        env.storage()
            .instance()
            .set(&PolicyKey::AutoRefundTrigger(new_trigger_id), &trigger);
        env.storage()
            .instance()
            .set(&PolicyKey::AutoRefundTriggerCounter, &new_trigger_id);

        (TriggerRegistered {
            trigger_id: new_trigger_id,
            payment_id,
        })
        .publish(&env);

        Ok(new_trigger_id)
    }

    /// Evaluate an automatic refund trigger and execute it if the condition is met.
    ///
    /// Checks the trigger's condition, creates and processes a refund if satisfied,
    /// and deactivates the trigger. Emits an `AutoRefundTriggered` event.
    ///
    /// # Arguments
    /// * `trigger_id` - The ID of the trigger to evaluate.
    ///
    /// # Returns
    /// `true` if the refund was triggered, `false` otherwise. Issue #230: for a
    /// quarantined customer the refund is created in `Requested` status for
    /// manual review, the trigger is consumed and `false` is returned.
    ///
    /// # Errors
    /// Returns `InvalidAmount` if the calculated refund amount is non-positive.
    pub fn evaluate_auto_refund(env: Env, trigger_id: u64) -> Result<bool, Error> {
        let mut trigger = Self::get_auto_refund_trigger(env.clone(), trigger_id)?;
        if !trigger.active {
            return Ok(false);
        }

        // Defensive: triggers stored before the condition limit existed.
        Self::validate_trigger_condition(&trigger.condition)?;

        let condition_met = Self::evaluate_auto_refund_condition(&env, &trigger.condition)?;
        if !condition_met {
            return Ok(false);
        }

        let payment = Self::get_external_payment(&env, trigger.payment_id)?;
        let refund_amount =
            fixed_math::mul_div_floor(&env, payment.amount, trigger.refund_bps as i128, 10000)
                .map_err(|_| Error::Core(CoreError::InvalidAmount))?;
        if refund_amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let refund_id = Self::create_refund(
            env.clone(),
            payment.merchant.clone(),
            payment.id,
            payment.customer.clone(),
            refund_amount,
            payment.amount,
            payment.token.clone(),
            String::from_str(&env, "Automatic refund trigger executed"),
            RefundReasonCode::Other,
            payment.created_at,
            true,
        )?;

        trigger.active = false;
        env.storage()
            .instance()
            .set(&PolicyKey::AutoRefundTrigger(trigger_id), &trigger);

        // Issue #230: a quarantined customer's claim was routed to manual review.
        if Self::get_refund(&env, refund_id)?.status != RefundStatus::Approved {
            return Ok(false);
        }
        Self::process_refund_internal(&env, env.current_contract_address(), refund_id)?;

        (AutoRefundTriggered {
            trigger_id,
            payment_id: payment.id,
            amount: refund_amount,
        })
        .publish(&env);

        Ok(true)
    }

    /// Get an automatic refund trigger by its ID.
    ///
    /// # Arguments
    /// * `trigger_id` - The unique identifier of the trigger.
    ///
    /// # Returns
    /// The `AutoRefundTrigger` record if found.
    ///
    /// # Errors
    /// Returns `AutoRefundTriggerNotFound` if no trigger exists with the given ID.
    pub fn get_auto_refund_trigger(env: Env, trigger_id: u64) -> Result<AutoRefundTrigger, Error> {
        env.storage()
            .instance()
            .get(&PolicyKey::AutoRefundTrigger(trigger_id))
            .ok_or(Error::Ext(ExtError::AutoRefundTriggerNotFound))
    }

    /// Set a refund quota for a merchant within a time period.
    ///
    /// Limits the total refund amount a merchant can process within the specified period.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized).
    /// * `merchant` - The merchant to set the quota for.
    /// * `limit` - The maximum refund amount allowed in the period.
    /// * `period_seconds` - The duration of the quota period in seconds.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    pub fn set_merchant_refund_quota(
        env: Env,
        admin: Address,
        merchant: Address,
        limit: i128,
        period_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let quota = match env
            .storage()
            .instance()
            .get::<_, MerchantRefundQuota>(&DataKey::MerchantRefundQuota(merchant.clone()))
        {
            Some(mut existing) => {
                existing.limit = limit;
                existing.period_seconds = period_seconds;
                existing
            }
            None => MerchantRefundQuota {
                merchant: merchant.clone(),
                limit,
                period_seconds,
                used: 0,
                period_start: now,
            },
        };
        env.storage()
            .instance()
            .set(&DataKey::MerchantRefundQuota(merchant), &quota);
        Ok(())
    }

    /// Get the refund quota configuration for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// The `MerchantRefundQuota` if configured, `None` otherwise.
    pub fn get_merchant_refund_quota(env: Env, merchant: Address) -> Option<MerchantRefundQuota> {
        env.storage()
            .instance()
            .get(&DataKey::MerchantRefundQuota(merchant))
    }

    /// Reset a merchant's refund quota usage counter to zero and restart the quota period.
    ///
    /// # Arguments
    /// * `admin` - The contract admin executing the reset.
    /// * `merchant` - The merchant whose quota should be reset.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `PolicyNotFound` if no quota is configured for the merchant.
    pub fn reset_merchant_quota(env: Env, admin: Address, merchant: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut quota: MerchantRefundQuota = env
            .storage()
            .instance()
            .get(&DataKey::MerchantRefundQuota(merchant.clone()))
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;
        let reset_key = DataKey::MerchantQuotaResetCount(merchant.clone());
        let reset_count: u64 = env.storage().instance().get(&reset_key).unwrap_or(0);
        let next_reset = reset_count
            .checked_add(1)
            .ok_or(Error::Core(CoreError::InvalidAmount))?;
        env.storage().instance().set(&reset_key, &next_reset);
        quota.used = 0;
        quota.period_start = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&DataKey::MerchantRefundQuota(merchant), &quota);
        Ok(())
    }

    /// Set a custom per-customer refund rate limit that overrides the global limit.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the limit.
    /// * `customer` - The customer address to apply the limit to.
    /// * `max_per_window` - Maximum number of refund requests allowed per window.
    /// * `window_seconds` - Duration of the rate-limit window in seconds.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_customer_rate_limit(
        env: Env,
        admin: Address,
        customer: Address,
        max_per_window: u32,
        window_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();

        let mut limit = env
            .storage()
            .instance()
            .get(&DataKey::CustomerRefundRateLimit(customer.clone()))
            .unwrap_or(CustomerRefundRateLimit {
                customer: customer.clone(),
                window_start: env.ledger().timestamp(),
                request_count: 0,
                max_requests_per_window: max_per_window,
                window_seconds,
                custom_override: true,
            });

        limit.max_requests_per_window = max_per_window;
        limit.window_seconds = window_seconds;
        limit.custom_override = true;

        env.storage()
            .instance()
            .set(&DataKey::CustomerRefundRateLimit(customer), &limit);
        Ok(())
    }

    /// Get the current rate-limit status for a customer, including request count and window info.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query.
    ///
    /// # Returns
    /// The `CustomerRefundRateLimit` for the customer. Returns a default zero-value
    /// if no limit has been configured.
    pub fn get_customer_rate_limit_status(env: Env, customer: Address) -> CustomerRefundRateLimit {
        env.storage()
            .instance()
            .get(&DataKey::CustomerRefundRateLimit(customer.clone()))
            .unwrap_or(CustomerRefundRateLimit {
                customer,
                window_start: 0,
                request_count: 0,
                max_requests_per_window: 0,
                window_seconds: 0,
                custom_override: false,
            })
    }

    /// Set the global refund rate limit that applies to all customers by default.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the limit.
    /// * `max_per_window` - Maximum number of refund requests allowed per window.
    /// * `window_seconds` - Duration of the rate-limit window in seconds.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `InvalidAmount` if either parameter is zero.
    pub fn set_global_refund_rate_limit(
        env: Env,
        admin: Address,
        max_per_window: u32,
        window_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();

        if max_per_window == 0 || window_seconds == 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let limit = GlobalRefundRateLimit {
            max_requests_per_window: max_per_window,
            window_seconds,
            next_max_requests_per_window: max_per_window,
            next_window_seconds: window_seconds,
            next_config_effective_at: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::GlobalRefundRateLimit, &limit);
        Ok(())
    }

    /// Update the global refund rate limit without disrupting in-progress windows.
    /// New parameters apply only to windows that start at or after the update timestamp;
    /// the current window's request count and duration are preserved.
    pub fn update_rate_limit(
        env: Env,
        admin: Address,
        new_window_seconds: u64,
        new_max_refunds: u32,
    ) -> Result<(), Error> {
        admin.require_auth();

        if new_max_refunds == 0 || new_window_seconds == 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let now = env.ledger().timestamp();
        let updated = match env
            .storage()
            .instance()
            .get::<DataKey, GlobalRefundRateLimit>(&DataKey::GlobalRefundRateLimit)
        {
            Some(mut existing) => {
                existing.next_max_requests_per_window = new_max_refunds;
                existing.next_window_seconds = new_window_seconds;
                existing.next_config_effective_at = now;
                existing
            }
            None => GlobalRefundRateLimit {
                max_requests_per_window: new_max_refunds,
                window_seconds: new_window_seconds,
                next_max_requests_per_window: new_max_refunds,
                next_window_seconds: new_window_seconds,
                next_config_effective_at: 0,
            },
        };

        env.storage()
            .instance()
            .set(&DataKey::GlobalRefundRateLimit, &updated);

        (RateLimitUpdated {
            admin,
            new_window_seconds,
            new_max_refunds,
            effective_at: now,
        })
        .publish(&env);

        Ok(())
    }

    /// Get the current global refund rate limit configuration.
    ///
    /// # Returns
    /// The `GlobalRefundRateLimit` if configured, `None` otherwise.
    pub fn get_global_refund_rate_limit(env: Env) -> Option<GlobalRefundRateLimit> {
        env.storage()
            .instance()
            .get(&DataKey::GlobalRefundRateLimit)
    }
}
