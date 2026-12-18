//! EscrowContract entry points and helpers, part 2 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Admin sets an absolute initiation deadline and the required number of
    /// acceptances for a multi-party escrow.  Must be called before the
    /// deadline for `accept_multi_party_escrow` and
    /// `rollback_unaccepted_escrow` to work.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Admin address (must be in the multisig admin set).
    /// * `escrow_id` - Target multi-party escrow ID.
    /// * `deadline_seconds` - Seconds added to the current ledger timestamp
    ///   to compute the absolute acceptance deadline.
    /// * `required_acceptances` - Number of participants that must accept
    ///   before the escrow is considered fully accepted.
    pub fn set_initiation_deadline(
        env: Env,
        admin: Address,
        escrow_id: u64,
        deadline_seconds: u64,
        required_acceptances: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_initiation_deadline")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Verify the escrow exists.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let deadline = env.ledger().timestamp() + deadline_seconds;
        let config = InitiationDeadlineConfig {
            deadline,
            required_acceptances,
        };
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)),
            &config,
        );

        // Initialise status if it does not yet exist.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
        {
            let status = InitiationStatus {
                accepted_by: Vec::new(&env),
                rolled_back: false,
            };
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
                &status,
            );
        }

        Ok(())
    }

    /// A participant accepts the multi-party escrow during the initiation phase.
    ///
    /// Fails with:
    /// * `InitiationDeadlinePassed` — if the current timestamp is at or after
    ///   the deadline.
    /// * `BasicError::ParticipantNotFound` — if the caller is not in the
    ///   participant list.
    /// * `BasicError::AlreadyApproved` — if the caller has already accepted.
    pub fn accept_multi_party_escrow(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "accept_multi_party_escrow")?;

        let deadline_config: InitiationDeadlineConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if env.ledger().timestamp() >= deadline_config.deadline {
            return Err(Error::InitiationDeadlinePassed);
        }

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // Caller must be a participant in the escrow.
        let mut is_participant = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                is_participant = true;
                break;
            }
        }
        if !is_participant {
            return Err(Error::Basic(BasicError::ParticipantNotFound));
        }

        let mut status: InitiationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if status.accepted_by.contains(&caller) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        status.accepted_by.push_back(caller.clone());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
            &status,
        );

        MultiPartyEscrowAccepted {
            escrow_id,
            acceptor: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Rolls back an under-accepted multi-party escrow after its deadline.
    ///
    /// Each participant receives their `share_bps` fraction of `total_amount`
    /// back.  Transfers are attempted with `try_transfer` so that a frozen or
    /// deleted SEP-41 account for one participant does NOT revert the whole
    /// transaction — the other participants' refunds still go through.
    ///
    /// The escrow status is set to `Cancelled` regardless of how many
    /// individual refund transfers succeeded.
    ///
    /// Fails with:
    /// * `RollbackNotYetAvailable` — if the deadline has not elapsed.
    /// * `EscrowAlreadyFullyAccepted` — if the required number of acceptances
    ///   was already reached.
    /// * `RollbackAlreadyExecuted` — if rollback was already performed.
    pub fn rollback_unaccepted_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "rollback_unaccepted_escrow")?;

        let deadline_config: InitiationDeadlineConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if env.ledger().timestamp() < deadline_config.deadline {
            return Err(Error::RollbackNotYetAvailable);
        }

        let mut status: InitiationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if status.rolled_back {
            return Err(Error::RollbackAlreadyExecuted);
        }

        // Block rollback if the required number of acceptances was already reached.
        if status.accepted_by.len() >= deadline_config.required_acceptances {
            return Err(Error::EscrowAlreadyFullyAccepted);
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // CEI: mark as cancelled and rolled-back before transferring funds.
        escrow.status = EscrowStatus::Cancelled;
        status.rolled_back = true;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
            &status,
        );

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        let mut refunded_count: u32 = 0;
        let mut failed_count: u32 = 0;

        for p in escrow.participants.iter() {
            if p.share_bps == 0 {
                continue;
            }
            let amount = (escrow.total_amount * (p.share_bps as i128)) / 10_000;
            if amount <= 0 {
                continue;
            }
            // Use try_transfer so a frozen/deleted SEP-41 token account for
            // one participant does not revert the entire rollback and trap
            // the other participants' funds.
            match token_client.try_transfer(&contract_address, &p.address, &amount) {
                Ok(_) => refunded_count += 1,
                Err(_) => failed_count += 1,
            }
        }

        MultiPartyEscrowRolledBack {
            escrow_id,
            refunded_count,
            failed_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns the initiation-phase acceptance/rollback status for a
    /// multi-party escrow, or `None` if no deadline has been configured.
    pub fn get_initiation_status(env: Env, escrow_id: u64) -> Option<InitiationStatus> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
    }

    // ── END MULTI-PARTY INITIATION-PHASE ROLLBACK ──────────────────────────

    /// Creates multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `tokens` - List of token entries.
    /// * `release_timestamp` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_multi_token_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        tokens: Vec<TokenEntry>,
        release_timestamp: u64,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_multi_token_escrow")?;

        if tokens.len() == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if tokens.len() > 10 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Reject duplicate token addresses
        let len = tokens.len();
        for i in 0..len {
            let entry_i = tokens.get(i).unwrap();
            for j in (i + 1)..len {
                let entry_j = tokens.get(j).unwrap();
                if entry_i.token == entry_j.token {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiTokenCounter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();
        let token_count = tokens.len();

        let escrow = MultiTokenEscrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            tokens,
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiTokenCounter), &escrow_id);

        // CEI: escrow state is persisted above; pull each token amount into
        // the contract last. Any failed transfer reverts the whole invocation.
        let contract_address = env.current_contract_address();
        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            token_client.transfer(&customer, &contract_address, &entry.amount);
        }

        MultiTokenEscrowCreated {
            escrow_id,
            customer,
            merchant,
            token_count,
            release_timestamp,
        }
        .publish(&env);

        // Funds are now locked: storage must outlive the escrow's deadlines.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(escrow_id)
    }

    /// Releases multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_multi_token_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "release_multi_token_escrow")?;
        let mut escrow: MultiTokenEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // Pre-flight: verify balances so a partial failure can't leave the escrow
        // half-released. If any token is unavailable, nothing moves.
        let contract_address = env.current_contract_address();
        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            let balance = match token_client.try_balance(&contract_address) {
                Ok(Ok(b)) => b,
                _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
            };
            if balance < entry.amount {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        // CEI: persist the Released status before any outbound transfer. If a
        // transfer fails, returning Err rolls back this write as well.
        let token_count = escrow.tokens.len();
        escrow.status = EscrowStatus::Released;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            if token_client
                .try_transfer(&contract_address, &escrow.merchant, &entry.amount)
                .is_err()
            {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        MultiTokenEscrowReleased {
            escrow_id,
            merchant: escrow.merchant,
            token_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiTokenEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_token_escrow(env: Env, escrow_id: u64) -> Result<MultiTokenEscrow, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Cancels a multi-party escrow and refunds the full amount to the customer.
    ///
    /// This can only be called by the original customer after the `release_timestamp`
    /// has passed, and only if the escrow is still in a `Locked` state (i.e., not
    /// released, disputed, or already cancelled).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment.
    /// * `customer` - The customer who created the escrow (must authorize).
    /// * `escrow_id` - The ID of the multi-party escrow to cancel.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the escrow is not found, the caller is not the customer,
    /// the escrow is not in a cancellable state, or the release time has not passed.
    pub fn cancel_multi_party_escrow(
        env: Env,
        customer: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "cancel_multi_party_escrow")?;

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: Cancelled status is persisted before the refund transfer.
        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        let token_client = token::Client::new(&env, &escrow.token);
        token_client.transfer(
            &env.current_contract_address(),
            &customer,
            &escrow.total_amount,
        );

        Ok(())
    }

    /// Cancels a multi-token escrow and refunds all tokens to the customer.
    ///
    /// This can only be called by the original customer after the `release_timestamp`
    /// has passed, and only if the escrow is still in a `Locked` state.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment.
    /// * `customer` - The customer who created the escrow (must authorize).
    /// * `escrow_id` - The ID of the multi-token escrow to cancel.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the escrow is not found, the caller is not the customer,
    /// the escrow is not in a cancellable state, or the release time has not passed.
    pub fn cancel_multi_token_escrow(
        env: Env,
        customer: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "cancel_multi_token_escrow")?;

        let mut escrow: MultiTokenEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: Cancelled status is persisted before the refund transfers.
        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            token_client.transfer(&env.current_contract_address(), &customer, &entry.amount);
        }

        Ok(())
    }

    /// Returns escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Escrow value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow(env: &Env, escrow_id: u64) -> Escrow {
        storage::extend_instance(env);
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .expect("Escrow not found")
    }

    /// Approves escrow release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `signer` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_escrow_release(env: Env, signer: Address, escrow_id: u64) -> Result<(), Error> {
        signer.require_auth();
        Self::require_not_paused(&env, "approve_escrow_release")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut release_multisig: EscrowReleaseMultisig = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if !release_multisig.signers.contains(&signer) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if release_multisig.approvals.contains(&signer) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        release_multisig.approvals.push_back(signer.clone());
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)),
            &release_multisig,
        );

        ParticipantApproved {
            escrow_id,
            approver: signer,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `early_release` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_escrow(
        env: Env,
        admin: Address,
        escrow_id: u64,
        early_release: bool,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_escrow")?;

        if EscrowContract::verify_observer_access(env.clone(), escrow_id, admin.clone()) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // A registered trusted bridge (e.g. the payment contract) is exempt
        // from the admin/multisig checks below: it isn't a multisig admin,
        // and its early releases are triggered by an already-verified
        // completion event on the calling contract, not by a human admin
        // self-servicing a bypass of the release timelock.
        if !Self::is_trusted_bridge(&env, &admin) {
            let config = Self::get_multisig_config(env.clone());
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }

            // Check if this is being called from execute_queued_action

            if config.admins.contains(&admin) && early_release {
                // Admin force release requires time-lock
                return Err(Error::Basic(BasicError::Unauthorized));
            }
        }

        Self::internal_release_escrow(env, admin, escrow_id, early_release, None)
    }

    pub(crate) fn can_release_escrow(env: Env, escrow_id: u64, early_release: bool) -> Result<(), Error> {
        let current_time: u64 = env.ledger().timestamp();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Guard: block release if any child escrows are unresolved
        if !Self::can_parent_release(env.clone(), escrow_id) {
            return Err(Error::Escrow(EscrowError::ChildrenNotResolved));
        }

        // Guard: block full release if any sub-accounts remain unreleased
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                if !sub.released {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
            }
        }

        match escrow.status {
            EscrowStatus::Locked => {
                if !early_release {
                    if current_time < escrow.release_timestamp {
                        return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
                    }

                    if current_time < escrow.hold_period_until {
                        return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                    }
                }
                Ok(())
            }
            EscrowStatus::Released => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::Disputed => Err(Error::Escrow(EscrowError::InvalidStatus)),
            EscrowStatus::Resolved => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::Cancelled => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::ExpiredRefunded => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::DormantNoticePeriod => Err(Error::Escrow(EscrowError::InvalidStatus)),
        }
    }

    pub(crate) fn internal_release_escrow(
        env: Env,
        _admin: Address,
        escrow_id: u64,
        early_release: bool,
        recipient_override: Option<Address>,
    ) -> Result<(), Error> {
        let current_time: u64 = env.ledger().timestamp();

        Self::can_release_escrow(env.clone(), escrow_id, early_release)?;

        if let Some(release_multisig) = env
            .storage()
            .instance()
            .get::<DataKey, EscrowReleaseMultisig>(&DataKey::Escrow(EscrowKey::ReleaseMultisig(
                escrow_id,
            )))
        {
            if (release_multisig.approvals.len() as u32) < release_multisig.threshold {
                return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
            }
        }

        // Mark the escrow as completed (Released) and persist it BEFORE any
        // token transfer below. can_release_escrow() has already verified the
        // escrow is Locked, so a re-entrant or repeated release call observes
        // the Released status and is rejected with AlreadyProcessed instead of
        // paying the merchant twice.
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        escrow.status = EscrowStatus::Released;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        let fee_amount =
            fixed_math::mul_div_ceil_or_panic(&env, distributable, escrow.fee_bps, 10000);
        let merchant_amount = distributable - fee_amount;
        let fee_config = Self::get_escrow_fee_config(env.clone());

        if fee_amount > 0 && fee_config.fee_recipient == env.current_contract_address() {
            let mut acc: i128 = env
                .storage()
                .instance()
                .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                    escrow.token.clone(),
                )))
                .unwrap_or(0);
            acc += fee_amount;
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::AccumulatedFees(escrow.token.clone())),
                &acc,
            );
        }

        // Update reputation for both parties on successful completion.
        EscrowContract::update_reputation_on_completion(&env, &escrow.merchant);
        EscrowContract::update_reputation_on_completion(&env, &escrow.customer);

        // Apply the duration-weighted tenure bonus when configured. Dispute-free
        // completions reward longer-running agreements more; the once-per-escrow
        // guard makes repeated invocations harmless, so errors are ignored here.
        if EscrowContract::get_tenure_config(env.clone()).is_some() {
            let _ =
                EscrowContract::apply_tenure_bonus(env.clone(), escrow_id, escrow.merchant.clone());
            let _ =
                EscrowContract::apply_tenure_bonus(env.clone(), escrow_id, escrow.customer.clone());
        }

        // Update global analytics
        let duration = current_time.saturating_sub(escrow.created_at);
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        let old_released = analytics.total_escrows_released;
        analytics.total_escrows_released += 1;
        analytics.total_value_released += distributable;
        analytics.avg_escrow_duration_seconds = if old_released == 0 {
            duration
        } else {
            (analytics
                .avg_escrow_duration_seconds
                .saturating_mul(old_released)
                + duration)
                / analytics.total_escrows_released
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        let merchant_addr = escrow.merchant.clone();
        let customer_addr = escrow.customer.clone();
        let rel_amount = distributable;
        EscrowContract::update_customer_analytics(&env, &customer_addr, |a| {
            a.total_escrows_released += 1;
            a.total_value_released += rel_amount;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant_addr, |a| {
            a.total_escrows_released += 1;
            a.total_value_released += rel_amount;
        });

        // CEI: status, fee accumulator, reputation and analytics are all
        // persisted above. External token transfers happen last.
        if fee_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &fee_config.fee_recipient,
                fee_amount,
            )?;

            EscrowFeeCollected {
                escrow_id,
                fee_amount,
                recipient: fee_config.fee_recipient.clone(),
            }
            .publish(&env);
        }

        let recipient = recipient_override.unwrap_or(escrow.merchant.clone());
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &recipient,
            merchant_amount,
        )?;

        EscrowReleased {
            escrow_id,
            recipient,
            amount: distributable,
            token: escrow.token,
        }
        .publish(&env);

        Ok(())
    }

    /// Refunds escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn refund_escrow(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        caller.require_auth();
        Self::require_not_paused(&env, "refund_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        match escrow.status {
            EscrowStatus::Locked => {
                let current_time = env.ledger().timestamp();
                if current_time < escrow.hold_period_until {
                    return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                }
                escrow.status = EscrowStatus::Resolved;
            }
            EscrowStatus::DormantNoticePeriod => {
                // Buyer/seller activity during dormant window cancels the keeper timer.
                Self::cancel_dormant_notice(&env, escrow_id);
                // Re-evaluate as if Locked (hold period check still applies).
                let current_time = env.ledger().timestamp();
                if current_time < escrow.hold_period_until {
                    return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                }
                // Reload after reset.
                escrow = EscrowContract::get_escrow(&env, escrow_id);
                escrow.status = EscrowStatus::Resolved;
            }
            EscrowStatus::Disputed => {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => {
                return Err(Error::Escrow(EscrowError::AlreadyProcessed))
            }
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // CEI: Resolved status is persisted above before refunding the customer.
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.customer,
            distributable,
        )?;

        EscrowResolved {
            escrow_id,
            released_to_merchant: false,
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Files or manages a dispute for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn dispute_escrow(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        caller.require_auth();
        Self::require_not_paused(&env, "dispute_escrow")?;

        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only customer or merchant can dispute
        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Only an active (Locked) escrow can be disputed. Completed (Released)
        // and refunded (Resolved/Cancelled) escrows are terminal, and an
        // already-Disputed escrow cannot be re-opened. This check runs before
        // any collateral is pulled from the caller.
        // A DormantNoticePeriod escrow is also disputeable; the act of disputing
        // cancels the dormant timer and resets it to Locked first.
        if escrow.status == EscrowStatus::DormantNoticePeriod {
            Self::cancel_dormant_notice(&env, escrow_id);
            // Reload escrow after cancellation (now Locked again).
            escrow = EscrowContract::get_escrow(&env, escrow_id);
        }
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Handle collateral
        let config = Self::get_dispute_config(env.clone());
        if config.collateral_enabled && config.collateral_amount > 0 {
            // Validate collateral-to-loan ratio
            // Formula: collateral_amount * 10000 >= escrow_amount * min_collateral_ratio_bps
            if config.collateral_amount * 10000
                < escrow.amount * config.min_collateral_ratio_bps as i128
            {
                return Err(Error::Action(ActionError::InsufficientCollateral));
            }

            let collateral = DisputeCollateral {
                escrow_id,
                disputing_party: caller.clone(),
                amount: config.collateral_amount,
                token: config.collateral_token.clone(),
                deposited_at: env.ledger().timestamp(),
            };
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::Collateral(escrow_id)),
                &collateral,
            );

            CollateralDeposited {
                escrow_id,
                party: caller.clone(),
                amount: config.collateral_amount,
            }
            .publish(&env);
        }

        match escrow.status {
            EscrowStatus::Locked => {
                escrow.status = EscrowStatus::Disputed;
                escrow.dispute_started_at = env.ledger().timestamp();
                escrow.last_activity_at = escrow.dispute_started_at;
                // Set evidence submission deadline from the configured window
                let evidence_deadline_seconds =
                    Self::get_evidence_deadline_config(env.clone()).evidence_deadline_seconds;
                escrow.evidence_deadline =
                    Some(escrow.dispute_started_at + evidence_deadline_seconds);

                EvidenceDeadlineSet {
                    escrow_id,
                    deadline: escrow.evidence_deadline.unwrap(),
                    set_at: escrow.dispute_started_at,
                }
                .publish(&env);

                // Issue #50: emit a comprehensive lifecycle event when a
                // dispute is opened.
                DisputeOpened {
                    escrow_id,
                    initiator: caller.clone(),
                    amount: escrow.amount,
                    opened_at: escrow.dispute_started_at,
                }
                .publish(&env);
            }
            // Unreachable: non-Locked statuses are rejected above.
            _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_disputes += 1;
        analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
            (analytics.total_disputes as i128 * 10000) / analytics.total_escrows_created as i128
        } else {
            0
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        let customer_addr = escrow.customer.clone();
        let merchant_addr = escrow.merchant.clone();
        EscrowContract::update_customer_analytics(&env, &customer_addr, |a| {
            a.total_disputes += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant_addr, |a| {
            a.total_disputes += 1;
        });

        // CEI: the Disputed status, collateral record and analytics are all
        // persisted above; the collateral deposit is the last interaction.
        if config.collateral_enabled && config.collateral_amount > 0 {
            let token_client = token::Client::new(&env, &config.collateral_token);
            token_client.transfer(
                &caller,
                &env.current_contract_address(),
                &config.collateral_amount,
            );
        }

        EscrowDisputed {
            escrow_id,
            disputed_by: caller,
        }
        .publish(&env);

        // A dispute extends the lock: keep storage alive through its grace.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(())
    }

    /// Keeper maintenance (the issue's `batch_bump_critical_escrows_and_payments`;
    /// Soroban caps contract function names at 32 characters): extends
    /// storage for every escrow in `ids` that
    /// still locks funds (`Locked` or `Disputed`) so it outlives that
    /// escrow's deadline plus its dispute grace period. Unknown and finished
    /// escrows are skipped. Anyone may call it; it only extends TTLs.
    ///
    /// Returns how many escrows were critical and bumped.
    ///
    /// # Errors
    /// `BatchTooLarge` for more than [`MAX_TTL_BUMP_BATCH`] ids.
    pub fn batch_bump_critical(env: Env, ids: Vec<u64>) -> Result<u32, Error> {
        if ids.len() > MAX_TTL_BUMP_BATCH {
            return Err(Error::Escrow(EscrowError::BatchTooLarge));
        }
        let mut bumped = 0u32;
        for escrow_id in ids.iter() {
            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            {
                if Self::keep_escrow_alive(&env, &escrow) > 0 {
                    bumped += 1;
                }
            }
        }
        Ok(bumped)
    }

    /// Storage tier of an escrow: funds-locking states are
    /// `CriticalActiveLock`, finished ones `TerminalAuditRecord`.
    pub(crate) fn escrow_storage_tier(status: &EscrowStatus) -> StorageTier {
        match status {
            EscrowStatus::Locked | EscrowStatus::Disputed | EscrowStatus::DormantNoticePeriod => {
                StorageTier::CriticalActiveLock
            }
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => StorageTier::TerminalAuditRecord,
        }
    }

    /// Latest business deadline of an escrow: release, expiry or hold end.
    pub(crate) fn escrow_deadline(escrow: &Escrow) -> u64 {
        escrow
            .release_timestamp
            .max(escrow.expiry_timestamp)
            .max(escrow.hold_period_until)
    }

    /// Time after the deadline during which the escrow can still be
    /// disputed, escalated or appealed.
    pub(crate) fn escrow_dispute_grace(escrow: &Escrow) -> u64 {
        escrow.escalation_timeout.max(APPEAL_WINDOW_SECONDS)
    }

    /// Escrows are kept in instance storage, which shares one TTL. For a
    /// funds-locking escrow, extend that TTL so it outlives the escrow's
    /// deadline plus dispute grace. Returns the TTL target, or 0 for a
    /// finished escrow (left to the normal instance bump).
    pub(crate) fn keep_escrow_alive(env: &Env, escrow: &Escrow) -> u32 {
        let tier = Self::escrow_storage_tier(&escrow.status);
        if tier != StorageTier::CriticalActiveLock {
            return 0;
        }
        storage::extend_instance_until(
            env,
            tier,
            Self::escrow_deadline(escrow),
            Self::escrow_dispute_grace(escrow),
        )
    }

    /// Submits evidence.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `ipfs_hash` - IPFS hash pointing to submitted evidence.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn submit_evidence(
        env: Env,
        caller: Address,
        escrow_id: u64,
        ipfs_hash: String,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check evidence submission deadline and apply grace period extension if submitted close to deadline
        if let Some(mut deadline) = escrow.evidence_deadline {
            let current_time = env.ledger().timestamp();
            if current_time > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: current_time,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }

            // Issue #108: Grace period front-running mitigation
            // If evidence is submitted within 2 hours (7200s) of deadline, extend by 24 hours (86400s)
            const GRACE_TRIGGER_WINDOW: u64 = 7200; // 2 hours
            const GRACE_EXTENSION_DURATION: u64 = 86400; // 24 hours
            if deadline.saturating_sub(current_time) <= GRACE_TRIGGER_WINDOW {
                let previous_deadline = deadline;
                deadline = deadline.saturating_add(GRACE_EXTENSION_DURATION);
                let mut updated_escrow = escrow.clone();
                updated_escrow.evidence_deadline = Some(deadline);
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::Data(escrow_id)),
                    &updated_escrow,
                );

                EvidenceDeadlineExtended {
                    escrow_id,
                    previous_deadline,
                    new_deadline: deadline,
                    extended_at: current_time,
                }
                .publish(&env);
            }
        }

        EscrowContract::append_evidence_entry(&env, escrow_id, caller, ipfs_hash)
    }

    /// One-time commitment of the evidence Merkle root for an escrow (must be disputed).
    pub fn commit_evidence_root(
        env: Env,
        caller: Address,
        escrow_id: u64,
        merkle_root: BytesN<32>,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "commit_evidence_root")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::EvidenceCommitment(escrow_id)))
        {
            return Err(Error::Basic(BasicError::RootAlreadyCommitted));
        }
        let commitment = EvidenceCommitment {
            escrow_id,
            merkle_root,
            committed_at: env.ledger().timestamp(),
            committed_by: caller,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceCommitment(escrow_id)),
            &commitment,
        );
        Ok(())
    }

    /// Submit evidence bytes with a Keccak Merkle proof against the committed root.
    ///
    /// Leaf hash is `keccak256(evidence)`. If no root was committed for this escrow,
    /// behaves like [`Self::submit_evidence`] using the UTF-8-safe prefix of `evidence`
    /// as the stored reference string (same unverified path as legacy submissions).
    ///
    /// Invalid proofs return [`Error::Basic(BasicError::InvalidMerkleProof)`] and emit **no** event.
    pub fn submit_evidence_with_proof(
        env: Env,
        caller: Address,
        escrow_id: u64,
        evidence: Bytes,
        proof: Vec<BytesN<32>>,
        leaf_index: u32,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence_with_proof")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow_check = EscrowContract::get_escrow(&env, escrow_id);
        if escrow_check.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow_check.customer != caller && escrow_check.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let commitment_opt =
            env.storage()
                .instance()
                .get::<DataKey, EvidenceCommitment>(&DataKey::Escrow(
                    EscrowKey::EvidenceCommitment(escrow_id),
                ));

        if commitment_opt.is_none() {
            let ipfs_hash = EscrowContract::evidence_bytes_to_label_string(&env, evidence);
            return EscrowContract::append_evidence_entry(&env, escrow_id, caller, ipfs_hash);
        }

        let commitment = commitment_opt.unwrap();
        let leaf_hash: BytesN<32> = env.crypto().keccak256(&evidence).into();
        if !EscrowContract::verify_keccak_merkle_proof(
            &env,
            leaf_hash,
            proof,
            leaf_index,
            commitment.merkle_root,
        ) {
            return Err(Error::Basic(BasicError::InvalidMerkleProof));
        }

        let ipfs_hash = EscrowContract::evidence_bytes_to_label_string(&env, evidence);
        EscrowContract::append_evidence_entry(&env, escrow_id, caller, ipfs_hash)
    }

    /// Returns evIDence commitment.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(EvidenceCommitment)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_evidence_commitment(env: Env, escrow_id: u64) -> Result<EvidenceCommitment, Error> {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        env.storage()
            .instance()
            .get::<DataKey, EvidenceCommitment>(&DataKey::Escrow(EscrowKey::EvidenceCommitment(
                escrow_id,
            )))
            .ok_or(Error::Basic(BasicError::RootAlreadyCommitted))
    }

    // ── Evidence Bundle Commitment ────────────────────────────────────────────

    /// Commits a Merkle-root bundle for a disputed escrow, anchoring a large set of
    /// off-chain evidence leaves without storing raw data on-chain.
    ///
    /// Multiple bundles may be committed per escrow (one per party per call). Each
    /// bundle is identified by a monotonically incrementing `bundle_id` scoped to the
    /// escrow and stored at `EscrowKey::EvidenceBundle(escrow_id, bundle_id)`.
    ///
    /// # CID URI validation rules
    /// * Length: 32–128 bytes (UTF-8 encoded, ASCII range enforced).
    /// * Prefix: must start with `"bafy"`, `"bafk"`, `"Qm"`, or `"ar://"`.
    /// * Character set: no ASCII control characters (bytes 0x00–0x1F, 0x7F).
    ///
    /// # Duplicate root rejection
    /// A given `(escrow_id, submitter)` pair may only commit each unique `merkle_root`
    /// once. Resubmitting the same root returns `EscrowError::DuplicateMerkleRoot`.
    ///
    /// # Evidence deadline enforcement
    /// Rejected with `ActionError::EvidenceDeadlinePassed` when `now > deadline`.
    ///
    /// # Arguments
    /// * `env`         - Soroban environment.
    /// * `submitter`   - Caller; must be the escrow customer or merchant.
    /// * `escrow_id`   - Target escrow (must be `Disputed`).
    /// * `merkle_root` - 32-byte keccak-256 root over the leaf set.
    /// * `cid_uri`     - IPFS CIDv1 or Arweave TX URI (32–128 ASCII bytes).
    /// * `leaf_count`  - Number of leaves; must be > 0 and <= 10_000.
    ///
    /// # Returns
    /// The newly assigned `bundle_id` (1-based) on success.
    pub fn commit_evidence_bundle(
        env: Env,
        submitter: Address,
        escrow_id: u64,
        merkle_root: BytesN<32>,
        cid_uri: String,
        leaf_count: u32,
    ) -> Result<u32, Error> {
        submitter.require_auth();
        Self::require_not_paused(&env, "commit_evidence_bundle")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = Self::get_escrow(&env, escrow_id);

        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        if escrow.customer != submitter && escrow.merchant != submitter {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        const MAX_LEAF_COUNT: u32 = 10_000;
        if leaf_count == 0 || leaf_count > MAX_LEAF_COUNT {
            return Err(Error::Escrow(EscrowError::InvalidBundleLeafCount));
        }

        Self::validate_cid_uri(&env, &cid_uri)?;

        let now = env.ledger().timestamp();

        // Evidence deadline enforcement.
        if let Some(deadline) = escrow.evidence_deadline {
            if now > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: now,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }
        }

        // Duplicate root rejection for this (escrow_id, submitter) pair.
        let dup_key = DataKey::Escrow(EscrowKey::EvidenceBundleDupRoot(
            escrow_id,
            submitter.clone(),
        ));
        if let Some(prev_root) = env
            .storage()
            .instance()
            .get::<DataKey, BytesN<32>>(&dup_key)
        {
            if prev_root == merkle_root {
                return Err(Error::Escrow(EscrowError::DuplicateMerkleRoot));
            }
        }

        // Assign bundle_id (1-based).
        let prev_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)))
            .unwrap_or(0);
        let bundle_id = prev_count + 1;

        let commitment = EvidenceBundleCommitment {
            bundle_id,
            escrow_id,
            submitter: submitter.clone(),
            merkle_root: merkle_root.clone(),
            cid_uri,
            leaf_count,
            submitted_at: now,
        };

        // CEI: persist all state before event emission.
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceBundle(escrow_id, bundle_id)),
            &commitment,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)),
            &bundle_id,
        );
        env.storage().instance().set(&dup_key, &merkle_root);

        EvidenceBundleCommitted {
            escrow_id,
            bundle_id,
            submitter,
            merkle_root,
            leaf_count,
            submitted_at: now,
        }
        .publish(&env);

        Ok(bundle_id)
    }

    /// Verifies that `item_hash` is a valid leaf in the Merkle tree committed in
    /// `(escrow_id, bundle_id)`.
    ///
    /// Uses the standard binary keccak-256 Merkle inclusion proof algorithm:
    /// each proof element is the sibling node at that tree level, ordered
    /// bottom-up from the leaf to the root.
    ///
    /// # Returns
    /// * `true`  – proof valid; `item_hash` is in the committed tree.
    /// * `false` – bundle not found, or proof is invalid.
    pub fn verify_evidence_bundle_item(
        env: Env,
        escrow_id: u64,
        bundle_id: u32,
        item_hash: BytesN<32>,
        merkle_proof: Vec<BytesN<32>>,
        leaf_index: u32,
    ) -> bool {
        let commitment_opt = env
            .storage()
            .instance()
            .get::<DataKey, EvidenceBundleCommitment>(&DataKey::Escrow(EscrowKey::EvidenceBundle(
                escrow_id, bundle_id,
            )));

        match commitment_opt {
            None => false,
            Some(commitment) => Self::verify_keccak_merkle_proof(
                &env,
                item_hash,
                merkle_proof,
                leaf_index,
                commitment.merkle_root,
            ),
        }
    }

    /// Returns the `EvidenceBundleCommitment` for a given `(escrow_id, bundle_id)`,
    /// or `None` if the bundle has not been committed.
    pub fn get_evidence_bundle(
        env: Env,
        escrow_id: u64,
        bundle_id: u32,
    ) -> Option<EvidenceBundleCommitment> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundle(
                escrow_id, bundle_id,
            )))
    }

    /// Returns the number of bundles committed for a given escrow (0 if none).
    pub fn get_evidence_bundle_count(env: Env, escrow_id: u64) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)))
            .unwrap_or(0)
    }

    /// Validates a CID URI string for `commit_evidence_bundle`.
    ///
    /// Rules:
    /// - Length 32–128 bytes.
    /// - Starts with `"bafy"`, `"bafk"`, `"Qm"`, or `"ar://"`.
    /// - No ASCII control characters (0x00–0x1F or 0x7F).
    pub(crate) fn validate_cid_uri(env: &Env, uri: &String) -> Result<(), Error> {
        const MIN_URI_LEN: u32 = 32;
        const MAX_URI_LEN: u32 = 128;

        let len = uri.len();
        if len < MIN_URI_LEN || len > MAX_URI_LEN {
            return Err(Error::Escrow(EscrowError::InvalidCidUri));
        }

        // Soroban String::to_xdr() prepends a 4-byte big-endian length header.
        let uri_bytes = uri.to_xdr(env);
        const XDR_HEADER: u32 = 4;

        // Validate character set: no ASCII control chars.
        for i in XDR_HEADER..XDR_HEADER + len {
            let b = uri_bytes.get(i).unwrap_or(0);
            if b < 0x20 || b == 0x7F {
                return Err(Error::Escrow(EscrowError::InvalidCidUri));
            }
        }

        // Validate prefix.
        let b0 = uri_bytes.get(XDR_HEADER).unwrap_or(0);
        let b1 = uri_bytes.get(XDR_HEADER + 1).unwrap_or(0);
        let b2 = uri_bytes.get(XDR_HEADER + 2).unwrap_or(0);
        let b3 = uri_bytes.get(XDR_HEADER + 3).unwrap_or(0);
        let b4 = uri_bytes.get(XDR_HEADER + 4).unwrap_or(0);

        // "bafy" = 0x62 0x61 0x66 0x79
        let is_bafy = b0 == 0x62 && b1 == 0x61 && b2 == 0x66 && b3 == 0x79;
        // "bafk" = 0x62 0x61 0x66 0x6B
        let is_bafk = b0 == 0x62 && b1 == 0x61 && b2 == 0x66 && b3 == 0x6B;
        // "Qm"   = 0x51 0x6D
        let is_qm = b0 == 0x51 && b1 == 0x6D;
        // "ar://" = 0x61 0x72 0x3A 0x2F 0x2F
        let is_ar = b0 == 0x61 && b1 == 0x72 && b2 == 0x3A && b3 == 0x2F && b4 == 0x2F;

        if !(is_bafy || is_bafk || is_qm || is_ar) {
            return Err(Error::Escrow(EscrowError::InvalidCidUri));
        }

        Ok(())
    }

    pub(crate) fn verify_keccak_merkle_proof(
        env: &Env,
        leaf_hash: BytesN<32>,
        proof: Vec<BytesN<32>>,
        leaf_index: u32,
        root: BytesN<32>,
    ) -> bool {
        let mut computed = leaf_hash;
        let mut idx = leaf_index as u64;
        let mut i = 0u32;
        while i < proof.len() {
            let sibling = proof.get(i).unwrap();
            computed = if idx % 2 == 0 {
                EscrowContract::hash_keccak_pair(env, computed, sibling)
            } else {
                EscrowContract::hash_keccak_pair(env, sibling.clone(), computed)
            };
            idx /= 2;
            i += 1;
        }
        computed == root
    }

    pub(crate) fn hash_keccak_pair(env: &Env, left: BytesN<32>, right: BytesN<32>) -> BytesN<32> {
        let la = left.to_array();
        let ra = right.to_array();
        let mut raw = [0u8; 64];
        raw[..32].copy_from_slice(&la);
        raw[32..].copy_from_slice(&ra);
        let buf = Bytes::from_array(env, &raw);
        env.crypto().keccak256(&buf).into()
    }

    pub(crate) fn evidence_bytes_to_label_string(env: &Env, evidence: Bytes) -> String {
        const CAP: u32 = 160;
        let n = core::cmp::min(evidence.len(), CAP);
        let mut tmp = [0u8; 160];
        let mut j = 0u32;
        while j < n {
            tmp[j as usize] = evidence.get(j).unwrap();
            j += 1;
        }
        String::from_bytes(env, &tmp[..n as usize])
    }

    pub(crate) fn append_evidence_entry(
        env: &Env,
        escrow_id: u64,
        caller: Address,
        ipfs_hash: String,
    ) -> Result<(), Error> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)))
            .unwrap_or(0);
        let evidence = Evidence {
            submitter: caller.clone(),
            ipfs_hash: ipfs_hash.clone(),
            submitted_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Evidence(escrow_id, count)),
            &evidence,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)),
            &(count + 1),
        );
        let mut escrow = EscrowContract::get_escrow(env, escrow_id);
        escrow.last_activity_at = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        EvidenceSubmitted {
            escrow_id,
            submitter: caller,
            ipfs_hash,
        }
        .publish(env);
        Ok(())
    }

    /// Returns evIDence count.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence_count(env: &Env, escrow_id: u64) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)))
            .unwrap_or(0)
    }

    /// Returns evIDence.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Evidence> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence(env: Env, escrow_id: u64, limit: u64, offset: u64) -> Vec<Evidence> {
        let total: u64 = EscrowContract::get_evidence_count(&env, escrow_id);
        let mut items = Vec::new(&env);
        if limit == 0 || offset >= total {
            return items;
        }
        let end = core::cmp::min(total, offset.saturating_add(limit));
        let mut i = offset;
        while i < end {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                items.push_back(ev);
            }
            i += 1;
        }
        items
    }
}
