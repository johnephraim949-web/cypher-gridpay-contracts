//! EscrowContract entry points and helpers, part 4 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Removes an observer entry. Only the escrow customer, merchant, or admin may remove.
    pub fn remove_observer(
        env: Env,
        granter: Address,
        escrow_id: u64,
        observer: Address,
    ) -> Result<(), Error> {
        granter.require_auth();
        Self::require_not_paused(&env, "remove_observer")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut allowed =
            EscrowContract::verify_escrow_participant(env.clone(), escrow_id, granter.clone());
        if !allowed {
            if let Some(cfg) = env
                .storage()
                .instance()
                .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
            {
                allowed = cfg.admins.contains(&granter);
            }
        }
        if !allowed {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);

        let mut i = 0u64;
        while i < count {
            if let Some(existing) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if existing.observer == observer {
                    let last_index = count.saturating_sub(1);
                    if i != last_index {
                        if let Some(last) = env.storage().instance().get::<DataKey, EscrowObserver>(
                            &DataKey::Dispute(DisputeKey::Observer(escrow_id, last_index)),
                        ) {
                            env.storage()
                                .instance()
                                .set(&DataKey::Dispute(DisputeKey::Observer(escrow_id, i)), &last);
                        }
                    }
                    env.storage()
                        .instance()
                        .remove(&DataKey::Dispute(DisputeKey::Observer(
                            escrow_id, last_index,
                        )));
                    env.storage().instance().set(
                        &DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)),
                        &last_index,
                    );
                    return Ok(());
                }
            }
            i += 1;
        }

        Err(Error::Action(ActionError::ObserverNotFound))
    }

    /// Returns all observers (including expired ones) for an escrow.
    pub fn get_observers(env: Env, escrow_id: u64) -> Vec<EscrowObserver> {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);
        let mut items: Vec<EscrowObserver> = Vec::new(&env);
        let mut i = 0u64;
        while i < total {
            if let Some(o) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                items.push_back(o);
            }
            i += 1;
        }
        items
    }

    /// Verifies whether `observer` currently has access to `escrow_id`.
    /// Returns false for expired observers without removing them.
    pub fn verify_observer_access(env: Env, escrow_id: u64, observer: Address) -> bool {
        let now = env.ledger().timestamp();
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);
        let mut i = 0u64;
        while i < total {
            if let Some(o) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if o.observer == observer {
                    return o.expires_at > now;
                }
            }
            i += 1;
        }
        false
    }

    // ── REPUTATION METHODS ───────────────────────────────────────────────────

    /// Returns the reputation score for an address.
    /// New addresses start at the neutral score of 5000.
    pub fn get_reputation(env: Env, address: Address) -> ReputationScore {
        let mut rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        let decayed_score = EscrowContract::compute_decayed_score(&rep, &config, now);
        rep.score = decayed_score as i64;
        rep
    }

    /// Admin configures the reputation reward/penalty magnitudes.
    pub fn set_reputation_config(
        env: Env,
        admin: Address,
        config: ReputationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_reputation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ReputationConfig), &config);
        ReputationConfigUpdated {
            win_reward: config.win_reward,
            loss_penalty: config.loss_penalty,
            completion_reward: config.completion_reward,
            dispute_initiation_penalty: config.dispute_initiation_penalty,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the current reputation configuration.
    /// Falls back to conservative defaults if not yet set.
    pub fn get_reputation_config(env: Env) -> ReputationConfig {
        EscrowContract::get_or_default_reputation_config(&env)
    }

    /// Internal helper: load reputation or return a neutral default.
    pub(crate) fn get_or_default_reputation(env: &Env, address: &Address) -> ReputationScore {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::ReputationScore(
                address.clone(),
            )))
            .unwrap_or(ReputationScore {
                address: address.clone(),
                total_transactions: 0,
                disputes_initiated: 0,
                disputes_won: 0,
                disputes_lost: 0,
                score: 5000,
                last_updated: 0,
                decay_rate: 0,
            })
    }

    /// Internal helper: load reputation config or return sensible defaults.
    pub(crate) fn get_or_default_reputation_config(env: &Env) -> ReputationConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ReputationConfig))
            .unwrap_or(ReputationConfig {
                win_reward: 200,
                loss_penalty: 200,
                completion_reward: 100,
                dispute_initiation_penalty: 50,
            })
    }

    /// Called when an escrow completes normally (released). Rewards the address
    /// with `completion_reward` and increments their transaction count.
    pub(crate) fn update_reputation_on_completion(env: &Env, address: &Address) {
        let config = EscrowContract::get_or_default_reputation_config(env);
        let mut rep = EscrowContract::get_or_default_reputation(env, address);
        let old_score = rep.score;
        rep.score = (rep.score + config.completion_reward).min(10000);
        rep.total_transactions = rep.total_transactions.saturating_add(1);
        rep.last_updated = env.ledger().timestamp();
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(address.clone())),
            &rep,
        );
        ReputationUpdated {
            address: address.clone(),
            old_score,
            new_score: rep.score,
        }
        .publish(env);
    }

    /// Called after a dispute is resolved. Applies win/loss deltas and clamps
    /// scores to [0, 10000].
    pub(crate) fn update_reputation_on_dispute_outcome(env: &Env, winner: &Address, loser: &Address) {
        let config = EscrowContract::get_or_default_reputation_config(env);
        let now = env.ledger().timestamp();

        // Update winner.
        let mut winner_rep = EscrowContract::get_or_default_reputation(env, winner);
        let old_winner_score = winner_rep.score;
        winner_rep.score = (winner_rep.score + config.win_reward).min(10000);
        winner_rep.disputes_won = winner_rep.disputes_won.saturating_add(1);
        winner_rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(winner.clone())),
            &winner_rep,
        );
        ReputationUpdated {
            address: winner.clone(),
            old_score: old_winner_score,
            new_score: winner_rep.score,
        }
        .publish(env);

        // Update loser.
        let mut loser_rep = EscrowContract::get_or_default_reputation(env, loser);
        let old_loser_score = loser_rep.score;
        loser_rep.score = (loser_rep.score - config.loss_penalty).max(0);
        loser_rep.disputes_lost = loser_rep.disputes_lost.saturating_add(1);
        loser_rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(loser.clone())),
            &loser_rep,
        );
        ReputationUpdated {
            address: loser.clone(),
            old_score: old_loser_score,
            new_score: loser_rep.score,
        }
        .publish(env);
    }

    // ── TENURE-WEIGHTED REPUTATION ───────────────────────────────────────────

    /// Admin configures the duration-weighted reputation bonus parameters.
    pub fn set_tenure_reputation_config(
        env: Env,
        admin: Address,
        config: TenureReputationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_tenure_reputation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TenureConfig), &config);
        TenureConfigUpdated {
            base_score: config.base_score,
            weight_per_day: config.weight_per_day,
            max_bonus_days: config.max_bonus_days,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the tenure reputation configuration, or `None` if unset.
    pub fn get_tenure_config(env: Env) -> Option<TenureReputationConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::TenureConfig))
    }

    /// Computes the duration-weighted tenure bonus for an escrow:
    /// `min(days_active × weight_per_day, max_bonus_days × weight_per_day)`.
    ///
    /// Returns `0` when no tenure config is set or when the escrow is (or has
    /// been) disputed, since disputed escrows are ineligible for the bonus.
    pub fn calculate_tenure_bonus(env: Env, escrow_id: u64) -> u32 {
        let config = match Self::get_tenure_config(env.clone()) {
            Some(c) => c,
            None => return 0,
        };
        let escrow = Self::get_escrow(&env, escrow_id);
        if !Self::is_tenure_eligible(&escrow) {
            return 0;
        }

        let seconds_active = env.ledger().timestamp().saturating_sub(escrow.created_at);
        let days_active = seconds_active / 86_400;
        let earned = days_active.saturating_mul(config.weight_per_day as u64);
        let cap = (config.max_bonus_days as u64).saturating_mul(config.weight_per_day as u64);
        earned.min(cap).min(u32::MAX as u64) as u32
    }

    /// Applies the tenure bonus for a single participant of an escrow.
    ///
    /// Called from `release_escrow` on dispute-free completion, and may be
    /// invoked at most once per escrow per participant. Grants the configured
    /// `base_score` plus the duration-weighted bonus to the participant's
    /// reputation. Disputed escrows are ineligible and receive nothing.
    pub fn apply_tenure_bonus(env: Env, escrow_id: u64, participant: Address) -> Result<(), Error> {
        Self::require_not_paused(&env, "apply_tenure_bonus")?;
        let config =
            Self::get_tenure_config(env.clone()).ok_or(Error::Escrow(EscrowError::NotFound))?;

        let marker = DataKey::Participant(ParticipantKey::TenureBonusApplied(
            escrow_id,
            participant.clone(),
        ));
        if env.storage().instance().has(&marker) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        env.storage().instance().set(&marker, &true);

        let bonus = Self::calculate_tenure_bonus(env.clone(), escrow_id);
        let escrow = Self::get_escrow(&env, escrow_id);
        // Ineligible (disputed) escrows are marked applied but grant nothing.
        let increase: i64 = if Self::is_tenure_eligible(&escrow) {
            config.base_score as i64 + bonus as i64
        } else {
            0
        };

        if increase > 0 {
            let mut rep = Self::get_or_default_reputation(&env, &participant);
            let old_score = rep.score;
            rep.score = (rep.score + increase).min(10000);
            rep.last_updated = env.ledger().timestamp();
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::ReputationScore(participant.clone())),
                &rep,
            );
            ReputationUpdated {
                address: participant.clone(),
                old_score,
                new_score: rep.score,
            }
            .publish(&env);
        }

        TenureBonusGranted {
            escrow_id,
            participant,
            bonus,
        }
        .publish(&env);
        Ok(())
    }

    /// An escrow is eligible for the tenure bonus only if it has never entered
    /// a dispute.
    pub(crate) fn is_tenure_eligible(escrow: &Escrow) -> bool {
        escrow.status != EscrowStatus::Disputed && escrow.dispute_started_at == 0
    }

    /// Weighted auto-resolve: each piece of evidence contributes the submitter's
    /// reputation score to their side's total weight rather than a raw count.
    /// Returns `true` if the merchant side outweighs the customer side.
    /// Returns `(customer_submitted, merchant_submitted)` describing which of the
    /// two escrow parties have filed dispute evidence for `escrow_id`.
    pub(crate) fn evidence_submission_status(env: &Env, escrow_id: u64) -> (bool, bool) {
        let escrow = EscrowContract::get_escrow(env, escrow_id);
        let total = EscrowContract::get_evidence_count(env, escrow_id);
        let mut customer_submitted = false;
        let mut merchant_submitted = false;
        let mut i: u64 = 0;
        while i < total {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                if ev.submitter == escrow.customer {
                    customer_submitted = true;
                } else if ev.submitter == escrow.merchant {
                    merchant_submitted = true;
                }
            }
            i += 1;
        }
        (customer_submitted, merchant_submitted)
    }

    pub(crate) fn weighted_auto_resolve(env: &Env, escrow_id: u64) -> bool {
        let escrow = EscrowContract::get_escrow(env, escrow_id);
        let total = EscrowContract::get_evidence_count(env, escrow_id);

        let mut customer_weight: i128 = 0;
        let mut merchant_weight: i128 = 0;

        let mut i: u64 = 0;
        while i < total {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                let rep = EscrowContract::get_or_default_reputation(env, &ev.submitter);
                if ev.submitter == escrow.customer {
                    customer_weight = customer_weight.saturating_add(rep.score as i128);
                } else if ev.submitter == escrow.merchant {
                    merchant_weight = merchant_weight.saturating_add(rep.score as i128);
                }
            }
            i += 1;
        }

        merchant_weight > customer_weight
    }

    /// Creates a new vesting escrow with milestone-based or time-linear vesting.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `customer` - The address funding the escrow
    /// * `merchant` - The address receiving vested funds
    /// * `amount` - Total amount to be vested (must equal sum of milestone amounts if milestones provided)
    /// * `token` - The token address for the payment
    /// * `cliff_timestamp` - Timestamp before which no vesting occurs
    /// * `end_timestamp` - Timestamp when vesting completes
    /// * `milestones` - Optional vector of VestingMilestone for milestone-based vesting.
    ///   Each milestone's `unlock_timestamp` must be `>= cliff_timestamp` and `<= end_timestamp`.
    ///
    /// # Returns
    /// The escrow ID for the created vesting schedule
    ///
    /// # Errors
    /// * InvalidVestingSchedule - If milestone amounts don't sum to total amount or timestamps are invalid
    pub fn create_vesting_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        cliff_timestamp: u64,
        end_timestamp: u64,
        milestones: Vec<VestingMilestone>,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_vesting_escrow")?;

        // Validate timestamps
        let current_timestamp = env.ledger().timestamp();
        if cliff_timestamp < current_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }
        if end_timestamp <= cliff_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        // Validate milestones if provided
        if !milestones.is_empty() {
            let mut milestone_total: i128 = 0;
            for milestone in milestones.iter() {
                milestone_total = milestone_total.saturating_add(milestone.amount);
                // Validate milestone unlock timestamp is after cliff
                if milestone.unlock_timestamp < cliff_timestamp {
                    return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
                }
                // Validate milestone unlock timestamp is before or at end
                if milestone.unlock_timestamp > end_timestamp {
                    return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
                }
            }
            // Milestone amounts must sum to total amount
            if milestone_total != amount {
                return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
            }
        }

        // Create the base escrow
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
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: end_timestamp,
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

        // Create and store the vesting schedule
        // Assign sequential milestone_ids if not already set
        let mut indexed_milestones = Vec::new(&env);
        for (i, mut m) in milestones.iter().enumerate() {
            if m.milestone_id == 0 {
                m.milestone_id = (i as u64) + 1;
            }
            indexed_milestones.push_back(m);
        }

        let vesting_schedule = VestingSchedule {
            escrow_id,
            total_amount: amount,
            released_amount: 0,
            start_timestamp: current_timestamp,
            cliff_timestamp,
            end_timestamp,
            milestones: indexed_milestones,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(customer.clone(), customer_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(merchant.clone(), merchant_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())),
            &(merchant_count + 1),
        );

        VestingScheduleCreated {
            escrow_id,
            total_amount: amount,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Returns the vesting schedule for a given escrow ID.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The VestingSchedule struct
    ///
    /// # Errors
    /// * EscrowNotFound - If the escrow does not exist or has no vesting schedule
    pub fn get_vesting_schedule(env: Env, escrow_id: u64) -> Result<VestingSchedule, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    pub(crate) fn get_base_vested_amount(env: &Env, escrow_id: u64) -> i128 {
        Self::get_base_vested_amount_at(env, escrow_id, env.ledger().timestamp())
    }

    pub(crate) fn get_base_vested_amount_at(env: &Env, escrow_id: u64, at_timestamp: u64) -> i128 {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(schedule) => schedule,
                None => return 0,
            };

        // Before cliff - nothing is vested
        if at_timestamp < vesting_schedule.cliff_timestamp {
            return 0;
        }

        // After end - everything is vested
        if at_timestamp >= vesting_schedule.end_timestamp {
            return vesting_schedule.total_amount;
        }

        // If milestones exist, use milestone-based vesting
        if !vesting_schedule.milestones.is_empty() {
            let mut vested_amount: i128 = 0;
            for milestone in vesting_schedule.milestones.iter() {
                if at_timestamp >= milestone.unlock_timestamp {
                    vested_amount = vested_amount.saturating_add(milestone.amount);
                }
            }
            vested_amount
        } else {
            // Time-linear vesting (proportional to time elapsed since cliff)
            let total_duration = vesting_schedule
                .end_timestamp
                .saturating_sub(vesting_schedule.cliff_timestamp);
            let elapsed = at_timestamp.saturating_sub(vesting_schedule.cliff_timestamp);

            if total_duration == 0 {
                return 0;
            }

            let vested_portion = (elapsed as i128).saturating_mul(vesting_schedule.total_amount);
            vested_portion / total_duration as i128
        }
    }

    pub(crate) fn compute_vested_amount_at(
        env: &Env,
        escrow_id: u64,
        at_timestamp: u64,
    ) -> Result<i128, Error> {
        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(escrow_id),
            ));

        let legacy_base = Self::get_base_vested_amount_at(env, escrow_id, at_timestamp);
        let base_vested = if let Some(config) = config.as_ref() {
            let cliff_timestamp = config.start_ts.saturating_add(config.cliff_duration_secs);
            let curve_vested = if at_timestamp < cliff_timestamp {
                0
            } else if at_timestamp >= cliff_timestamp.saturating_add(config.linear_duration_secs) {
                vesting_schedule.total_amount
            } else {
                let cliff_amount = vesting_schedule
                    .total_amount
                    .saturating_mul(config.cliff_unlock_bps as i128)
                    / 10_000;
                let elapsed = at_timestamp.saturating_sub(cliff_timestamp) as i128;
                let linear_amount = vesting_schedule
                    .total_amount
                    .saturating_sub(cliff_amount)
                    .saturating_mul(elapsed)
                    / config.linear_duration_secs as i128;
                cliff_amount.saturating_add(linear_amount)
            };
            if at_timestamp < cliff_timestamp {
                0
            } else if vesting_schedule.milestones.is_empty() {
                curve_vested
            } else {
                legacy_base.max(curve_vested)
            }
        } else {
            legacy_base
        }
        .min(vesting_schedule.total_amount);

        let legacy_acceleration_bps = config
            .as_ref()
            .map(|config| {
                config
                    .total_accelerated_bps
                    .min(config.max_acceleration_bps)
            })
            .unwrap_or(0);
        let legacy_acceleration = vesting_schedule
            .total_amount
            .saturating_sub(base_vested)
            .saturating_mul(legacy_acceleration_bps as i128)
            / 10_000;
        let vested_after_legacy_acceleration = base_vested.saturating_add(legacy_acceleration);

        let trigger_acceleration = config
            .as_ref()
            .map(|config| {
                let acceleration_bps =
                    if config.trigger_one_confirmed && config.trigger_two_confirmed {
                        config.double_trigger_accel_bps
                    } else if config.trigger_one_confirmed || config.trigger_two_confirmed {
                        config.single_trigger_accel_bps
                    } else {
                        0
                    };
                vesting_schedule
                    .total_amount
                    .saturating_sub(vested_after_legacy_acceleration)
                    .saturating_mul(acceleration_bps as i128)
                    / 10_000
            })
            .unwrap_or(0);

        Ok(vested_after_legacy_acceleration
            .saturating_add(trigger_acceleration)
            .min(vesting_schedule.total_amount))
    }

    /// Calculates the total amount vested at the requested timestamp.
    pub fn compute_vested_amount(
        env: Env,
        escrow_id: u64,
        at_timestamp: u64,
    ) -> Result<i128, Error> {
        Self::compute_vested_amount_at(&env, escrow_id, at_timestamp)
    }

    /// Returns vested amount.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_vested_amount(env: Env, escrow_id: u64) -> i128 {
        match Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp()) {
            Ok(amount) => amount,
            Err(Error::Escrow(EscrowError::NotFound)) => 0,
            Err(_) => panic!("unexpected error computing vested amount"),
        }
    }

    /// Sets vesting acceleration config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `schedule_id` - Identifier for the requested object.
    /// * `milestone_bps` - Parameter value.
    /// * `max_acceleration_bps` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_vesting_acceleration_config(
        env: Env,
        admin: Address,
        schedule_id: u64,
        milestone_bps: u32,
        max_acceleration_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_vesting_acceleration_config")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if let Err(_) = Self::validate_bps(milestone_bps) {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        if milestone_bps > max_acceleration_bps {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        if max_acceleration_bps > 10_000 {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                schedule_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if vesting_schedule.released_amount > 0 {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(schedule_id));
        let mut acceleration_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key)
            .unwrap_or(VestingAccelerationConfig {
                schedule_id,
                milestone_bps: 0,
                max_acceleration_bps: 10_000,
                total_accelerated_bps: 0,
                start_ts: vesting_schedule.start_timestamp,
                cliff_duration_secs: vesting_schedule
                    .cliff_timestamp
                    .saturating_sub(vesting_schedule.start_timestamp),
                cliff_unlock_bps: 0,
                linear_duration_secs: vesting_schedule
                    .end_timestamp
                    .saturating_sub(vesting_schedule.cliff_timestamp),
                single_trigger_accel_bps: 0,
                double_trigger_accel_bps: 0,
                trigger_one_confirmed: false,
                trigger_two_confirmed: false,
            });
        if acceleration_config.trigger_one_confirmed
            || acceleration_config.trigger_two_confirmed
            || acceleration_config.total_accelerated_bps > 0
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        acceleration_config.milestone_bps = milestone_bps;
        acceleration_config.max_acceleration_bps = max_acceleration_bps;
        acceleration_config.total_accelerated_bps = 0;

        env.storage().instance().set(&key, &acceleration_config);

        Ok(())
    }

    /// Configures the cliff, linear stream, and trigger acceleration for a vesting schedule.
    pub fn set_vesting_curve_config(
        env: Env,
        curve_config: VestingAccelerationConfig,
    ) -> Result<(), Error> {
        let escrow_id = curve_config.schedule_id;
        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        escrow.customer.require_auth();
        Self::require_not_paused(&env, "set_vesting_curve_config")?;

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if vesting_schedule.released_amount > 0
            || env
                .storage()
                .instance()
                .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let curve_end = curve_config
            .start_ts
            .checked_add(curve_config.cliff_duration_secs)
            .and_then(|cliff| cliff.checked_add(curve_config.linear_duration_secs));
        if curve_config.cliff_unlock_bps > 10_000
            || curve_config.single_trigger_accel_bps > 10_000
            || curve_config.double_trigger_accel_bps > 10_000
            || curve_config.linear_duration_secs == 0
            || curve_end.is_none()
            || (curve_config.double_trigger_accel_bps > 0 && escrow.customer == escrow.merchant)
        {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(escrow_id));
        let existing_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key);
        if existing_config.as_ref().is_some_and(|config| {
            config.trigger_one_confirmed
                || config.trigger_two_confirmed
                || config.total_accelerated_bps > 0
        }) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        let mut acceleration_config = existing_config.unwrap_or(VestingAccelerationConfig {
            schedule_id: escrow_id,
            milestone_bps: 0,
            max_acceleration_bps: 10_000,
            total_accelerated_bps: 0,
            start_ts: curve_config.start_ts,
            cliff_duration_secs: curve_config.cliff_duration_secs,
            cliff_unlock_bps: curve_config.cliff_unlock_bps,
            linear_duration_secs: curve_config.linear_duration_secs,
            single_trigger_accel_bps: curve_config.single_trigger_accel_bps,
            double_trigger_accel_bps: curve_config.double_trigger_accel_bps,
            trigger_one_confirmed: false,
            trigger_two_confirmed: false,
        });

        acceleration_config.start_ts = curve_config.start_ts;
        acceleration_config.cliff_duration_secs = curve_config.cliff_duration_secs;
        acceleration_config.cliff_unlock_bps = curve_config.cliff_unlock_bps;
        acceleration_config.linear_duration_secs = curve_config.linear_duration_secs;
        acceleration_config.single_trigger_accel_bps = curve_config.single_trigger_accel_bps;
        acceleration_config.double_trigger_accel_bps = curve_config.double_trigger_accel_bps;
        acceleration_config.trigger_one_confirmed = false;
        acceleration_config.trigger_two_confirmed = false;
        vesting_schedule.start_timestamp = curve_config.start_ts;

        env.storage().instance().set(&key, &acceleration_config);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );
        Ok(())
    }

    /// Confirms one of the two vesting acceleration events.
    pub fn confirm_vesting_trigger(
        env: Env,
        escrow_id: u64,
        trigger_number: u32,
        party: Address,
    ) -> Result<(), Error> {
        party.require_auth();
        Self::require_not_paused(&env, "confirm_vesting_trigger")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(escrow_id));
        let mut config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key)
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        match trigger_number {
            1 if party == escrow.customer => {
                if config.trigger_one_confirmed {
                    return Err(Error::Escrow(EscrowError::AlreadyProcessed));
                }
                config.trigger_one_confirmed = true;
            }
            2 if party == escrow.merchant => {
                if config.trigger_two_confirmed {
                    return Err(Error::Escrow(EscrowError::AlreadyProcessed));
                }
                config.trigger_two_confirmed = true;
            }
            _ => return Err(Error::Basic(BasicError::Unauthorized)),
        }

        env.storage().instance().set(&key, &config);
        Ok(())
    }

    /// Marks milestone complete.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn mark_milestone_complete(
        env: Env,
        admin: Address,
        schedule_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "mark_milestone_complete")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut acceleration_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(schedule_id),
            ))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if acceleration_config.total_accelerated_bps >= acceleration_config.max_acceleration_bps {
            return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
        }

        let next_total = acceleration_config
            .total_accelerated_bps
            .saturating_add(acceleration_config.milestone_bps);
        if next_total > acceleration_config.max_acceleration_bps {
            return Err(Error::Action(ActionError::AccelerationLimitExceeded));
        }

        acceleration_config.total_accelerated_bps = next_total;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingAccelerationConfig(schedule_id)),
            &acceleration_config,
        );

        Ok(())
    }

    /// Returns acceleration config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_acceleration_config(
        env: Env,
        schedule_id: u64,
    ) -> Option<VestingAccelerationConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::VestingAccelerationConfig(
                schedule_id,
            )))
    }

    /// Calculates accelerated amount.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn calculate_accelerated_amount(env: Env, schedule_id: u64) -> i128 {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    schedule_id,
                ))) {
                Some(schedule) => schedule,
                None => return 0,
            };

        let acceleration_config = match env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(schedule_id),
            )) {
            Some(config) => config,
            None => return 0,
        };

        let base_vested = Self::get_base_vested_amount(&env, schedule_id);
        let remaining_unvested = vesting_schedule.total_amount.saturating_sub(base_vested);

        remaining_unvested.saturating_mul(acceleration_config.total_accelerated_bps as i128) / 10000
    }

    /// Returns cliff timing and whether the ledger time has reached the cliff.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    pub fn get_cliff_status(env: Env, escrow_id: u64) -> Result<CliffStatus, Error> {
        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let now = env.ledger().timestamp();
        let cliff_ts = vesting_schedule.cliff_timestamp;
        let cliff_passed = now >= cliff_ts;
        let seconds_remaining = if cliff_passed {
            0_u64
        } else {
            cliff_ts.saturating_sub(now)
        };

        Ok(CliffStatus {
            cliff_timestamp: cliff_ts,
            cliff_passed,
            seconds_remaining,
        })
    }

    /// Calculates the releasable amount (vested but not yet released).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The amount that can be released
    pub fn get_releasable_amount(env: Env, escrow_id: u64) -> i128 {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(schedule) => schedule,
                None => return 0,
            };

        let vested_amount = EscrowContract::get_vested_amount(env, escrow_id);
        vested_amount.saturating_sub(vesting_schedule.released_amount)
    }

    /// Releases vested amounts from the escrow. Can be called multiple times to release
    /// milestone amounts as they unlock or linear vesting portions.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `admin` - The admin address authorizing the release
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The amount released
    ///
    /// # Errors
    /// * EscrowNotFound - If the escrow does not exist
    /// * CliffPeriodNotPassed - If called before the cliff timestamp
    /// * InsufficientVestedAmount - If there's no vested amount to release
    pub fn release_vested_amount(env: Env, admin: Address, escrow_id: u64) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_vested_amount")?;
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let current_timestamp = env.ledger().timestamp();

        // Enforce cliff period
        if current_timestamp < vesting_schedule.cliff_timestamp {
            return Err(Error::Escrow(EscrowError::CliffPeriodNotPassed));
        }

        // Calculate vested amount
        let vested_amount = Self::compute_vested_amount_at(&env, escrow_id, current_timestamp)?;
        let releasable_amount = vested_amount.saturating_sub(vesting_schedule.released_amount);

        if releasable_amount == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Update the released amount
        vesting_schedule.released_amount = vesting_schedule
            .released_amount
            .saturating_add(releasable_amount);

        // If using milestones, mark released milestones as such
        if !vesting_schedule.milestones.is_empty() {
            let mut milestones_vec = vesting_schedule.milestones.clone();
            for i in 0..milestones_vec.len() {
                let mut milestone = milestones_vec.get(i).unwrap();
                if !milestone.released
                    && current_timestamp >= milestone.unlock_timestamp
                    && vesting_schedule.released_amount >= milestone.amount
                {
                    milestone.released = true;
                    let amount = milestone.amount;
                    let mid = milestone.milestone_id;
                    milestones_vec.set(i, milestone);

                    MilestoneReleased {
                        escrow_id,
                        milestone_id: mid,
                        amount,
                    }
                    .publish(&env);
                }
            }
            vesting_schedule.milestones = milestones_vec;
        }

        // Update storage
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // CEI: the updated vesting schedule is persisted above; transfer last.
        // Transfer the releasable tokens to the merchant
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            releasable_amount,
        )?;

        VestedAmountReleased {
            escrow_id,
            amount: releasable_amount,
            released_at: current_timestamp,
        }
        .publish(&env);

        Ok(releasable_amount)
    }

    /// Transfers newly vested tokens to the escrow beneficiary.
    pub fn claim_vested_escrow_tokens(
        env: Env,
        escrow_id: u64,
        beneficiary: Address,
    ) -> Result<i128, Error> {
        beneficiary.require_auth();
        Self::require_not_paused(&env, "claim_vested_escrow_tokens")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if beneficiary != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let vested_amount =
            Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp())?;
        let claim_amount = vested_amount.saturating_sub(schedule.released_amount);
        if claim_amount == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        schedule.released_amount = schedule.released_amount.saturating_add(claim_amount);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &schedule,
        );
        Self::transfer_if_token_contract(&env, &escrow.token, &beneficiary, claim_amount)?;
        Ok(claim_amount)
    }

    /// Pays the accrued vested balance to the beneficiary and refunds only the
    /// unvested balance to the original depositor.
    pub fn revoke_unvested_escrow(env: Env, escrow_id: u64, grantor: Address) -> Result<(), Error> {
        grantor.require_auth();
        Self::require_not_paused(&env, "revoke_unvested_escrow")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if grantor != escrow.customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let revoked_key = DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id));
        if env.storage().instance().has(&revoked_key) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let computed_vested_amount =
            Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp())?;
        let vested_amount = computed_vested_amount
            .max(schedule.released_amount)
            .min(schedule.total_amount);
        let vested_unclaimed = vested_amount.saturating_sub(schedule.released_amount);
        let unvested_refund = schedule.total_amount.saturating_sub(vested_amount);

        schedule.released_amount = schedule.total_amount;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &schedule,
        );
        env.storage().instance().set(&revoked_key, &true);

        if vested_unclaimed > 0 {
            Self::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                vested_unclaimed,
            )?;
        }
        if unvested_refund > 0 {
            Self::transfer_if_token_contract(&env, &escrow.token, &grantor, unvested_refund)?;
        }
        Ok(())
    }

    /// Admin approves a specific milestone, enabling it to be released.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneNotFound` - No milestone with the given ID
    /// * `MilestoneAlreadyReleased` - Milestone was already released
    /// * `NotAnAdmin` - Caller is not a registered admin
    pub fn approve_milestone(
        env: Env,
        admin: Address,
        escrow_id: u64,
        milestone_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "approve_milestone")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut found = false;
        let mut milestones = vesting_schedule.milestones.clone();
        for i in 0..milestones.len() {
            let mut m = milestones.get(i).unwrap();
            if m.milestone_id == milestone_id {
                found = true;
                if m.released {
                    return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
                }
                let now = env.ledger().timestamp();
                m.approved_by = Some(admin.clone());
                m.approved_at = Some(now);
                milestones.set(i, m);
                break;
            }
        }

        if !found {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        vesting_schedule.milestones = milestones;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        MilestoneApproved {
            escrow_id,
            milestone_id,
            approved_by: admin,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases a specific approved milestone's amount to the merchant.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneNotFound` - No milestone with the given ID
    /// * `MilestoneNotApproved` - Milestone has not been approved by an admin
    /// * `MilestoneAlreadyReleased` - Milestone was already released
    /// * `MilestoneOverflow` - Release would exceed the escrow's locked amount
    pub fn release_milestone(env: Env, escrow_id: u64, milestone_id: u64) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "release_milestone")?;
        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut found = false;
        let mut release_amount: i128 = 0;
        let mut milestones = vesting_schedule.milestones.clone();

        for i in 0..milestones.len() {
            let mut m = milestones.get(i).unwrap();
            if m.milestone_id == milestone_id {
                found = true;
                if m.released {
                    return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
                }
                if m.approved_by.is_none() {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                // Guard: total released must not exceed locked amount
                let new_total = vesting_schedule.released_amount.saturating_add(m.amount);
                if new_total > vesting_schedule.total_amount {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                release_amount = m.amount;
                m.released = true;
                milestones.set(i, m);
                break;
            }
        }

        if !found {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        vesting_schedule.milestones = milestones;
        vesting_schedule.released_amount = vesting_schedule
            .released_amount
            .saturating_add(release_amount);

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // CEI: milestone marked released and schedule persisted above.
        // Transfer to merchant
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            release_amount,
        )?;

        MilestoneReleased {
            escrow_id,
            milestone_id,
            amount: release_amount,
        }
        .publish(&env);

        Ok(release_amount)
    }

    /// Returns all milestones that have not yet been released.
    pub fn get_pending_milestones(env: Env, escrow_id: u64) -> Vec<VestingMilestone> {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(s) => s,
                None => return Vec::new(&env),
            };

        let mut pending = Vec::new(&env);
        for m in vesting_schedule.milestones.iter() {
            if !m.released {
                pending.push_back(m);
            }
        }
        pending
    }

    /// Adds a new milestone to an existing vesting schedule.
    /// The new milestone's amount must not cause total milestone amounts to exceed the escrow's
    /// locked amount.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneOverflow` - Adding this milestone would exceed the locked amount
    /// * `NotAnAdmin` - Caller is not a registered admin
    pub fn add_milestone(
        env: Env,
        admin: Address,
        escrow_id: u64,
        milestone: VestingMilestone,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "add_milestone")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // Sum existing milestone amounts
        let mut existing_total: i128 = 0;
        for m in vesting_schedule.milestones.iter() {
            existing_total = existing_total.saturating_add(m.amount);
        }

        if existing_total.saturating_add(milestone.amount) > vesting_schedule.total_amount {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if milestone.unlock_timestamp < vesting_schedule.cliff_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }
        if milestone.unlock_timestamp > vesting_schedule.end_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        // Auto-assign milestone_id if not provided
        let mut new_milestone = milestone;
        if new_milestone.milestone_id == 0 {
            new_milestone.milestone_id = (vesting_schedule.milestones.len() as u64) + 1;
        }

        vesting_schedule.milestones.push_back(new_milestone);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        Ok(())
    }

    // For existing tests that use synthetic token addresses, transfer calls are skipped when the
    // address is not a token contract. For real token contracts, transfer failures bubble up.
    //
    // CEI (checks-effects-interactions): this is an external call into the
    // token contract. Every caller must persist all state changes (status,
    // balances, accumulators, analytics) BEFORE invoking it.
    pub(crate) fn transfer_if_token_contract(
        env: &Env,
        token_address: &Address,
        recipient: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        let token_client = token::Client::new(env, token_address);
        let contract_address = env.current_contract_address();
        if token_client.try_balance(&contract_address).is_err() {
            return Ok(());
        }
        if token_client
            .try_transfer(&contract_address, recipient, &amount)
            .is_err()
        {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        Ok(())
    }

    pub(crate) fn u64_to_string(env: &Env, n: u64) -> String {
        if n == 0 {
            return String::from_str(env, "0");
        }
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        let mut num = n;
        while num > 0 {
            digits[count] = b'0' + ((num % 10) as u8);
            count += 1;
            num /= 10;
        }
        // Reverse digits into a fixed buffer
        let mut buf = [0u8; 20];
        for i in 0..count {
            buf[i] = digits[count - 1 - i];
        }
        String::from_bytes(env, &buf[..count])
    }

    pub(crate) fn read_u64_from_bytes(data: &Bytes, offset: u32) -> u64 {
        let mut result: u64 = 0;
        for i in 0..8u32 {
            let byte = data.get(offset + i).unwrap_or(0) as u64;
            result = (result << 8) | byte;
        }
        result
    }

    /// Signature-threshold generation currently in force.
    ///
    /// Bumped whenever `required_signatures` changes, so approvals collected
    /// under a superseded threshold can be told apart from current ones.
    pub(crate) fn threshold_version(env: &Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ThresholdVersion))
            .unwrap_or(0)
    }

    /// Records the threshold generation a proposal's approvals belong to.
    pub(crate) fn set_proposal_approval_version(env: &Env, proposal_id: &String) {
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ProposalApprovalVersion(proposal_id.clone())),
            &Self::threshold_version(env),
        );
    }

    /// True when a proposal's approvals were collected under the threshold that
    /// is in force right now.
    pub(crate) fn proposal_approvals_current(env: &Env, proposal_id: &String) -> bool {
        let recorded: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ProposalApprovalVersion(
                proposal_id.clone(),
            )))
            .unwrap_or(0);
        recorded == Self::threshold_version(env)
    }

    /// Invalidates approvals collected under the previous threshold.
    pub(crate) fn bump_threshold_version(env: &Env) {
        let next = Self::threshold_version(env).saturating_add(1);
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ThresholdVersion), &next);
    }
}
