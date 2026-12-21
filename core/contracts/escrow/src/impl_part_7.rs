//! EscrowContract entry points and helpers, part 7 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Extend an existing escrow's expiry timestamp.
    /// Callable by escrow customer or merchant. Respects renewal configuration if set.
    pub fn extend_escrow_expiry(
        env: Env,
        caller: Address,
        escrow_id: u64,
        new_expiry_timestamp: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "extend_escrow_expiry")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if new_expiry_timestamp <= now {
            return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
        }

        if escrow.expiry_timestamp > 0 && new_expiry_timestamp <= escrow.expiry_timestamp {
            return Err(Error::Escrow(EscrowError::NewExpiryNotAfterCurrent));
        }

        let mut renewal_fee: i128 = 0;
        let mut renewal_count: u32 = 0;

        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, EscrowRenewalConfig>(&DataKey::Dispute(DisputeKey::EscrowRenewalConfig))
        {
            if !config.enabled {
                return Err(Error::Escrow(EscrowError::RenewalDisabled));
            }

            renewal_count = env
                .storage()
                .instance()
                .get(&DataKey::Dispute(DisputeKey::EscrowRenewalCount(escrow_id)))
                .unwrap_or(0);

            if renewal_count >= config.max_renewals {
                return Err(Error::Escrow(EscrowError::MaxRenewalsReached));
            }

            let extension = if escrow.expiry_timestamp > 0 {
                new_expiry_timestamp - escrow.expiry_timestamp
            } else {
                new_expiry_timestamp - now
            };

            if extension < config.min_renewal_period {
                return Err(Error::Escrow(EscrowError::RenewalPeriodTooShort));
            }

            if extension > config.max_renewal_period {
                return Err(Error::Escrow(EscrowError::RenewalPeriodTooLong));
            }

            renewal_fee = fixed_math::mul_div_ceil_or_panic(
                &env,
                escrow.amount,
                config.renewal_fee_bps as i128,
                10_000,
            );
            renewal_count += 1;

            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::EscrowRenewal(escrow_id)),
                &EscrowRenewal {
                    renewal_id: renewal_count as u64,
                    escrow_id,
                    renewed_by: caller.clone(),
                    new_expiry_timestamp,
                    renewal_fee,
                    renewed_at: now,
                    renewal_count,
                },
            );
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::EscrowRenewalCount(escrow_id)),
                &renewal_count,
            );
        }

        escrow.expiry_timestamp = new_expiry_timestamp;
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        EscrowRenewed {
            escrow_id,
            renewed_by: caller,
            new_expiry_timestamp,
            renewal_fee,
            renewal_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Creates template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `owner` - Parameter value.
    /// * `token` - Address of the token contract.
    /// * `amount` - Amount of tokens or funds.
    /// * `release_delay_seconds` - Parameter value.
    /// * `description` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_template(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
    ) -> Result<u64, Error> {
        let mut allowed_tokens = Vec::new(&env);
        allowed_tokens.push_back(token.clone());
        Self::create_template_internal(
            env,
            owner,
            token,
            amount,
            release_delay_seconds,
            description,
            0,
            u64::MAX,
            allowed_tokens,
            0,
        )
    }

    /// Creates a template with explicit hold-period and compliance parameters.
    pub fn create_template_with_policy(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: Vec<Address>,
        require_collateral_bps: u32,
    ) -> Result<u64, Error> {
        Self::create_template_internal(
            env,
            owner,
            token,
            amount,
            release_delay_seconds,
            description,
            min_hold_secs,
            max_hold_secs,
            allowed_tokens,
            require_collateral_bps,
        )
    }

    pub(crate) fn create_template_internal(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: Vec<Address>,
        require_collateral_bps: u32,
    ) -> Result<u64, Error> {
        owner.require_auth();
        Self::require_not_paused(&env, "create_template")?;
        Self::validate_template_parameters(
            release_delay_seconds,
            min_hold_secs,
            max_hold_secs,
            &allowed_tokens,
            &token,
        )?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::TemplateCounter))
            .unwrap_or(0);
        let template_id = counter
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;

        let template = EscrowTemplate {
            template_id,
            owner: owner.clone(),
            token,
            amount,
            release_delay_seconds,
            description,
            created_at: env.ledger().timestamp(),
            active: true,
            version: 1,
            min_hold_secs,
            max_hold_secs,
            allowed_tokens,
            require_collateral_bps,
            superseded_by_template_id: None,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &template,
        );
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::TemplateCounter), &template_id);

        TemplateCreated { template_id, owner }.publish(&env);

        Ok(template_id)
    }

    /// Creates a new immutable version of an existing template.
    pub fn upgrade_escrow_template(
        env: Env,
        creator: Address,
        template_id: u64,
        new_params: EscrowTemplate,
    ) -> Result<u64, Error> {
        creator.require_auth();
        Self::require_not_paused(&env, "upgrade_escrow_template")?;

        let mut previous: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;
        if previous.owner != creator || new_params.owner != creator {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if !previous.active || previous.superseded_by_template_id.is_some() {
            return Err(Error::Escrow(EscrowError::TemplateInactive));
        }
        Self::validate_template_parameters(
            new_params.release_delay_seconds,
            new_params.min_hold_secs,
            new_params.max_hold_secs,
            &new_params.allowed_tokens,
            &new_params.token,
        )?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::TemplateCounter))
            .unwrap_or(0);
        let new_template_id = counter
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;
        let version = previous
            .version
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;

        previous.active = false;
        previous.superseded_by_template_id = Some(new_template_id);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &previous,
        );
        TemplateDeactivated { template_id }.publish(&env);

        let upgraded = EscrowTemplate {
            template_id: new_template_id,
            owner: creator.clone(),
            token: new_params.token,
            amount: new_params.amount,
            release_delay_seconds: new_params.release_delay_seconds,
            description: new_params.description,
            created_at: env.ledger().timestamp(),
            active: true,
            version,
            min_hold_secs: new_params.min_hold_secs,
            max_hold_secs: new_params.max_hold_secs,
            allowed_tokens: new_params.allowed_tokens,
            require_collateral_bps: new_params.require_collateral_bps,
            superseded_by_template_id: None,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(new_template_id)),
            &upgraded,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::TemplateCounter),
            &new_template_id,
        );
        TemplateCreated {
            template_id: new_template_id,
            owner: creator,
        }
        .publish(&env);
        Ok(new_template_id)
    }

    pub(crate) fn validate_template_parameters(
        release_delay_seconds: u64,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: &Vec<Address>,
        token: &Address,
    ) -> Result<(), Error> {
        if min_hold_secs > max_hold_secs
            || allowed_tokens.is_empty()
            || !allowed_tokens.contains(token)
            || release_delay_seconds < min_hold_secs
            || release_delay_seconds > max_hold_secs
        {
            return Err(Error::Escrow(EscrowError::InvalidTemplateParameters));
        }
        Ok(())
    }

    /// Creates escrow from template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow_from_template(
        env: Env,
        customer: Address,
        template_id: u64,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow_from_template")?;

        let template: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;

        if !template.active {
            return Err(Error::Escrow(EscrowError::TemplateInactive));
        }
        Self::validate_template_parameters(
            template.release_delay_seconds,
            template.min_hold_secs,
            template.max_hold_secs,
            &template.allowed_tokens,
            &template.token,
        )?;

        let release_timestamp = env.ledger().timestamp() + template.release_delay_seconds;

        let escrow_id = Self::create_escrow(
            env.clone(),
            customer.clone(),
            template.owner.clone(),
            template.amount,
            template.token.clone(),
            release_timestamp,
            template.min_hold_secs,
            0,
            false,
        )?;

        EscrowCreatedFromTemplate {
            escrow_id,
            template_id,
            customer,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Executes batch release escrows.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(BatchReleaseResult)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn batch_release_escrows(
        env: Env,
        admin: Address,
        request: BatchReleaseRequest,
    ) -> Result<BatchReleaseResult, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "batch_release_escrows")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if request.escrow_ids.len() > 20 {
            return Err(Error::Action(ActionError::BatchReleaseSizeLimitExceeded));
        }

        let mut succeeded = Vec::new(&env);
        let mut failed = Vec::new(&env);
        let mut errors = Vec::new(&env);

        for id in request.escrow_ids.iter() {
            match Self::internal_release_escrow(
                env.clone(),
                admin.clone(),
                id,
                false,
                request.override_recipient.clone(),
            ) {
                Ok(_) => succeeded.push_back(id),
                Err(e) => {
                    failed.push_back(id);
                    errors.push_back(e.to_u32());
                }
            }
        }

        Ok(BatchReleaseResult {
            succeeded,
            failed,
            errors,
        })
    }

    /// Executes deactivate template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `owner` - Parameter value.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn deactivate_template(env: Env, owner: Address, template_id: u64) -> Result<(), Error> {
        owner.require_auth();
        Self::require_not_paused(&env, "deactivate_template")?;

        let mut template: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;
        if template.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        template.active = false;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &template,
        );

        TemplateDeactivated { template_id }.publish(&env);

        Ok(())
    }

    /// Returns template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(EscrowTemplate)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_template(env: Env, template_id: u64) -> Result<EscrowTemplate, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))
    }

    // ── ANALYTICS HELPERS ─────────────────────────────────────────────────

    pub(crate) fn update_customer_analytics<F>(env: &Env, customer: &Address, update_fn: F)
    where
        F: Fn(&mut EscrowAnalytics),
    {
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::CustomerAnalytics(
                customer.clone(),
            )))
            .unwrap_or(EscrowAnalytics::default_value());
        update_fn(&mut analytics);
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::CustomerAnalytics(customer.clone())),
            &analytics,
        );
    }

    pub(crate) fn update_merchant_analytics<F>(env: &Env, merchant: &Address, update_fn: F)
    where
        F: Fn(&mut EscrowAnalytics),
    {
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::MerchantAnalytics(
                merchant.clone(),
            )))
            .unwrap_or(EscrowAnalytics::default_value());
        update_fn(&mut analytics);
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::MerchantAnalytics(merchant.clone())),
            &analytics,
        );
    }

    /// Configure the thresholds used to classify escrow health (admin only).
    ///
    /// `inactivity_seconds` controls when a non-terminal escrow is considered
    /// `Stale`, and `near_expiry_buffer_seconds` controls when one is flagged
    /// `NearExpiry`.
    pub fn set_stale_threshold(
        env: Env,
        admin: Address,
        config: StaleThresholdConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_stale_threshold")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::StaleThresholdConfig), &config);
        Ok(())
    }

    /// Returns the configured stale-threshold config, or `None` if unset.
    pub fn get_stale_threshold(env: Env) -> Option<StaleThresholdConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::StaleThresholdConfig))
    }

    /// Classify the health of a single escrow against the configured thresholds.
    ///
    /// Panics with `EscrowNotFound` if the escrow does not exist, or
    /// `StaleThresholdNotConfigured` if `set_stale_threshold` was never called.
    pub fn get_escrow_health(env: Env, escrow_id: u64) -> EscrowHealthReport {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            panic_with_error!(&env, Error::Escrow(EscrowError::NotFound));
        }
        let config = Self::require_stale_threshold(&env);
        let escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        let seconds_until_expiry: Option<i64> = if escrow.expiry_timestamp == 0 {
            None
        } else {
            Some(escrow.expiry_timestamp as i64 - now as i64)
        };

        EscrowHealthReport {
            escrow_id,
            health: Self::classify_health(&escrow, now, &config),
            seconds_until_expiry,
            last_activity: escrow.last_activity_at,
        }
    }

    /// Returns at most `limit` IDs of escrows currently classified as `Stale`.
    ///
    /// Panics with `StaleThresholdNotConfigured` if thresholds are not set.
    pub fn get_stale_escrows(env: Env, limit: u32) -> Vec<u64> {
        let config = Self::require_stale_threshold(&env);
        let now = env.ledger().timestamp();
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);

        let mut result = Vec::new(&env);
        let mut id: u64 = 1;
        while id <= counter && (result.len() as u32) < limit {
            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(id)))
            {
                if Self::classify_health(&escrow, now, &config) == EscrowHealth::Stale {
                    result.push_back(id);
                }
            }
            id += 1;
        }
        result
    }

    pub(crate) fn require_stale_threshold(env: &Env) -> StaleThresholdConfig {
        match env
            .storage()
            .instance()
            .get::<DataKey, StaleThresholdConfig>(&DataKey::Config(ConfigKey::StaleThresholdConfig))
        {
            Some(config) => config,
            None => panic_with_error!(env, Error::Action(ActionError::StaleThresholdNotConfigured)),
        }
    }

    /// Flags a stale or expired un-disputed escrow as dormant and starts the keeper grace window.
    ///
    /// The escrow must be in `Locked` status, must classify as `Stale` or `Expired` (not
    /// `Disputed`), and the stale-threshold config must have `keeper_bounty_bps > 0`.
    /// Transitions the escrow to `DormantNoticePeriod` and emits `StaleEscrowFlagged`.
    ///
    /// Any buyer/seller activity on the escrow during the grace window (e.g. calling
    /// `dispute_escrow`, `release_escrow`, or `refund_expired_escrow`) resets the
    /// escrow back to `Locked` and cancels the dormant settlement timer.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - ID of the target escrow.
    /// * `keeper`    - Address of the keeper initiating the poke; must sign.
    ///
    /// # Errors
    /// * `StaleThresholdNotConfigured` \u2013 threshold config not set.
    /// * `KeeperBountyDisabled`        \u2013 `keeper_bounty_bps == 0`.
    /// * `EscrowError::NotFound`       \u2013 escrow does not exist.
    /// * `EscrowError::InvalidStatus`  \u2013 escrow is disputed, already dormant, or terminal.
    /// * `ActionError::NotReady`       \u2013 escrow is still `Healthy` or `NearExpiry`.
    pub fn poke_stale_escrow(env: Env, escrow_id: u64, keeper: Address) -> Result<(), Error> {
        keeper.require_auth();
        Self::require_not_paused(&env, "poke_stale_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::require_stale_threshold(&env);

        if config.keeper_bounty_bps == 0 {
            return Err(Error::Action(ActionError::KeeperBountyDisabled));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        // Only Locked escrows qualify; terminal and already-dormant ones do not.
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Health must be Stale or Expired; Disputed, Healthy, NearExpiry do not qualify.
        let health = Self::classify_health(&escrow, now, &config);
        match health {
            EscrowHealth::Stale | EscrowHealth::Expired => {}
            EscrowHealth::Disputed => return Err(Error::Escrow(EscrowError::InvalidStatus)),
            _ => return Err(Error::Action(ActionError::NotReady)),
        }

        // Transition to DormantNoticePeriod.
        escrow.status = EscrowStatus::DormantNoticePeriod;
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let dormant_deadline = now + config.dormant_grace_notice_secs;

        // Store the per-escrow dormant record for use by settle_dormant_escrow.
        let record = DormantSettlementRecord {
            keeper: keeper.clone(),
            dormant_deadline,
            flagged_at: now,
        };
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::DormantSettlement(escrow_id)),
            &record,
        );

        StaleEscrowFlagged {
            escrow_id,
            keeper,
            dormant_deadline,
            flagged_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Settles a dormant escrow after the grace notice period has elapsed and pays the keeper bounty.
    ///
    /// Can only be called once `dormant_grace_notice_secs` have passed since `poke_stale_escrow`.
    /// The bounty is deducted strictly from the protocol fee share on this escrow (bounded by
    /// `max_keeper_bounty_cap`) so that buyer/seller principal is always 100% intact. The
    /// remainder is distributed according to `auto_resolve_in_favor_of`.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - ID of the target escrow.
    /// * `keeper`    - Keeper address that receives the bounty; must sign.
    ///
    /// # Returns
    /// The bounty amount paid to the keeper on success.
    ///
    /// # Errors
    /// * `StaleThresholdNotConfigured`  \u2013 threshold config not set.
    /// * `KeeperBountyDisabled`         \u2013 `keeper_bounty_bps == 0`.
    /// * `EscrowError::NotFound`        \u2013 escrow does not exist.
    /// * `NotInDormantNoticePeriod`     \u2013 escrow is not in `DormantNoticePeriod`.
    /// * `DormantGraceNotElapsed`       \u2013 grace window has not yet elapsed.
    pub fn settle_dormant_escrow(env: Env, escrow_id: u64, keeper: Address) -> Result<i128, Error> {
        keeper.require_auth();
        Self::require_not_paused(&env, "settle_dormant_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::require_stale_threshold(&env);

        if config.keeper_bounty_bps == 0 {
            return Err(Error::Action(ActionError::KeeperBountyDisabled));
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        // Must be in the dormant notice period.
        if escrow.status != EscrowStatus::DormantNoticePeriod {
            return Err(Error::Action(ActionError::NotInDormantNoticePeriod));
        }

        // Load the dormant settlement record.
        let record: DormantSettlementRecord = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)))
            .unwrap_or(DormantSettlementRecord {
                keeper: keeper.clone(),
                dormant_deadline: now,
                flagged_at: now,
            });

        // Grace period must have elapsed.
        if now < record.dormant_deadline {
            return Err(Error::Action(ActionError::DormantGraceNotElapsed));
        }

        // --- Bounty calculation ---
        // Bounty is sourced from the protocol-fee share only, never from principal.
        // fee_amount  = escrow.amount * fee_bps / 10000
        // bounty_raw  = escrow.amount * keeper_bounty_bps / 10000
        // bounty      = min(bounty_raw, fee_amount, max_keeper_bounty_cap if > 0)
        let fee_amount = (escrow.amount * escrow.fee_bps) / 10_000_i128;
        let bounty_raw = (escrow.amount * config.keeper_bounty_bps as i128) / 10_000_i128;

        // Clamp bounty to available fee portion so principal is untouched.
        let mut keeper_bounty = if bounty_raw > fee_amount {
            fee_amount
        } else {
            bounty_raw
        };

        // Apply the hard cap when set (cap > 0).
        if config.max_keeper_bounty_cap > 0 && keeper_bounty > config.max_keeper_bounty_cap {
            keeper_bounty = config.max_keeper_bounty_cap;
        }

        let residual_fee = fee_amount - keeper_bounty;
        // Buyer/seller principal is escrow.amount - fee_amount; always untouched.
        let principal = escrow.amount - fee_amount;

        // --- CEI: mark resolved before any transfer ---
        let mut settled_escrow = escrow.clone();
        settled_escrow.status = EscrowStatus::Resolved;
        settled_escrow.last_activity_at = now;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(escrow_id)),
            &settled_escrow,
        );

        // Clean up the dormant record.
        env.storage()
            .instance()
            .remove(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)));

        // Accumulate residual fee to protocol if fee recipient is this contract.
        let fee_config = Self::get_escrow_fee_config(env.clone());
        if residual_fee > 0 && fee_config.fee_recipient == env.current_contract_address() {
            let mut acc: i128 = env
                .storage()
                .instance()
                .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                    escrow.token.clone(),
                )))
                .unwrap_or(0);
            acc += residual_fee;
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::AccumulatedFees(escrow.token.clone())),
                &acc,
            );
        }

        // --- Transfers ---
        // 1. Pay keeper bounty.
        if keeper_bounty > 0 {
            Self::transfer_if_token_contract(&env, &escrow.token, &keeper, keeper_bounty)?;
        }

        // 2. Distribute principal per AutoResolveFavor (principal is always 100% intact).
        let favor = escrow.auto_resolve_in_favor_of.clone();
        match &favor {
            AutoResolveFavor::Customer => {
                if principal > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.customer,
                        principal,
                    )?;
                }
            }
            AutoResolveFavor::Merchant => {
                if principal > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.merchant,
                        principal,
                    )?;
                }
            }
            AutoResolveFavor::SplitEqual => {
                let half = principal / 2;
                let remainder = principal - half;
                if half > 0 {
                    Self::transfer_if_token_contract(&env, &escrow.token, &escrow.customer, half)?;
                }
                if remainder > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.merchant,
                        remainder,
                    )?;
                }
            }
        }

        DormantEscrowSettled {
            escrow_id,
            keeper,
            keeper_bounty,
            settled_at: now,
            favor,
        }
        .publish(&env);

        Ok(keeper_bounty)
    }

    /// Resets a `DormantNoticePeriod` escrow back to `Locked` when a buyer or seller
    /// performs any activity during the grace window, cancelling the pending settlement.
    pub(crate) fn cancel_dormant_notice(env: &Env, escrow_id: u64) {
        if let Some(mut escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            if escrow.status == EscrowStatus::DormantNoticePeriod {
                escrow.status = EscrowStatus::Locked;
                escrow.last_activity_at = env.ledger().timestamp();
                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                env.storage()
                    .instance()
                    .remove(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)));
            }
        }
    }

    /// Sets the minimum escrow deposit amount enforced on escrow creation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `min_amount` - Minimum deposit amount (must be positive).
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_min_escrow_amount(env: Env, admin: Address, min_amount: i128) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_min_escrow_amount")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if min_amount < 0 {
            return Err(Error::Escrow(EscrowError::DepositBelowMinimum));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::MinEscrowAmount), &min_amount);
        Ok(())
    }

    /// Returns the configured minimum escrow deposit amount (0 if unset).
    pub fn get_min_escrow_amount(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinEscrowAmount))
            .unwrap_or(0)
    }

    pub(crate) fn require_min_escrow_amount(env: &Env, amount: i128) -> Result<(), Error> {
        let min_amount: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinEscrowAmount))
            .unwrap_or(0);
        if amount < min_amount {
            return Err(Error::Escrow(EscrowError::DepositBelowMinimum));
        }
        Ok(())
    }

    /// Pure classification of an escrow's health given the current time and config.
    ///
    /// Precedence: Disputed > Expired > NearExpiry > Stale > Healthy.
    pub(crate) fn classify_health(escrow: &Escrow, now: u64, config: &StaleThresholdConfig) -> EscrowHealth {
        if escrow.status == EscrowStatus::Disputed {
            return EscrowHealth::Disputed;
        }
        if escrow.expiry_timestamp != 0 && now >= escrow.expiry_timestamp {
            return EscrowHealth::Expired;
        }
        if escrow.expiry_timestamp != 0
            && escrow.expiry_timestamp - now <= config.near_expiry_buffer_seconds
        {
            return EscrowHealth::NearExpiry;
        }
        if now >= escrow.last_activity_at
            && now - escrow.last_activity_at >= config.inactivity_seconds
        {
            return EscrowHealth::Stale;
        }
        EscrowHealth::Healthy
    }

    pub(crate) fn effective_sub_account_fee_bps(sub: &EscrowSubAccount, parent_fee_bps: i128) -> i128 {
        sub.fee_bps_override.unwrap_or(parent_fee_bps)
    }

    /// Sum of every amount carved out into a child sub-account milestone
    /// ledger, pending or already completed.
    ///
    /// Each milestone keeps its own `SubAccount(escrow_id, sub_id)` balance
    /// entry; the parent escrow never owns those funds.
    pub(crate) fn sub_account_allocated_total(env: &Env, escrow_id: u64) -> i128 {
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut total: i128 = 0;
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                total += sub.amount;
            }
        }
        total
    }

    /// Amount of a parent escrow that a parent-level settlement may pay out.
    ///
    /// Completed child milestones have already left the contract and pending
    /// ones stay reserved for their own `release_sub_account` call, so a
    /// parent liquidation can only ever touch the escrow total minus every
    /// sub-account allocation. This keeps child milestone ledgers isolated:
    /// a parent liquidation can never drain or re-liquidate them.
    pub(crate) fn parent_liquidatable_amount(env: &Env, escrow: &Escrow) -> i128 {
        escrow
            .amount
            .saturating_sub(Self::sub_account_allocated_total(env, escrow.id))
    }

    /// Creates sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `label_hash` - Parameter value.
    /// * `amount` - Amount of tokens or funds.
    /// * `fee_bps_override` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_sub_account(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        label_hash: BytesN<32>,
        amount: i128,
        fee_bps_override: Option<i128>,
    ) -> Result<u64, Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "create_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut allocated: i128 = 0;
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                allocated += sub.amount;
            }
        }

        if allocated + amount > escrow.amount {
            return Err(Error::Escrow(EscrowError::SubAccountFundingExceedsEscrow));
        }

        let sub_id = sub_count + 1;
        let sub = EscrowSubAccount {
            escrow_id,
            sub_id,
            label_hash,
            amount,
            released: false,
            release_condition: None,
            fee_bps_override,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)),
            &sub_id,
        );

        Ok(sub_id)
    }

    /// Sets sub account fee overrIDe.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    /// * `fee_bps_override` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_sub_account_fee_override(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        sub_id: u64,
        fee_bps_override: Option<i128>,
    ) -> Result<(), Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "set_sub_account_fee_override")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if merchant != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        if sub.released {
            return Err(Error::Escrow(EscrowError::SubAccountAlreadyReleased));
        }

        sub.fee_bps_override = fee_bps_override;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        Ok(())
    }

    /// Executes fund sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `funder` - Parameter value.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn fund_sub_account(
        env: Env,
        funder: Address,
        escrow_id: u64,
        sub_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        funder.require_auth();
        Self::require_not_paused(&env, "fund_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut allocated: i128 = 0;
        for id in 1..=sub_count {
            if id == sub_id {
                continue;
            }
            if let Some(s) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, id,
                    )))
            {
                allocated += s.amount;
            }
        }

        if allocated + sub.amount + amount > escrow.amount {
            return Err(Error::Escrow(EscrowError::SubAccountFundingExceedsEscrow));
        }

        sub.amount += amount;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        Ok(())
    }

    /// Releases sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_sub_account(
        env: Env,
        admin: Address,
        escrow_id: u64,
        sub_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        if sub.released {
            return Err(Error::Escrow(EscrowError::SubAccountAlreadyReleased));
        }

        let fee_bps = Self::effective_sub_account_fee_bps(&sub, escrow.fee_bps);
        let fee_amount = fixed_math::mul_div_ceil_or_panic(&env, sub.amount, fee_bps, 10000);
        let merchant_amount = sub.amount - fee_amount;

        // CEI: mark the sub-account released before any transfer so it cannot
        // be paid out twice.
        sub.released = true;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        if fee_amount > 0 {
            let fee_config = Self::get_escrow_fee_config(env.clone());
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &fee_config.fee_recipient,
                fee_amount,
            )?;
        }

        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            merchant_amount,
        )?;

        Ok(())
    }

    /// Returns sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_sub_account(env: Env, escrow_id: u64, sub_id: u64) -> Option<EscrowSubAccount> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
    }

    /// Executes list sub accounts.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Vec<EscrowSubAccount> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn list_sub_accounts(env: Env, escrow_id: u64) -> Vec<EscrowSubAccount> {
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut result = Vec::new(&env);
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                result.push_back(sub);
            }
        }
        result
    }

    /// Executes configure escrow swap.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `target_token` - Parameter value.
    /// * `min_output` - Parameter value.
    /// * `oracle` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn configure_escrow_swap(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        target_token: Address,
        min_output: i128,
        oracle: Address,
    ) -> Result<(), Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "configure_escrow_swap")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config = Self::get_multisig_config(env.clone());
        if escrow.merchant != merchant && !config.admins.contains(&merchant) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // MEV sandwich-attack mitigation: snapshot the oracle rate at
        // configure time and store it as `locked_rate`.  execute_escrow_swap
        // will use this locked rate rather than re-fetching the live oracle
        // price, so an attacker who manipulates the oracle between configure
        // and execute cannot exploit the caller's slippage tolerance.
        let locked_rate: i128 =
            env.invoke_contract(&oracle, &Symbol::new(&env, "get_rate"), Vec::new(&env));

        let swap_config = EscrowSwapConfig {
            escrow_id,
            source_token: escrow.token.clone(),
            target_token,
            min_output_amount: min_output,
            oracle,
            executed: false,
            locked_rate,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)),
            &swap_config,
        );

        Ok(())
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_escrow_swap(env: Env, caller: Address, escrow_id: u64) -> Result<i128, Error> {
        // Authenticate the caller to follow standard signature verification pattern.
        caller.require_auth();
        Self::require_not_paused(&env, "execute_escrow_swap")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config = Self::get_multisig_config(env.clone());
        if escrow.merchant != caller && !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut swap_config: EscrowSwapConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)))
            .ok_or(Error::Action(ActionError::SwapConfigNotFound))?;

        if swap_config.executed {
            return Err(Error::Action(ActionError::SwapAlreadyExecuted));
        }

        // Staleness check: oracle must expose `get_updated_at` returning the
        // ledger timestamp (u64) of its last price update. Reject rates
        // older than MAX_ORACLE_AGE_SECS to guard against stale prices.
        const MAX_ORACLE_AGE_SECS: u64 = 300;
        let updated_at: u64 = env.invoke_contract(
            &swap_config.oracle,
            &Symbol::new(&env, "get_updated_at"),
            Vec::new(&env),
        );
        let now = env.ledger().timestamp();
        if now.saturating_sub(updated_at) > MAX_ORACLE_AGE_SECS {
            return Err(Error::Action(ActionError::StaleOraclePrice));
        }

        // MEV sandwich-attack mitigation: use the rate locked at configure
        // time rather than re-fetching the live oracle rate here. An attacker
        // who manipulates the oracle between configure and execute cannot widen
        // the effective slippage window beyond what the caller intended.
        let rate = swap_config.locked_rate;

        // Output amount scaled by Stellar/Soroban standard 1e7 fixed-point rate representation.
        let output_amount = (escrow.amount * rate) / 10_000_000;

        // Slippage protection: caller-configured min_output_amount acts as
        // the min_amount_out guard against excessive slippage.
        if output_amount < swap_config.min_output_amount {
            return Err(Error::Action(ActionError::SwapOutputBelowMinimum));
        }

        // Update escrow state (token swap is modeled as metadata update, which automatically redirects settlement)
        escrow.token = swap_config.target_token.clone();
        escrow.amount = output_amount;
        escrow.last_activity_at = env.ledger().timestamp();
        swap_config.executed = true;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)),
            &swap_config,
        );

        Ok(output_amount)
    }

    /// Returns swap config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_swap_config(env: Env, escrow_id: u64) -> Option<EscrowSwapConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)))
    }

    /// Creates child escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `parent_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_child_escrow(
        env: Env,
        admin: Address,
        parent_id: u64,
        amount: i128,
        token: Address,
        customer: Address,
        merchant: Address,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "create_child_escrow")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Verify parent escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(parent_id)))
        {
            return Err(Error::Escrow(EscrowError::ParentEscrowNotFound));
        }

        // Get or initialize parent hierarchy node to find parent's depth
        let mut parent_node = env
            .storage()
            .instance()
            .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(parent_id)))
            .unwrap_or(EscrowHierarchyNode {
                escrow_id: parent_id,
                parent_id: None,
                children: Vec::new(&env),
                depth: 0, // Root depth is 0
                contingency_reserve: 0,
                max_child_overdraft_bps: 0,
            });

        if parent_node.depth + 1 > 3 {
            return Err(Error::Escrow(EscrowError::MaxHierarchyDepth));
        }

        let child_depth = parent_node.depth + 1;

        let parent_escrow = Self::get_escrow(&env, parent_id);
        let child_id = Self::internal_create_escrow(
            env.clone(),
            customer,
            merchant,
            amount,
            token,
            parent_escrow.release_timestamp,
            // The child inherits whatever is left of the parent's hold period.
            parent_escrow
                .hold_period_until
                .saturating_sub(env.ledger().timestamp()),
            parent_escrow.expiry_timestamp,
            parent_escrow.auto_refund_on_expiry,
            None,
        )?;

        // Update parent children list
        parent_node.children.push_back(child_id);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Hierarchy(parent_id)),
            &parent_node,
        );

        // Store child hierarchy node
        let child_node = EscrowHierarchyNode {
            escrow_id: child_id,
            parent_id: Some(parent_id),
            children: Vec::new(&env),
            depth: child_depth,
            contingency_reserve: 0,
            max_child_overdraft_bps: 0,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Hierarchy(child_id)),
            &child_node,
        );

        Ok(child_id)
    }

    /// Returns escrow hierarchy.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `root_id` - Parameter value.
    ///
    /// # Returns
    /// The requested Vec<EscrowHierarchyNode> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_hierarchy(env: Env, root_id: u64) -> Vec<EscrowHierarchyNode> {
        let mut result = Vec::new(&env);
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(root_id)))
        {
            return result;
        }

        let mut queue = Vec::new(&env);
        queue.push_back(root_id);

        let mut index = 0;
        while index < queue.len() {
            let current_id = queue.get(index).unwrap();
            index += 1;

            let node = env
                .storage()
                .instance()
                .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(
                    current_id,
                )))
                .unwrap_or(EscrowHierarchyNode {
                    escrow_id: current_id,
                    parent_id: None,
                    children: Vec::new(&env),
                    depth: 0,
                    contingency_reserve: 0,
                    max_child_overdraft_bps: 0,
                });

            result.push_back(node.clone());

            for child_id in node.children.iter() {
                queue.push_back(child_id);
            }
        }
        result
    }

    /// Issue #289: Proportional performance collateral release as milestones settle.
    pub fn release_proportional_collateral(
        env: Env,
        escrow_id: u64,
        seller: Address,
    ) -> Result<i128, Error> {
        seller.require_auth();

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.merchant != seller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status == EscrowStatus::Disputed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let amount_released = 0_i128;
        (CollateralReleasedProportional {
            escrow_id,
            seller,
            amount_released,
        })
        .publish(&env);

        Ok(amount_released)
    }

    /// Executes can parent release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `parent_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn can_parent_release(env: Env, parent_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(parent_id)))
        {
            return false;
        }

        let mut queue = Vec::new(&env);
        queue.push_back(parent_id);

        let mut index = 0;
        while index < queue.len() {
            let current_id = queue.get(index).unwrap();
            index += 1;

            if let Some(node) = env
                .storage()
                .instance()
                .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(
                    current_id,
                )))
            {
                for child_id in node.children.iter() {
                    // Check if child is resolved
                    if !Self::is_escrow_resolved(&env, child_id) {
                        return false;
                    }
                    queue.push_back(child_id);
                }
            }
        }
        true
    }

    pub(crate) fn is_escrow_resolved(env: &Env, escrow_id: u64) -> bool {
        if let Some(escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            match escrow.status {
                EscrowStatus::Released | EscrowStatus::Resolved | EscrowStatus::Cancelled => true,
                _ => false,
            }
        } else {
            true
        }
    }

    pub(crate) fn is_zero_address(env: &Env, address: &Address) -> bool {
        let xdr = address.to_xdr(env);
        if xdr.get(0).unwrap() == 0 && xdr.get(4).unwrap() == 0 {
            for i in 0..32 {
                if xdr.get(12 + (i as u32)).unwrap() != 0 {
                    return false;
                }
            }
            return true;
        }
        false
    }

    pub(crate) fn enqueue_escalation(env: &Env, escrow_id: u64, deadline: u64) {
        Self::dequeue_escalation(env, escrow_id);

        let mut ids: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
            .unwrap_or(Vec::new(env));
        ids.push_back(escrow_id);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
            &ids,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)),
            &deadline,
        );
        Self::insert_escalation_queue_index(env, deadline);
    }

    pub(crate) fn dequeue_escalation(env: &Env, escrow_id: u64) {
        let deadline: Option<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)));
        let Some(deadline) = deadline else {
            return;
        };

        if let Some(ids) = env
            .storage()
            .instance()
            .get::<DataKey, Vec<u64>>(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
        {
            let mut remaining = Vec::new(env);
            for id in ids.iter() {
                if id != escrow_id {
                    remaining.push_back(id);
                }
            }
            if remaining.is_empty() {
                env.storage()
                    .instance()
                    .remove(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)));
                Self::remove_escalation_queue_index(env, deadline);
            } else {
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
                    &remaining,
                );
            }
        }

        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)));
    }

    pub(crate) fn insert_escalation_queue_index(env: &Env, deadline: u64) {
        let mut index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(env));

        for d in index.iter() {
            if d == deadline {
                return;
            }
        }

        let mut inserted = false;
        let mut new_index = Vec::new(env);
        for d in index.iter() {
            if !inserted && d > deadline {
                new_index.push_back(deadline);
                inserted = true;
            }
            new_index.push_back(d);
        }
        if !inserted {
            new_index.push_back(deadline);
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &new_index,
        );
    }

    pub(crate) fn remove_escalation_queue_index(env: &Env, deadline: u64) {
        let index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(env));

        let mut new_index = Vec::new(env);
        for d in index.iter() {
            if d != deadline {
                new_index.push_back(d);
            }
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &new_index,
        );
    }

    pub(crate) fn validate_release_multisig_threshold(
        threshold: u32,
        signers: &Vec<Address>,
    ) -> Result<(), Error> {
        if threshold == 0 || threshold > signers.len() as u32 {
            return Err(Error::Escrow(EscrowError::InvalidThreshold));
        }
        Ok(())
    }

    pub(crate) fn validate_bps(bps: u32) -> Result<(), Error> {
        if bps < 1 || bps > 10000 {
            return Err(Error::Basic(BasicError::InvalidBps));
        };

        Ok(())
    }
}
