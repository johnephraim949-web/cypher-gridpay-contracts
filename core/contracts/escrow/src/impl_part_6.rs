//! EscrowContract entry points and helpers, part 6 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Executes update decay config.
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
    pub fn update_decay_config(
        env: Env,
        admin: Address,
        config: ReputationDecayConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "update_decay_config")?;
        let ms = Self::get_multisig_config(env.clone());
        if !ms.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ReputationDecayConfig), &config);
        Ok(())
    }

    /// Sets dispute config.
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
    pub fn set_dispute_config(
        env: Env,
        admin: Address,
        config: DisputeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_dispute_config")?;
        if let Some(ms) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !ms.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::DisputeConfig), &config);
        Ok(())
    }

    /// Returns dispute config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested DisputeConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_dispute_config(env: Env) -> DisputeConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DisputeConfig))
            .unwrap_or(DisputeConfig {
                collateral_token: env.current_contract_address(),
                collateral_amount: 0,
                collateral_enabled: false,
                min_collateral_ratio_bps: 15000, // Default 150%
            })
    }

    /// Sets liquidation config for collateral valuation and automated liquidation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Liquidation configuration with oracle and LTV threshold.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_liquidation_config(
        env: Env,
        admin: Address,
        config: LiquidationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_liquidation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        // Validate LTV threshold is reasonable (e.g., between 100% and 200%)
        if config.ltv_threshold_bps < 10000 || config.ltv_threshold_bps > 20000
            || config.margin_call_bps <= config.ltv_threshold_bps
        {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::LiquidationConfigV2), &config);
        Ok(())
    }

    /// Returns liquidation config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// Some(LiquidationConfig) if configured, None otherwise.
    pub fn get_liquidation_config(env: Env) -> Option<LiquidationConfig> {
        env.storage().instance().get(&DataKey::Dispute(DisputeKey::LiquidationConfigV2))
            .or_else(|| {
                let legacy: LegacyLiquidationConfig = env.storage().instance()
                    .get(&DataKey::Dispute(DisputeKey::LiquidationConfig))?;
                Some(LiquidationConfig {
                    enabled: legacy.enabled,
                    oracle: legacy.oracle,
                    ltv_threshold_bps: legacy.ltv_threshold_bps,
                    margin_call_bps: legacy.ltv_threshold_bps.saturating_add(1),
                })
            })
    }

    /// Sets the evidence submission deadline config.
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
    pub fn set_evidence_deadline_config(
        env: Env,
        admin: Address,
        config: EvidenceDeadlineConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_evidence_deadline_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EvidenceDeadlineConfig), &config);
        Ok(())
    }

    /// Returns the evidence submission deadline config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EvidenceDeadlineConfig value.
    pub fn get_evidence_deadline_config(env: Env) -> EvidenceDeadlineConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EvidenceDeadlineConfig))
            .unwrap_or(EvidenceDeadlineConfig {
                evidence_deadline_seconds: 7 * 24 * 60 * 60, // Default 7 days
            })
    }

    /// Returns dispute collateral.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(DisputeCollateral)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_dispute_collateral(env: Env, escrow_id: u64) -> Result<DisputeCollateral, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))
    }

    /// Returns effective reputation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `address` - Parameter value.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_effective_reputation(env: Env, address: Address) -> i128 {
        let rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        EscrowContract::compute_decayed_score(&rep, &config, now)
    }

    /// Executes apply reputation decay.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `address` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn apply_reputation_decay(env: Env, address: Address) -> Result<i128, Error> {
        Self::require_not_paused(&env, "apply_reputation_decay")?;
        let mut rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        let old_score = rep.score as i128;
        let new_score = EscrowContract::compute_decayed_score(&rep, &config, now);
        if new_score == old_score {
            return Ok(old_score);
        }
        let threshold_secs = config.decay_threshold_days * 86400;
        let days_inactive = (now.saturating_sub(rep.last_updated + threshold_secs)) / 86400;
        rep.score = new_score as i64;
        rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(address.clone())),
            &rep,
        );
        ReputationDecayed {
            address,
            old_score,
            new_score,
            days_inactive,
        }
        .publish(&env);
        Ok(new_score)
    }

    pub(crate) fn get_or_default_decay_config(env: &Env) -> ReputationDecayConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ReputationDecayConfig))
            .unwrap_or(ReputationDecayConfig {
                decay_rate_bps: 100,
                decay_threshold_days: 30,
                min_score: 0,
                max_score: 10000,
            })
    }

    pub(crate) fn compute_decayed_score(
        rep: &ReputationScore,
        config: &ReputationDecayConfig,
        now: u64,
    ) -> i128 {
        let threshold_secs = config.decay_threshold_days * 86400;
        let last = rep.last_updated;
        if now <= last + threshold_secs {
            return rep.score as i128;
        }
        let inactive_secs = now - (last + threshold_secs);
        let days_inactive = inactive_secs / 86400;
        if days_inactive == 0 {
            return rep.score as i128;
        }
        let decay = (rep.score as i128)
            .saturating_mul(config.decay_rate_bps)
            .saturating_mul(days_inactive as i128)
            / 10000;
        let new_score = (rep.score as i128).saturating_sub(decay);
        new_score.max(config.min_score)
    }

    // ── ORACLE AUTO-RESOLUTION (#85) ───────────────────────────────────────

    /// Executes attach oracle condition.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `condition` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn attach_oracle_condition(
        env: Env,
        admin: Address,
        escrow_id: u64,
        condition: OracleCondition,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "attach_oracle_condition")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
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
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)),
            &condition,
        );
        Ok(())
    }

    /// Returns oracle condition.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(OracleCondition)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_oracle_condition(env: Env, escrow_id: u64) -> Result<OracleCondition, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))
    }

    /// Automatically resolves a dispute or action when conditions are met.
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
    pub fn auto_resolve_with_oracle(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "auto_resolve_with_oracle")?;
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
        let condition: OracleCondition = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))?;

        let mut args: Vec<soroban_sdk::Val> = Vec::new(&env);
        args.push_back(condition.oracle.price_feed_id.clone().into());
        let price_data: OraclePriceData = env.invoke_contract(
            &condition.oracle.oracle_address,
            &Symbol::new(&env, "get_price"),
            args,
        );

        let now = env.ledger().timestamp();
        if now.saturating_sub(price_data.timestamp) > condition.oracle.staleness_threshold {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let condition_met = match condition.comparison {
            PriceComparison::GreaterThan => price_data.price > condition.target_price,
            PriceComparison::LessThan => price_data.price < condition.target_price,
            PriceComparison::GreaterThanOrEqual => price_data.price >= condition.target_price,
            PriceComparison::LessThanOrEqual => price_data.price <= condition.target_price,
        };

        let release_to_merchant = if condition_met {
            condition.release_to_merchant_if_met
        } else {
            !condition.release_to_merchant_if_met
        };

        Self::internal_resolve_dispute(env, escrow.customer.clone(), escrow_id, release_to_merchant)
    }

    // ── CONDITIONAL ESCROW (ON-CHAIN STATE) ───────────────────────────────

    /// Creates conditional escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `token` - Address of the token contract.
    /// * `amount` - Amount of tokens or funds.
    /// * `condition` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_conditional_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        amount: i128,
        condition: OnChainCondition,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_conditional_escrow")?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escrow = Escrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: u64::MAX,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until: current_timestamp,
            fee_bps,
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        let conditional = ConditionalEscrow {
            escrow_id,
            condition,
            evaluated: false,
            result: false,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Conditional(escrow_id)),
            &conditional,
        );

        EscrowCreated {
            escrow_id,
            customer,
            merchant,
            amount,
            token,
            release_timestamp: u64::MAX,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Executes evaluate and release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(bool)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn evaluate_and_release(env: Env, escrow_id: u64) -> Result<bool, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "evaluate_and_release")?;
        let mut conditional: ConditionalEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Conditional(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::ConditionalEscrowNotFound))?;

        if conditional.evaluated {
            return Err(Error::Action(ActionError::ConditionAlreadyEvaluated));
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut args: Vec<soroban_sdk::Val> = Vec::new(&env);
        args.push_back(conditional.condition.state_key.clone().into());
        let actual_value: Bytes = env.invoke_contract(
            &conditional.condition.contract_address,
            &Symbol::new(&env, "get_state"),
            args,
        );

        let met = actual_value == conditional.condition.expected_value;

        conditional.evaluated = true;
        conditional.result = met;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Conditional(escrow_id)),
            &conditional,
        );

        ConditionEvaluated { escrow_id, met }.publish(&env);

        if met {
            escrow.status = EscrowStatus::Released;
            env.storage()
                .instance()
                .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
            // Issue #243: commit the finalized escrow to the Merkle accumulator.
            storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

            let fee_amount =
                fixed_math::mul_div_ceil_or_panic(&env, escrow.amount, escrow.fee_bps, 10000);
            let merchant_amount = escrow.amount - fee_amount;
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

            // CEI: Released status and fee accumulator are persisted above.
            // External token transfers happen last.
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

            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                merchant_amount,
            )?;

            ConditionalReleaseExecuted {
                escrow_id,
                released_to: escrow.merchant.clone(),
            }
            .publish(&env);
        }

        Ok(met)
    }

    /// Returns conditional escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(ConditionalEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_conditional_escrow(env: Env, escrow_id: u64) -> Result<ConditionalEscrow, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Conditional(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::ConditionalEscrowNotFound))
    }

    // ── BENEFICIARY TRANSFER ──────────────────────────────────────────────

    /// Executes transfer escrow beneficiary.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `new_merchant` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn transfer_escrow_beneficiary(
        env: Env,
        caller: Address,
        escrow_id: u64,
        new_merchant: Address,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "transfer_escrow_beneficiary")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        let multisig = Self::get_multisig_config(env.clone());
        if caller != escrow.merchant && !multisig.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        // Defense in depth: a beneficiary transfer must not bypass a dispute
        // that was ever opened on this escrow without the buyer's explicit
        // co-signature, even if the escrow status has since moved away from
        // Disputed/Resolved via some other code path.
        if escrow.dispute_started_at != 0 && caller != escrow.customer {
            escrow.customer.require_auth();
        }

        if new_merchant == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        let old_merchant = escrow.merchant.clone();
        let now = env.ledger().timestamp();

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_merchant.clone(),
            to: new_merchant.clone(),
            transferred_at: now,
            authorised_by: caller,
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = new_merchant.clone();
        // Record the transfer timestamp for the beneficiary seasoning window.
        // While now < beneficiary_transferred_at + effective_seasoning_secs, the
        // escrow remains subject to ClawbackCode::FraudulentOrigin clawback.
        escrow.beneficiary_transferred_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferred {
            escrow_id,
            old_merchant,
            new_merchant,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns transfer history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Vec<BeneficiaryTransfer> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_transfer_history(env: Env, escrow_id: u64) -> Vec<BeneficiaryTransfer> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let mut history = Vec::new(&env);
        for i in 0..count {
            if let Some(transfer) = env
                .storage()
                .instance()
                .get::<DataKey, BeneficiaryTransfer>(&DataKey::Participant(
                    ParticipantKey::BeneficiaryTransferHistory(escrow_id, i),
                ))
            {
                history.push_back(transfer);
            }
        }
        history
    }

    /// Transfer escrow beneficiary to a new address. Callable only by the current beneficiary.
    /// Records the transfer in BeneficiaryTransferHistory with timestamp.
    pub fn transfer_beneficiary(
        env: Env,
        escrow_id: u64,
        new_beneficiary: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "transfer_beneficiary")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only the current beneficiary (merchant) may call this
        escrow.merchant.require_auth();

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        // Defense in depth: even if the escrow status is no longer Disputed,
        // a beneficiary transfer must not bypass a dispute that was ever
        // opened on this escrow without the buyer's explicit co-signature.
        // This guards against future status-transition changes that might
        // otherwise allow a merchant to quietly slip out of a filed dispute.
        if escrow.dispute_started_at != 0 {
            escrow.customer.require_auth();
        }

        if new_beneficiary == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        let old_beneficiary = escrow.merchant.clone();
        let now = env.ledger().timestamp();

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_beneficiary.clone(),
            to: new_beneficiary.clone(),
            transferred_at: now,
            authorised_by: old_beneficiary.clone(),
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = new_beneficiary.clone();
        // Record transfer timestamp for the beneficiary seasoning window.
        escrow.beneficiary_transferred_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferred {
            escrow_id,
            old_merchant: old_beneficiary,
            new_merchant: new_beneficiary,
        }
        .publish(&env);

        Ok(())
    }

    // ── TWO-STEP BENEFICIARY TRANSFER ─────────────────────────────────────
    // Fixes the single-step transfer vulnerability: previously, calling
    // transfer_beneficiary(escrow_id, new_beneficiary) with a typo address,
    // a contract without SEP-41 trustlines, or an unconsenting address would
    // permanently strand the escrow payout with no recovery path.
    //
    // The two-step flow:
    //   1. Current beneficiary calls initiate_beneficiary_transfer, which
    //      stores a PendingBeneficiaryTransfer with a 7-day expiry.
    //   2. The nominee calls confirm_beneficiary_transfer to finalise.
    //   3. Either party may call cancel_beneficiary_transfer to abort.
    //
    // The existing transfer_escrow_beneficiary and transfer_beneficiary
    // single-step functions are preserved for backward compatibility.

    /// Step 1 of 2: the current beneficiary nominates a new address.
    /// The change is NOT applied yet.  The nominee must confirm within the
    /// expiry window (default 7 days) by calling `confirm_beneficiary_transfer`.
    ///
    /// Fails with `TransferAlreadyPending` if an unconfirmed nomination already
    /// exists.  Cancel the existing one first.
    pub fn initiate_beneficiary_transfer(
        env: Env,
        escrow_id: u64,
        nominee: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "initiate_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        escrow.merchant.require_auth();

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        if escrow.dispute_started_at != 0 {
            escrow.customer.require_auth();
        }

        if nominee == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        // Block if a pending transfer is already waiting.
        if env.storage().instance().has(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        )) {
            return Err(Error::Action(ActionError::TransferAlreadyPending));
        }

        let now = env.ledger().timestamp();
        const EXPIRY_WINDOW: u64 = 7 * 24 * 3600;
        let pending = PendingBeneficiaryTransfer {
            escrow_id,
            from: escrow.merchant.clone(),
            nominee: nominee.clone(),
            initiated_at: now,
            expires_at: now + EXPIRY_WINDOW,
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::PendingBeneficiaryTransfer(escrow_id)),
            &pending,
        );

        BeneficiaryTransferInitiated {
            escrow_id,
            from: escrow.merchant,
            nominee,
            expires_at: now + EXPIRY_WINDOW,
        }
        .publish(&env);

        Ok(())
    }

    /// Step 2 of 2: the nominated address confirms the pending transfer.
    /// Only the exact nominee stored in the pending record may call this.
    /// The confirmation finalises the beneficiary change and clears the pending entry.
    ///
    /// Fails with:
    /// * `NoPendingTransfer` — no initiation exists.
    /// * `TransferExpired`   — the 7-day confirmation window has elapsed.
    /// * `BasicError::Unauthorized` — caller is not the nominee.
    pub fn confirm_beneficiary_transfer(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "confirm_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let pending: PendingBeneficiaryTransfer = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
            ))
            .ok_or(Error::Action(ActionError::NoPendingTransfer))?;

        // The nominee must authorise this step to prove they consent and
        // control the address — preventing typos from stranding payouts.
        pending.nominee.require_auth();

        let now = env.ledger().timestamp();
        if now > pending.expires_at {
            return Err(Error::Action(ActionError::TransferExpired));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        let old_merchant = escrow.merchant.clone();

        // Remove pending entry first (CEI pattern).
        env.storage().instance().remove(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ));

        // Append history record.
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_merchant.clone(),
            to: pending.nominee.clone(),
            transferred_at: now,
            authorised_by: pending.nominee.clone(),
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = pending.nominee.clone();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferConfirmed {
            escrow_id,
            old_merchant,
            new_merchant: pending.nominee,
            confirmed_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Either the current beneficiary or the nominee may cancel a pending transfer.
    pub fn cancel_beneficiary_transfer(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "cancel_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let pending: PendingBeneficiaryTransfer = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
            ))
            .ok_or(Error::Action(ActionError::NoPendingTransfer))?;

        // Allow either the current beneficiary (from) or the nominee to cancel.
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.merchant != pending.from {
            // A previous step already changed the merchant; only nominee can cancel.
            pending.nominee.require_auth();
        } else {
            // Either the current beneficiary or the nominee may cancel.
            // We check auth for whichever matches the caller without
            // a separate `caller` parameter to stay API-compatible.
            pending.from.require_auth();
        }

        env.storage().instance().remove(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ));

        BeneficiaryTransferCancelled {
            escrow_id,
            nominee: pending.nominee,
            cancelled_at: env.ledger().timestamp(),
        }
        .publish(&env);

        Ok(())
    }

    /// Returns the pending beneficiary transfer for `escrow_id`, if any.
    pub fn get_pending_beneficiary_transfer(
        env: Env,
        escrow_id: u64,
    ) -> Option<PendingBeneficiaryTransfer> {
        env.storage().instance().get(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ))
    }

    // ── MULTI-PARTY DISPUTE ────────────────────────────────────────────────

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
    pub fn dispute_multi_party_escrow(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "dispute_multi_party_escrow")?;

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut is_participant = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                is_participant = true;
                break;
            }
        }
        if !is_participant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut total_weight = 0_u32;
        for participant in escrow.participants.iter() {
            let vote_weight: u32 = env
                .storage()
                .instance()
                .get(&DataKey::VoteWeight(escrow_id, participant.address.clone()))
                .unwrap_or(participant.share_bps);
            total_weight = total_weight.saturating_add(vote_weight);
        }
        let quorum_required = (total_weight / 2).saturating_add(1);
        let now = env.ledger().timestamp();
        let commit_deadline = now.saturating_add(3 * 24 * 3600 + 12 * 3600);
        let reveal_deadline = now.saturating_add(7 * 24 * 3600);

        let dispute = MultiPartyDispute {
            escrow_id,
            votes_for_merchant: Vec::new(&env),
            votes_for_customer: Vec::new(&env),
            quorum_required,
            commit_deadline,
            reveal_deadline,
            phase: MultiPartyDisputePhase::CommitPhase,
            committed_voters: Vec::new(&env),
            resolved: false,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );

        escrow.status = EscrowStatus::Disputed;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        MultiPartyDisputeRaised {
            escrow_id,
            raised_by: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Commits a voter-bound hash during the dispute's commit phase.
    ///
    /// Hash the concatenated XDR encodings of `escrow_id`, `voter`,
    /// `vote_choice` (0 for customer or 1 for merchant), and `salt`, in that
    /// order, to create `commitment`.
    pub fn commit_dispute_vote(
        env: Env,
        escrow_id: u64,
        voter: Address,
        commitment: BytesN<32>,
    ) -> Result<(), Error> {
        voter.require_auth();
        Self::require_not_paused(&env, "commit_dispute_vote")?;

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        if now >= dispute.commit_deadline
            || matches!(&dispute.phase, MultiPartyDisputePhase::RevealPhase)
        {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }

        let mut eligible = false;
        for p in escrow.participants.iter() {
            if p.address == voter {
                eligible = true;
                break;
            }
        }
        if !eligible {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if dispute.committed_voters.contains(&voter) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        dispute.committed_voters.push_back(voter.clone());
        if dispute.committed_voters.len() == escrow.participants.len() {
            dispute.phase = MultiPartyDisputePhase::RevealPhase;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyCommitment(escrow_id, voter.clone())),
            &commitment,
        );

        Ok(())
    }

    /// Reveals a previously committed vote once the commit phase is over.
    /// `vote_choice` is 0 for the customer and 1 for the merchant.
    pub fn reveal_dispute_vote(
        env: Env,
        escrow_id: u64,
        voter: Address,
        vote_choice: u32,
        salt: BytesN<32>,
    ) -> Result<(), Error> {
        voter.require_auth();
        Self::require_not_paused(&env, "reveal_dispute_vote")?;

        if vote_choice > 1 {
            return Err(Error::Action(ActionError::InvalidVoteChoice));
        }

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut eligible = false;
        for p in escrow.participants.iter() {
            if p.address == voter {
                eligible = true;
                break;
            }
        }
        if !eligible {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let all_committed = dispute.committed_voters.len() == escrow.participants.len();
        if now < dispute.commit_deadline && !all_committed {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }
        if now >= dispute.reveal_deadline {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }

        if dispute.votes_for_merchant.contains(&voter)
            || dispute.votes_for_customer.contains(&voter)
        {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        let committed_hash: BytesN<32> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyCommitment(
                escrow_id,
                voter.clone(),
            )))
            .ok_or(Error::Action(ActionError::VotingPhaseClosed))?;

        let mut preimage = escrow_id.to_xdr(&env);
        preimage.append(&voter.clone().to_xdr(&env));
        preimage.append(&vote_choice.to_xdr(&env));
        preimage.append(&salt.to_xdr(&env));
        let revealed_hash = env.crypto().sha256(&preimage).to_bytes();
        if revealed_hash != committed_hash {
            return Err(Error::Action(ActionError::InvalidVoteCommitment));
        }

        dispute.phase = MultiPartyDisputePhase::RevealPhase;
        if vote_choice == 1 {
            dispute.votes_for_merchant.push_back(voter.clone());
        } else {
            dispute.votes_for_customer.push_back(voter.clone());
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );
        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::MultiPartyCommitment(
                escrow_id,
                voter.clone(),
            )));

        MultiPartyDisputeVoteCast {
            escrow_id,
            voter,
            favor_merchant: vote_choice == 1,
        }
        .publish(&env);

        Ok(())
    }

    /// Resolves a dispute or appeal.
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
    pub fn resolve_multi_party_dispute(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "resolve_multi_party_dispute")?;
        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        let mut merchant_weight = 0_u32;
        let mut customer_weight = 0_u32;
        let mut total_revealed = 0_u32;
        for participant in escrow.participants.iter() {
            let vote_weight: u32 = env
                .storage()
                .instance()
                .get(&DataKey::VoteWeight(escrow_id, participant.address.clone()))
                .unwrap_or(participant.share_bps);
            if dispute.votes_for_merchant.contains(&participant.address) {
                merchant_weight = merchant_weight.saturating_add(vote_weight);
                total_revealed = total_revealed.saturating_add(1);
            } else if dispute.votes_for_customer.contains(&participant.address) {
                customer_weight = customer_weight.saturating_add(vote_weight);
                total_revealed = total_revealed.saturating_add(1);
            }
        }

        let all_revealed = total_revealed == escrow.participants.len();
        let merchant_quorum = merchant_weight >= dispute.quorum_required;
        let customer_quorum = customer_weight >= dispute.quorum_required;
        let reveal_deadline_passed = now >= dispute.reveal_deadline;
        if !reveal_deadline_passed && !(all_revealed && (merchant_quorum || customer_quorum)) {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        }

        let favor_merchant = if merchant_quorum {
            true
        } else if customer_quorum || reveal_deadline_passed {
            false
        } else {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        };

        if reveal_deadline_passed {
            let reputation_config = Self::get_or_default_reputation_config(&env);
            for voter in dispute.committed_voters.iter() {
                if dispute.votes_for_merchant.contains(&voter)
                    || dispute.votes_for_customer.contains(&voter)
                {
                    continue;
                }

                let mut reputation = Self::get_or_default_reputation(&env, &voter);
                let old_score = reputation.score;
                reputation.score = (reputation.score - reputation_config.loss_penalty).max(0);
                reputation.last_updated = now;
                env.storage().instance().set(
                    &DataKey::Participant(ParticipantKey::ReputationScore(voter.clone())),
                    &reputation,
                );
                ReputationUpdated {
                    address: voter,
                    old_score,
                    new_score: reputation.score,
                }
                .publish(&env);
            }
        }

        if reveal_deadline_passed && !merchant_quorum && !customer_quorum {
            DisputeEscalated {
                escrow_id,
                level: 1,
            }
            .publish(&env);
        }

        dispute.resolved = true;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );

        // CEI: persist the final escrow status before any payout below.
        escrow.status = if favor_merchant {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();

        if favor_merchant {
            for p in escrow.participants.iter() {
                if p.share_bps > 0 {
                    let amount = fixed_math::mul_div_floor_or_panic(
                        &env,
                        escrow.total_amount,
                        p.share_bps as i128,
                        10000,
                    );
                    if amount > 0 {
                        token_client.transfer(&contract_address, &p.address, &amount);
                    }
                }
            }
        } else {
            // Refund to the participant with Customer role; fall back to proportional if none found
            let mut customer_addr: Option<Address> = None;
            for p in escrow.participants.iter() {
                if let ParticipantRole::Customer = p.role {
                    customer_addr = Some(p.address.clone());
                    break;
                }
            }

            if let Some(customer) = customer_addr {
                token_client.transfer(&contract_address, &customer, &escrow.total_amount);
            } else {
                for p in escrow.participants.iter() {
                    if p.share_bps > 0 {
                        let amount = fixed_math::mul_div_floor_or_panic(
                            &env,
                            escrow.total_amount,
                            p.share_bps as i128,
                            10000,
                        );
                        if amount > 0 {
                            token_client.transfer(&contract_address, &p.address, &amount);
                        }
                    }
                }
            }
        }

        MultiPartyDisputeResolved {
            escrow_id,
            favor_merchant,
            resolved_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns multi party dispute.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiPartyDispute)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_party_dispute(env: Env, escrow_id: u64) -> Result<MultiPartyDispute, Error> {
        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;
        if env.ledger().timestamp() >= dispute.commit_deadline
            && matches!(&dispute.phase, MultiPartyDisputePhase::CommitPhase)
        {
            dispute.phase = MultiPartyDisputePhase::RevealPhase;
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
                &dispute,
            );
        }
        Ok(dispute)
    }

    // ── BATCH ESCROW CREATION ─────────────────────────────────────────────

    /// Creates escrow batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `entries` - Parameter value.
    ///
    /// # Returns
    /// The requested Vec<BatchEscrowResult> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn create_escrow_batch(
        env: Env,
        admin: Address,
        entries: Vec<EscrowBatchEntry>,
    ) -> Vec<BatchEscrowResult> {
        admin.require_auth();
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            let mut results = Vec::new(&env);
            for i in 0..entries.len() {
                results.push_back(BatchEscrowResult {
                    index: i as u32,
                    escrow_id: 0,
                    success: false,
                    error_code: 24,
                });
            }
            return results;
        }

        let batch_limit = Self::get_batch_limit(env.clone());
        if entries.len() as u32 > batch_limit {
            let mut results = Vec::new(&env);
            results.push_back(BatchEscrowResult {
                index: 0,
                escrow_id: 0,
                success: false,
                error_code: 2,
            });
            return results;
        }

        let mut results = Vec::new(&env);
        let mut has_failure = false;

        for i in 0..entries.len() {
            let entry = entries.get(i).unwrap();
            let result = match Self::try_create_single_escrow(&env, &entry, i as u32) {
                Ok(escrow_id) => BatchEscrowResult {
                    index: i as u32,
                    escrow_id,
                    success: true,
                    error_code: 0,
                },
                Err(err_code) => {
                    has_failure = true;
                    BatchEscrowResult {
                        index: i as u32,
                        escrow_id: 0,
                        success: false,
                        error_code: err_code,
                    }
                }
            };
            results.push_back(result);
        }

        if has_failure {
            // Note: We don't return an error here, just mark partial failure
            // The caller can check the results to see which succeeded
        }

        results
    }

    pub(crate) fn try_create_single_escrow(
        env: &Env,
        entry: &EscrowBatchEntry,
        index: u32,
    ) -> Result<u64, u32> {
        // Validate inputs similar to create_escrow
        if entry.amount <= 0 {
            return Err(2); // InvalidStatus
        }

        let current_timestamp = env.ledger().timestamp();
        if entry.release_timestamp <= current_timestamp {
            return Err(5); // ReleaseNotYetAvailable
        }

        // Get counter and create escrow
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escrow = Escrow {
            id: escrow_id,
            customer: entry.customer.clone(),
            merchant: entry.merchant.clone(),
            amount: entry.amount,
            token: entry.token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: entry.release_timestamp,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until: current_timestamp, // no hold period for batch-created escrows
            fee_bps: 0,                           // Default fee
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: entry.amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(
                entry.customer.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(
                entry.customer.clone(),
                customer_count,
            )),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(entry.customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(
                entry.merchant.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(
                entry.merchant.clone(),
                merchant_count,
            )),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(entry.merchant.clone())),
            &(merchant_count + 1),
        );

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_escrows_created += 1;
        analytics.total_value_locked += entry.amount;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &entry.customer, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += entry.amount;
        });
        EscrowContract::update_merchant_analytics(&env, &entry.merchant, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += entry.amount;
        });

        EscrowCreated {
            escrow_id,
            customer: entry.customer.clone(),
            merchant: entry.merchant.clone(),
            amount: entry.amount,
            token: entry.token.clone(),
            release_timestamp: entry.release_timestamp,
        }
        .publish(env);

        Ok(escrow_id)
    }

    /// Returns batch limit.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested u32 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_batch_limit(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::BatchLimit))
            .unwrap_or(50) // Default limit of 50
    }

    /// Sets batch limit.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_batch_limit(env: Env, admin: Address, limit: u32) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_batch_limit")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if limit == 0 || limit > 1000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus)); // Using InvalidStatus for invalid limit
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::BatchLimit), &limit);
        Ok(())
    }

    // ── EXPIRY ────────────────────────────────────────────────────────────

    /// Sets global expiry config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `default_expiry_seconds` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_global_expiry_config(
        env: Env,
        admin: Address,
        default_expiry_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_global_expiry_config")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::GlobalExpiryConfig),
            &GlobalExpiryConfig {
                default_expiry_seconds,
            },
        );
        Ok(())
    }

    /// Returns true if escrow expired.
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
    pub fn is_escrow_expired(env: Env, escrow_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return false;
        }
        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.expiry_timestamp == 0 {
            return false;
        }
        env.ledger().timestamp() >= escrow.expiry_timestamp
    }

    /// Executes expire escrow.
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
    pub fn expire_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "expire_escrow")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = Self::get_escrow(&env, escrow_id);

        match escrow.status {
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => {
                return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
            }
            // Dormant escrows are reclaimed through the keeper flow instead.
            EscrowStatus::Disputed | EscrowStatus::DormantNoticePeriod => {
                return Err(Error::Escrow(EscrowError::InvalidStatus))
            }
            EscrowStatus::Locked => {}
        }

        if escrow.expiry_timestamp == 0 || env.ledger().timestamp() < escrow.expiry_timestamp {
            return Err(Error::Escrow(EscrowError::EscrowNotExpired));
        }

        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // CEI: Cancelled status is persisted above before the refund transfer.
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.customer,
            distributable,
        )?;

        EscrowExpired {
            escrow_id,
            refunded_to: escrow.customer.clone(),
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Set the global escrow renewal configuration.
    /// Only callable by admin; defines whether renewals are enabled and their constraints.
    pub fn set_renewal_config(
        env: Env,
        admin: Address,
        config: EscrowRenewalConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_renewal_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowRenewalConfig), &config);
        EscrowRenewalConfigUpdated {
            max_renewals: config.max_renewals,
            renewal_fee_bps: config.renewal_fee_bps,
            min_renewal_period: config.min_renewal_period,
            max_renewal_period: config.max_renewal_period,
            updated_by: admin,
        }
        .publish(&env);
        Ok(())
    }
}
