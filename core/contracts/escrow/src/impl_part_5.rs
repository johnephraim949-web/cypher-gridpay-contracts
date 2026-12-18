//! EscrowContract entry points and helpers, part 5 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    pub(crate) fn dispatch_action(env: &Env, proposal: &AdminProposal) -> Result<(), Error> {
        match proposal.action_type {
            ActionType::ReleaseEscrow => {
                let escrow_id = EscrowContract::read_u64_from_bytes(&proposal.data, 0);
                let early_release = proposal.data.get(8).unwrap_or(0) != 0;

                if !env
                    .storage()
                    .instance()
                    .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    return Err(Error::Escrow(EscrowError::NotFound));
                }

                let current_time: u64 = env.ledger().timestamp();
                let mut escrow = EscrowContract::get_escrow(env, escrow_id);

                if escrow.status == EscrowStatus::DormantNoticePeriod {
                    // Admin activity cancels the keeper timer, as party activity does.
                    EscrowContract::cancel_dormant_notice(env, escrow_id);
                    escrow = EscrowContract::get_escrow(env, escrow_id);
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
                        escrow.status = EscrowStatus::Released;
                    }
                    EscrowStatus::Released => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::Disputed => {
                        return Err(Error::Escrow(EscrowError::InvalidStatus))
                    }
                    EscrowStatus::Resolved => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::Cancelled | EscrowStatus::ExpiredRefunded => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::DormantNoticePeriod => {
                        return Err(Error::Escrow(EscrowError::InvalidStatus))
                    }
                }

                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                // Issue #243: commit the finalized escrow to the Merkle accumulator.
                storage::append_archived_leaf(env, storage::archived_record_leaf(env, &escrow));

                // Sub-account milestone ledgers are isolated from the parent: a
                // parent-level liquidation may only touch the parent's own remainder.
                let distributable = EscrowContract::parent_liquidatable_amount(env, &escrow);
                let fee_amount =
                    fixed_math::mul_div_ceil_or_panic(env, distributable, escrow.fee_bps, 10000);
                let merchant_amount = distributable - fee_amount;
                let fee_config = EscrowContract::get_escrow_fee_config(env.clone());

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
                        &DataKey::Participant(ParticipantKey::AccumulatedFees(
                            escrow.token.clone(),
                        )),
                        &acc,
                    );
                }

                EscrowContract::update_reputation_on_completion(env, &escrow.merchant);
                EscrowContract::update_reputation_on_completion(env, &escrow.customer);

                // Update analytics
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
                EscrowContract::update_merchant_analytics(env, &escrow.merchant, |a| {
                    a.total_escrows_released += 1;
                    a.total_value_released += distributable;
                });
                EscrowContract::update_customer_analytics(env, &escrow.customer, |a| {
                    a.total_escrows_released += 1;
                    a.total_value_released += distributable;
                });

                // CEI: status, fee accumulator, reputation and analytics are
                // persisted above. External token transfers happen last.
                if fee_amount > 0 {
                    EscrowContract::transfer_if_token_contract(
                        env,
                        &escrow.token,
                        &fee_config.fee_recipient,
                        fee_amount,
                    )?;

                    EscrowFeeCollected {
                        escrow_id,
                        fee_amount,
                        recipient: fee_config.fee_recipient.clone(),
                    }
                    .publish(env);
                }

                EscrowContract::transfer_if_token_contract(
                    env,
                    &escrow.token,
                    &escrow.merchant,
                    merchant_amount,
                )?;

                EscrowReleased {
                    escrow_id,
                    recipient: escrow.merchant.clone(),
                    amount: distributable,
                    token: escrow.token,
                }
                .publish(env);
            }
            ActionType::ResolveDispute => {
                let escrow_id = EscrowContract::read_u64_from_bytes(&proposal.data, 0);
                let release_to_merchant = proposal.data.get(8).unwrap_or(0) != 0;

                if !env
                    .storage()
                    .instance()
                    .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    return Err(Error::Escrow(EscrowError::NotFound));
                }

                let mut escrow = EscrowContract::get_escrow(env, escrow_id);

                match escrow.status {
                    EscrowStatus::Disputed => {
                        escrow.status = if release_to_merchant {
                            EscrowStatus::Released
                        } else {
                            EscrowStatus::Resolved
                        };
                    }
                    _ => return Err(Error::Action(ActionError::NotDisputed)),
                }

                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

                let (winner, loser) = if release_to_merchant {
                    (escrow.merchant.clone(), escrow.customer.clone())
                } else {
                    (escrow.customer.clone(), escrow.merchant.clone())
                };
                EscrowContract::update_reputation_on_dispute_outcome(env, &winner, &loser);

                // Update analytics
                let mut analytics: EscrowAnalytics = env
                    .storage()
                    .instance()
                    .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
                    .unwrap_or(EscrowAnalytics::default_value());
                analytics.total_resolutions += 1;
                analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
                    (analytics.total_disputes as i128 * 10000)
                        / analytics.total_escrows_created as i128
                } else {
                    0
                };
                env.storage()
                    .instance()
                    .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);
                EscrowContract::update_merchant_analytics(env, &escrow.merchant, |a| {
                    a.total_resolutions += 1;
                });
                EscrowContract::update_customer_analytics(env, &escrow.customer, |a| {
                    a.total_resolutions += 1;
                });

                // Sub-account milestone ledgers are isolated from the parent: a
                // parent-level liquidation may only touch the parent's own remainder.
                let distributable = EscrowContract::parent_liquidatable_amount(env, &escrow);
                // CEI: status, reputation and analytics are persisted above.
                EscrowContract::transfer_if_token_contract(
                    env,
                    &escrow.token,
                    &winner,
                    distributable,
                )?;

                EscrowResolved {
                    escrow_id,
                    released_to_merchant: release_to_merchant,
                    amount: distributable,
                }
                .publish(env);
            }
            ActionType::AddAdmin => {
                let new_admin = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if !config.admins.contains(&new_admin) {
                    config.admins.push_back(new_admin.clone());
                    config.total_admins += 1;
                    env.storage()
                        .instance()
                        .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                    AdminAdded { admin: new_admin }.publish(env);
                }
            }
            ActionType::RemoveAdmin => {
                let admin_to_remove = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if config.total_admins <= config.required_signatures {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                let mut new_admins = Vec::new(env);
                for a in config.admins.iter() {
                    if a != admin_to_remove {
                        new_admins.push_back(a);
                    }
                }
                config.admins = new_admins;
                config.total_admins -= 1;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                AdminRemoved {
                    admin: admin_to_remove,
                }
                .publish(env);
            }
            ActionType::UpdateRequiredSignatures => {
                let required = EscrowContract::read_u64_from_bytes(&proposal.data, 0) as u32;
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if required == 0 || required > config.total_admins {
                    return Err(Error::Escrow(EscrowError::InvalidThreshold));
                }
                config.required_signatures = required;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                Self::bump_threshold_version(env);
            }
            ActionType::UpdateThreshold(new_threshold) => {
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if new_threshold == 0 {
                    return Err(Error::Escrow(EscrowError::InvalidThreshold));
                }
                if new_threshold > config.total_admins {
                    return Err(Error::Basic(BasicError::InsufficientAdmins));
                }
                config.required_signatures = new_threshold;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                Self::bump_threshold_version(env);
            }
            _ => {}
        }
        Ok(())
    }

    /// Queues an administrative action for later execution.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `action_type` - Type of administrative action being proposed.
    /// * `data` - Encoded action data.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn queue_action(
        env: Env,
        admin: Address,
        escrow_id: u64,
        action_type: EscrowActionType,
        data: Bytes,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "queue_action")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let timelock_config = Self::get_timelock_config(env.clone());
        let current_time = env.ledger().timestamp();

        let action_id = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Counter))
            .unwrap_or(0u64)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Counter), &action_id);

        let action = TimeLockAction {
            action_id,
            action_type,
            escrow_id,
            proposed_by: admin,
            queued_at: current_time,
            executable_after: current_time + timelock_config.delay,
            expires_at: current_time + timelock_config.delay + timelock_config.grace_period,
            executed: false,
            cancelled: false,
            data,
        };

        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        TimeLockActionQueued {
            action_id,
            escrow_id,
            executable_after: action.executable_after,
        }
        .publish(&env);

        Ok(action_id)
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_queued_action(env: Env, action_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "execute_queued_action")?;
        let mut action: TimeLockAction = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if action.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if action.cancelled {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let current_time = env.ledger().timestamp();
        if current_time < action.executable_after {
            return Err(Error::Escrow(EscrowError::TimelockNotElapsed));
        }
        if current_time > action.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        action.executed = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        match action.action_type {
            EscrowActionType::ResolveDispute(release_to_merchant) => {
                Self::internal_resolve_dispute(
                    env.clone(),
                    action.proposed_by,
                    action.escrow_id,
                    release_to_merchant,
                )?;
            }
            EscrowActionType::ForceRelease => {
                Self::internal_release_escrow(
                    env.clone(),
                    action.proposed_by,
                    action.escrow_id,
                    true,
                    None,
                )?;
            }
            _ => {}
        }

        TimeLockActionExecuted {
            action_id,
            escrow_id: action.escrow_id,
            executed_at: current_time,
        }
        .publish(&env);

        Ok(())
    }

    /// Cancels a pending request or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn cancel_queued_action(env: Env, admin: Address, action_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "cancel_queued_action")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut action: TimeLockAction = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if action.executed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if action.cancelled {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        // Only the proposing admin or any other admin can cancel
        if action.proposed_by != admin && !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        action.cancelled = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        TimeLockActionCancelled {
            action_id,
            cancelled_by: admin,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns queued action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(TimeLockAction)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_queued_action(env: Env, action_id: u64) -> Result<TimeLockAction, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))
    }

    /// Sets timelock config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_timelock_config(
        env: Env,
        admin: Address,
        config: TimeLockConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_timelock_config")?;

        let multisig_config = Self::get_multisig_config(env.clone());
        if !multisig_config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if config.delay < 3600 || config.delay > 604800 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TimeLockConfig), &config);

        TimeLockConfigUpdated {
            delay: config.delay,
            grace_period: config.grace_period,
        }
        .publish(&env);

        Ok(())
    }

    // ── ANALYTICS FUNCTIONS ────────────────────────────────────────────────

    /// Returns escrow analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_analytics(env: Env) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Returns merchant analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_merchant_analytics(env: Env, merchant: Address) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::MerchantAnalytics(
                merchant,
            )))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Returns customer analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_customer_analytics(env: Env, customer: Address) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::CustomerAnalytics(
                customer,
            )))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Executes reset analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn reset_analytics(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "reset_analytics")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowAnalytics),
            &EscrowAnalytics::default_value(),
        );
        let now = env.ledger().timestamp();
        AnalyticsReset {
            reset_by: admin,
            reset_at: now,
        }
        .publish(&env);
        Ok(())
    }

    // ── PAUSE FUNCTIONS ────────────────────────────────────────────────────

    /// Executes pause contract.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `reason` - Reason description.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// Alias for pause_contract.
    pub fn pause(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        Self::pause_contract(env, admin, reason)
    }

    pub fn pause_contract(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let global_key = String::from_str(&env, "global");
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::ActivePauseIndex(
                global_key.clone(),
            )))
        {
            return Ok(());
        }
        let now = env.ledger().timestamp();
        let pause_state = if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state.globally_paused = true;
            state.paused_at = now;
            state.paused_by = admin.clone();
            state.pause_reason = reason.clone();
            state
        } else {
            PauseState {
                globally_paused: true,
                paused_functions: Vec::new(&env),
                paused_at: now,
                paused_by: admin.clone(),
                pause_reason: reason.clone(),
            }
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::PauseStateKey), &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            function_name: global_key.clone(),
            paused_by: admin.clone(),
            paused_at: now,
            unpaused_by: None,
            unpaused_at: None,
            reason: reason.clone(),
        };
        // Circular buffer: reuse the slot of the oldest entry once the
        // retention limit is reached, so history storage stays bounded.
        let slot = Self::pause_history_slot(history_count);
        Self::store_pause_history(&env, slot, &entry);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::PauseHistoryCount),
            &(history_count + 1),
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ActivePauseIndex(global_key)),
            &history_count,
        );
        (ContractPausedEvent {
            paused_by: admin,
            reason,
            paused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes unpause contract.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn unpause_contract(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state.globally_paused = false;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::PauseStateKey), &state);
        }
        let now = env.ledger().timestamp();
        let global_key = String::from_str(&env, "global");
        if let Some(active_idx) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::ActivePauseIndex(
                global_key.clone(),
            )))
        {
            let active_slot = Self::pause_history_slot(active_idx);
            if let Some(mut entry) = Self::load_pause_history(&env, active_slot) {
                // The slot is recycled once the entry falls out of the
                // rolling window; never mutate a different function's entry.
                if entry.function_name == global_key {
                    entry.unpaused_by = Some(admin.clone());
                    entry.unpaused_at = Some(now);
                    Self::store_pause_history(&env, active_slot, &entry);
                }
            }
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::ActivePauseIndex(global_key)));
        }
        (ContractUnpausedEvent {
            unpaused_by: admin,
            unpaused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes pause function.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `function_name` - Name of the function to pause or unpause.
    /// * `reason` - Reason description.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn pause_function(
        env: Env,
        admin: Address,
        function_name: String,
        reason: String,
    ) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if reason.len() == 0 {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::ActivePauseIndex(
                function_name.clone(),
            )))
        {
            return Ok(());
        }
        let now = env.ledger().timestamp();
        let mut pause_state = if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state
        } else {
            PauseState {
                globally_paused: false,
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: admin.clone(),
                pause_reason: String::from_str(&env, ""),
            }
        };
        if !pause_state.paused_functions.contains(&function_name) {
            pause_state
                .paused_functions
                .push_back(function_name.clone());
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::PauseStateKey), &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            function_name: function_name.clone(),
            paused_by: admin.clone(),
            paused_at: now,
            unpaused_by: None,
            unpaused_at: None,
            reason: reason.clone(),
        };
        // Circular buffer: reuse the slot of the oldest entry once the
        // retention limit is reached, so history storage stays bounded.
        let slot = Self::pause_history_slot(history_count);
        Self::store_pause_history(&env, slot, &entry);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::PauseHistoryCount),
            &(history_count + 1),
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ActivePauseIndex(function_name.clone())),
            &history_count,
        );
        (FunctionPausedEvent {
            function_name,
            paused_by: admin,
            reason,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes unpause function.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn unpause_function(env: Env, admin: Address, function_name: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            let mut new_paused = Vec::new(&env);
            for fn_name in state.paused_functions.iter() {
                if fn_name != function_name {
                    new_paused.push_back(fn_name);
                }
            }
            state.paused_functions = new_paused;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::PauseStateKey), &state);
        }
        let now = env.ledger().timestamp();
        if let Some(active_idx) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::ActivePauseIndex(
                function_name.clone(),
            )))
        {
            let active_slot = Self::pause_history_slot(active_idx);
            if let Some(mut entry) = Self::load_pause_history(&env, active_slot) {
                // The slot is recycled once the entry falls out of the
                // rolling window; never mutate a different function's entry.
                if entry.function_name == function_name {
                    entry.unpaused_by = Some(admin.clone());
                    entry.unpaused_at = Some(now);
                    Self::store_pause_history(&env, active_slot, &entry);
                }
            }
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::ActivePauseIndex(
                    function_name.clone(),
                )));
        }
        (FunctionUnpausedEvent {
            function_name,
            unpaused_by: admin,
        })
        .publish(&env);
        Ok(())
    }

    /// Returns pause history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<PauseHistory> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_pause_history(env: Env, limit: u32, offset: u32) -> Vec<PauseHistory> {
        let mut result = Vec::new(&env);
        let (window_start, window_end) = Self::pause_history_window(&env);
        let retained = window_end - window_start;
        if limit == 0 || (offset as u64) >= retained {
            return result;
        }
        let start = window_start + offset as u64;
        let end = core::cmp::min(start.saturating_add(limit as u64), window_end);
        let mut i = start;
        while i < end {
            if let Some(entry) = Self::load_pause_history(&env, Self::pause_history_slot(i)) {
                result.push_back(entry);
            }
            i += 1;
        }
        result
    }

    /// Returns function pause history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// The requested Vec<PauseHistory> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_function_pause_history(env: Env, function_name: String) -> Vec<PauseHistory> {
        let mut result = Vec::new(&env);
        let (window_start, window_end) = Self::pause_history_window(&env);
        let mut i = window_start;
        while i < window_end {
            if let Some(entry) = Self::load_pause_history(&env, Self::pause_history_slot(i)) {
                if entry.function_name == function_name {
                    result.push_back(entry);
                }
            }
            i += 1;
        }
        result
    }

    /// Reads one pause-history slot. Entries carry free-text reasons, so the
    /// ring buffer lives in persistent storage rather than the instance entry
    /// loaded on every call; slots written before that are still read from
    /// instance storage until they are overwritten.
    pub(crate) fn load_pause_history(env: &Env, slot: u64) -> Option<PauseHistory> {
        let key = DataKey::Config(ConfigKey::PauseHistoryEntry(slot));
        storage::get_persistent(env, &key).or_else(|| env.storage().instance().get(&key))
    }

    /// Writes one pause-history slot to persistent storage and drops any
    /// legacy instance copy of it.
    pub(crate) fn store_pause_history(env: &Env, slot: u64, entry: &PauseHistory) {
        let key = DataKey::Config(ConfigKey::PauseHistoryEntry(slot));
        storage::set_persistent(env, &key, entry);
        env.storage().instance().remove(&key);
    }

    /// Returns the storage slot used for an absolute pause-history index.
    ///
    /// Pause history is kept in a fixed-size circular buffer: entry `n` is
    /// stored under `PauseHistoryEntry(n % PAUSE_HISTORY_LIMIT)`, so recording
    /// entry `n + PAUSE_HISTORY_LIMIT` overwrites the oldest retained entry.
    pub(crate) fn pause_history_slot(index: u64) -> u64 {
        index % PAUSE_HISTORY_LIMIT
    }

    /// Returns the half-open range `[start, end)` of absolute pause-history
    /// indices currently retained in storage. `end` is the total number of
    /// pause events ever recorded and `start` is clamped so that at most
    /// `PAUSE_HISTORY_LIMIT` entries are exposed.
    pub(crate) fn pause_history_window(env: &Env) -> (u64, u64) {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        (total.saturating_sub(PAUSE_HISTORY_LIMIT), total)
    }

    /// Returns pause state.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested PauseState value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_pause_state(env: Env) -> PauseState {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseStateKey))
            .unwrap_or(PauseState {
                globally_paused: false,
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: env.current_contract_address(),
                pause_reason: String::from_str(&env, ""),
            })
    }

    /// Returns true if function paused.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn is_function_paused(env: Env, function_name: String) -> bool {
        if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            if state.globally_paused {
                return true;
            }
            for fn_name in state.paused_functions.iter() {
                if fn_name == function_name {
                    return true;
                }
            }
        }
        false
    }

    // ── MIGRATION ─────────────────────────────────────────────────────────────

    /// Executes begin migration.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn begin_migration(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "begin_migration")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if Self::get_schema_version(env.clone()) >= MIGRATION_TARGET_SCHEMA_VERSION {
            return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
        }

        if let Some(status) = env
            .storage()
            .instance()
            .get::<DataKey, MigrationStatus>(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
        {
            if !status.in_progress && status.completed_at.is_some() {
                return Err(Error::Basic(BasicError::MigrationNotStarted));
            }
        }

        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);

        let status = MigrationStatus {
            in_progress: true,
            migrated_count: 0,
            total_count,
            started_at: env.ledger().timestamp(),
            completed_at: None,
        };
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );
        Ok(())
    }

    /// Executes migrate escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn migrate_escrow(env: Env, admin: Address, escrow_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "migrate_escrow")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        if env
            .storage()
            .instance()
            .get::<DataKey, bool>(&DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)))
            .unwrap_or(false)
        {
            return Err(Error::Basic(BasicError::AlreadyMigrated));
        }

        // Read and re-write the escrow record (applies any new-format defaults)
        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)),
            &true,
        );

        status.migrated_count += 1;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );

        Ok(())
    }

    /// Executes migrate escrow batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_ids` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u32)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn migrate_escrow_batch(
        env: Env,
        admin: Address,
        escrow_ids: Vec<u64>,
    ) -> Result<u32, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "migrate_escrow_batch")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        let mut migrated: u32 = 0;
        for escrow_id in escrow_ids.iter() {
            // Skip already-migrated entries silently in batch mode
            if env
                .storage()
                .instance()
                .get::<DataKey, bool>(&DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)))
                .unwrap_or(false)
            {
                continue;
            }

            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            {
                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)),
                    &true,
                );
                migrated += 1;
            }
        }

        // Update migrated_count
        let mut updated_status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;
        updated_status.migrated_count += migrated as u64;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &updated_status,
        );

        Ok(migrated)
    }

    /// Executes complete migration.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn complete_migration(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "complete_migration")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        if status.migrated_count < status.total_count {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        status.in_progress = false;
        status.completed_at = Some(env.ledger().timestamp());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::SchemaVersion),
            &MIGRATION_TARGET_SCHEMA_VERSION,
        );

        Ok(())
    }

    /// Returns migration status.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested MigrationStatus value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    /// Migrates the schema to [`MIGRATION_TARGET_SCHEMA_VERSION`] a batch of
    /// escrows at a time, so contracts with many escrows stay within Soroban's
    /// per-transaction CPU and write-entry limits.
    ///
    /// The first call creates a persistent [`MigrationCursor`] over escrow ids
    /// `1..=escrow counter` and blocks state-changing entry points with
    /// `MigrationInProgress`. Each call migrates at most `batch_size` escrows
    /// (capped at [`MAX_MIGRATION_BATCH`]), using the same per-escrow rewrite
    /// as `migrate_escrow_batch`. After the last one the schema version is
    /// written and the guard is lifted. Escrows already marked migrated are
    /// skipped, so retrying a batch is safe; read-only queries keep working.
    ///
    /// # Errors
    /// `NotAnAdmin`, `SchemaAlreadyAtTarget`, `InvalidMigrationBatch` for a
    /// batch size of 0.
    pub fn migrate_schema_step(
        env: Env,
        admin: Address,
        batch_size: u32,
    ) -> Result<MigrationCursor, Error> {
        admin.require_auth();
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if batch_size == 0 {
            return Err(Error::Basic(BasicError::InvalidMigrationBatch));
        }

        let mut cursor = match Self::get_migration_cursor(env.clone()).filter(|c| !c.completed) {
            Some(cursor) => cursor,
            None => {
                let from_version = Self::get_schema_version(env.clone());
                if from_version >= MIGRATION_TARGET_SCHEMA_VERSION {
                    return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
                }
                let target_max_id: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Escrow(EscrowKey::Counter))
                    .unwrap_or(0);
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::MigrationInProgress), &true);
                MigrationCursor {
                    from_version,
                    to_version: MIGRATION_TARGET_SCHEMA_VERSION,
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
        for escrow_id in cursor.next_record_id..end {
            Self::migrate_escrow_record(&env, escrow_id);
            cursor.records_migrated += 1;
        }
        cursor.next_record_id = end;

        if cursor.next_record_id > cursor.target_max_id {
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

    /// Rewrites one escrow in the current format and marks it migrated.
    /// Skips escrows already marked or missing; idempotent.
    pub(crate) fn migrate_escrow_record(env: &Env, escrow_id: u64) {
        let marker = DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id));
        if env
            .storage()
            .instance()
            .get::<DataKey, bool>(&marker)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            env.storage()
                .instance()
                .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
            env.storage().instance().set(&marker, &true);
        }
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

    pub fn get_migration_status(env: Env) -> MigrationStatus {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .unwrap_or(MigrationStatus {
                in_progress: false,
                migrated_count: 0,
                total_count: 0,
                started_at: 0,
                completed_at: None,
            })
    }

    pub(crate) fn require_not_paused(env: &Env, function_name: &str) -> Result<(), Error> {
        Self::require_no_migration_in_progress(env)?;
        if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            if state.globally_paused {
                return Err(Error::Basic(BasicError::ContractPaused));
            }
            let fn_str = String::from_str(env, function_name);
            for fn_name in state.paused_functions.iter() {
                if fn_name == fn_str {
                    return Err(Error::Basic(BasicError::ContractPaused));
                }
            }
        }
        Ok(())
    }

    /// Returns timelock config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested TimeLockConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_timelock_config(env: Env) -> TimeLockConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::TimeLockConfig))
            .unwrap_or(TimeLockConfig {
                delay: 86400,
                grace_period: 86400,
            })
    }

    /// Sets insurance config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_insurance_config(
        env: Env,
        admin: Address,
        config: InsuranceConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_insurance_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::InsuranceConfig), &config);
        Ok(())
    }

    /// Sets watchdog config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_watchdog_config(
        env: Env,
        admin: Address,
        config: WatchdogConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_watchdog_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::WatchdogConfig), &config);
        Ok(())
    }

    /// Returns insurance pool for a given token.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `token` - Token address of the pool bucket to fetch.
    ///
    /// # Returns
    /// The requested InsurancePool value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_insurance_pool(env: Env, token: Address) -> InsurancePool {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsurancePool(token.clone())))
            .unwrap_or(InsurancePool {
                token,
                balance: 0,
                total_premiums_collected: 0,
                total_claims_paid: 0,
            })
    }

    /// Executes opt into insurance.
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
    pub fn opt_into_insurance(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "opt_into_insurance")?;
        let config: InsuranceConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsuranceConfig))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;
        if !config.enabled {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let premium =
            fixed_math::mul_div_ceil_or_panic(&env, escrow.amount, config.premium_bps, 10000);
        if premium == 0 {
            return Ok(());
        }

        escrow.amount -= premium;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let mut pool = Self::get_insurance_pool(env.clone(), escrow.token.clone());
        pool.balance += premium;
        pool.total_premiums_collected += premium;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::InsurancePool(escrow.token.clone())),
            &pool,
        );

        Ok(())
    }

    /// Files a record or claim for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn file_insurance_claim(
        env: Env,
        admin: Address,
        escrow_id: u64,
        amount: i128,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "file_insurance_claim")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Resolved && escrow.status != EscrowStatus::Cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config: InsuranceConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsuranceConfig))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;
        let max_coverage =
            fixed_math::mul_div_floor_or_panic(&env, escrow.amount, config.max_coverage_bps, 10000);
        if amount > max_coverage {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InsuranceClaimCounter))
            .unwrap_or(0)
            + 1;
        let claim = InsuranceClaim {
            claim_id: counter,
            escrow_id,
            claimant: escrow.customer.clone(), // default to customer
            amount,
            token: escrow.token.clone(),
            approved: false,
            paid_at: None,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaim(counter)),
            &claim,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaimCounter),
            &counter,
        );

        Ok(counter)
    }

    /// Approves claim.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `claim_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_claim(env: Env, admin: Address, claim_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "approve_claim")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut claim: InsuranceClaim = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InsuranceClaim(claim_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if claim.approved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut pool = Self::get_insurance_pool(env.clone(), claim.token.clone());
        if pool.balance < claim.amount {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // CEI: debit the pool and mark the claim paid before transferring.
        pool.balance -= claim.amount;
        pool.total_claims_paid += claim.amount;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::InsurancePool(claim.token.clone())),
            &pool,
        );

        claim.approved = true;
        claim.paid_at = Some(env.ledger().timestamp());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaim(claim_id)),
            &claim,
        );

        Self::transfer_if_token_contract(&env, &pool.token, &claim.claimant, claim.amount)?;

        Ok(())
    }

    /// Returns watchdog config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested WatchdogConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_watchdog_config(env: Env) -> WatchdogConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::WatchdogConfig))
            .unwrap_or(WatchdogConfig {
                inactivity_release_seconds: 604800, // 7 days
                enabled: false,
                favor_customer_on_release: false,
            })
    }

    /// Returns true if watchdog eligible.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn is_watchdog_eligible(env: Env, escrow_id: u64) -> bool {
        let config = Self::get_watchdog_config(env.clone());
        if !config.enabled {
            return false;
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return false;
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return false;
        }

        let now = env.ledger().timestamp();
        if now < escrow.release_timestamp + config.inactivity_release_seconds {
            return false;
        }

        true
    }

    /// Triggers the specified timeout or action.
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
    pub fn trigger_watchdog_release(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "trigger_watchdog_release")?;
        if !Self::is_watchdog_eligible(env.clone(), escrow_id) {
            return Err(Error::Action(ActionError::NotReady));
        }

        let config = Self::get_watchdog_config(env.clone());
        let mut escrow = Self::get_escrow(&env, escrow_id);

        let released_to = if config.favor_customer_on_release {
            escrow.customer.clone()
        } else {
            escrow.merchant.clone()
        };

        escrow.status = if config.favor_customer_on_release {
            EscrowStatus::Resolved
        } else {
            EscrowStatus::Released
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // CEI: final status is persisted above before the transfer.
        Self::transfer_if_token_contract(&env, &escrow.token, &released_to, escrow.amount)?;

        WatchdogReleaseTriggered {
            escrow_id,
            released_to: released_to.clone(),
            triggered_by: env.current_contract_address(),
        }
        .publish(&env);

        Ok(())
    }
    // ── REPUTATION DECAY FUNCTIONS (#75) ───────────────────────────────────
}
