//! RefundContract entry points and helpers, part 3 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    /// Get the protocol fees accumulated (and held by this contract) in `token`.
    pub fn get_accumulated_protocol_fees(env: Env, token: Address) -> i128 {
        env.storage()
            .instance()
            .get(&ConfigKey::AccumulatedFees(token))
            .unwrap_or(0)
    }

    /// Withdraw all accumulated protocol fees in `token` to `recipient`.
    ///
    /// # Returns
    /// The amount withdrawn.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InsufficientTreasuryFees` if nothing has accumulated.
    pub fn withdraw_protocol_fees(
        env: Env,
        admin: Address,
        token: Address,
        recipient: Address,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        let key = ConfigKey::AccumulatedFees(token.clone());
        let accumulated: i128 = env.storage().instance().get(&key).unwrap_or(0);
        if accumulated <= 0 {
            return Err(Error::Core(CoreError::InsufficientTreasuryFees));
        }
        env.storage().instance().set(&key, &0i128);
        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &recipient,
            &accumulated,
        );
        Ok(accumulated)
    }

    /// Sweep every accumulated protocol fee in `token` to `recipient`.
    ///
    /// Same as [`withdraw_protocol_fees`](Self::withdraw_protocol_fees),
    /// except that nothing accumulated is not an error: it returns `0` and
    /// transfers nothing, so a caller harvesting several contracts can skip an
    /// empty one without reverting the rest.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    pub fn sweep_protocol_fees(
        env: Env,
        admin: Address,
        token: Address,
        recipient: Address,
    ) -> Result<i128, Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        let key = ConfigKey::AccumulatedFees(token.clone());
        let accumulated: i128 = env.storage().instance().get(&key).unwrap_or(0);
        if accumulated <= 0 {
            return Ok(0);
        }
        env.storage().instance().set(&key, &0i128);
        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &recipient,
            &accumulated,
        );
        Ok(accumulated)
    }

    pub(crate) fn mark_arbitration_award(env: &Env, refund_id: u64) {
        env.storage()
            .instance()
            .set(&ConfigKey::ArbitrationAward(refund_id), &true);
    }

    /// If `refund_id` was awarded by arbitration, deduct the protocol fee
    /// from `payout`, credit it to `ConfigKey::AccumulatedFees(token)` (the
    /// tokens stay in the contract), and return the net payout.
    pub(crate) fn deduct_arbitration_protocol_fee(
        env: &Env,
        refund_id: u64,
        payout: i128,
        token: &Address,
    ) -> i128 {
        let award_key = ConfigKey::ArbitrationAward(refund_id);
        if !env.storage().instance().has(&award_key) || payout <= 0 {
            return payout;
        }
        // One-shot: an award is paid out once.
        env.storage().instance().remove(&award_key);

        let fee_bps = Self::get_arbitration_protocol_fee(env.clone()) as i128;
        let fee = fixed_math::mul_div_ceil_or_panic(env, payout, fee_bps, 10_000);
        if fee <= 0 {
            return payout;
        }
        let allocated = Self::allocate_protection_fee(env, token, fee);
        let fees_key = ConfigKey::AccumulatedFees(token.clone());
        let accumulated: i128 = env.storage().instance().get(&fees_key).unwrap_or(0);
        env.storage()
            .instance()
            .set(&fees_key, &accumulated.saturating_add(fee - allocated));

        let net_award = payout - fee;
        ProtocolFeeCollected {
            refund_id,
            token: token.clone(),
            fee_amount: fee,
            net_award,
        }
        .publish(env);
        net_award
    }

    /// Get the accumulated treasury fees from arbitration cases
    pub fn get_accumulated_arbitration_fees(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&ArbitrationKey::AccumulatedTreasuryFees)
            .unwrap_or(0)
    }

    /// Splits a gross refund into the amount paid to the customer and the fees
    /// retained by the protocol. Issue #71.
    ///
    /// This is a pure function of its two arguments, so the exact same math can
    /// be reproduced off-chain to show a customer their payout before they sign.
    /// The processing/network split uses
    /// [`DEFAULT_NETWORK_FEE_SHARE_BPS`]; `set_refund_fee_config` can override it
    /// per deployment.
    ///
    /// # Arguments
    /// * `gross_amount` - the refund amount before any fee deduction.
    /// * `fee_bps` - total fee rate in basis points (1% == 100). Values above
    ///   10_000 are treated as 10_000 so `net_amount` can never go negative.
    ///
    /// # Returns
    /// A [`NetRefund`] whose fields always reconcile:
    /// `net_amount + total_fee == gross_amount` and
    /// `processing_fee + network_fee == total_fee`.
    pub fn calculate_net_refund(gross_amount: i128, fee_bps: u32) -> NetRefund {
        Self::split_net_refund(gross_amount, fee_bps, DEFAULT_NETWORK_FEE_SHARE_BPS)
    }

    /// Shared arithmetic behind [`calculate_net_refund`](Self::calculate_net_refund).
    ///
    /// `network_share_bps` is clamped to `10_000`. The network fee is computed
    /// first and processing takes the remainder, so the two components always sum
    /// back to the total instead of drifting apart by a rounding unit.
    pub(crate) fn split_net_refund(gross_amount: i128, fee_bps: u32, network_share_bps: u32) -> NetRefund {
        let capped_bps = fee_bps.min(10_000);
        let capped_share = network_share_bps.min(10_000);

        // Nothing to refund: report the gross amount for transparency but charge
        // no fee, so a malformed amount can never produce a negative payout.
        if gross_amount <= 0 {
            return NetRefund {
                gross_amount,
                fee_bps: capped_bps,
                total_fee: 0,
                processing_fee: 0,
                network_fee: 0,
                net_amount: 0,
                network_fee_share_bps: capped_share,
            };
        }

        let total_fee = gross_amount.saturating_mul(capped_bps as i128) / 10_000;
        let network_fee = total_fee.saturating_mul(capped_share as i128) / 10_000;
        let processing_fee = total_fee - network_fee;
        let net_amount = gross_amount - total_fee;

        NetRefund {
            gross_amount,
            fee_bps: capped_bps,
            total_fee,
            processing_fee,
            network_fee,
            net_amount,
            network_fee_share_bps: capped_share,
        }
    }

    /// Stores the refund fee configuration. Issue #71.
    ///
    /// # Arguments
    /// * `admin` - the contract admin (must be authorized).
    /// * `config` - the fee configuration to store.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the stored admin, and
    /// `InvalidFeeConfig` if `fee_bps > 10_000` or
    /// `network_fee_share_bps > 10_000`.
    pub fn set_refund_fee_config(
        env: Env,
        admin: Address,
        config: RefundFeeConfig,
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
        if config.fee_bps > 10_000 || config.network_fee_share_bps > 10_000 {
            return Err(Error::Core(CoreError::InvalidFeeConfig));
        }
        if config.min_fee < 0 || config.max_fee < 0 {
            return Err(Error::Core(CoreError::InvalidFeeConfig));
        }
        if config.max_fee > 0 && config.min_fee > config.max_fee {
            return Err(Error::Core(CoreError::InvalidFeeConfig));
        }

        env.storage()
            .instance()
            .set(&SystemKey::RefundFeeConfig, &config);

        (RefundFeeConfigUpdated {
            fee_bps: config.fee_bps,
            min_fee: config.min_fee,
            max_fee: config.max_fee,
            network_fee_share_bps: config.network_fee_share_bps,
            updated_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Returns the stored refund fee configuration, if any. Issue #71.
    pub fn get_refund_fee_config(env: Env) -> Option<RefundFeeConfig> {
        env.storage().instance().get(&SystemKey::RefundFeeConfig)
    }

    /// Computes the net refund for `gross_amount` using the stored configuration.
    ///
    /// Returns the gross amount untouched when no configuration exists or the
    /// configuration is inactive. Issue #71.
    pub fn preview_net_refund(env: Env, gross_amount: i128) -> NetRefund {
        let config: RefundFeeConfig = match env
            .storage()
            .instance()
            .get::<SystemKey, RefundFeeConfig>(&SystemKey::RefundFeeConfig)
        {
            Some(c) if c.active => c,
            _ => {
                return Self::split_net_refund(gross_amount, 0, DEFAULT_NETWORK_FEE_SHARE_BPS);
            }
        };
        let mut split =
            Self::split_net_refund(gross_amount, config.fee_bps, config.network_fee_share_bps);
        if split.total_fee > 0 {
            // `min_fee` / `max_fee` bound the *total*, so clamp first and then
            // re-derive the split so the breakdown still reconciles. A bound of
            // `0` means "unset", matching `set_refund_fee_config` validation.
            let mut clamped = split.total_fee;
            if config.min_fee > 0 {
                clamped = clamped.max(config.min_fee);
            }
            if config.max_fee > 0 {
                clamped = clamped.min(config.max_fee);
            }
            if clamped != split.total_fee {
                split = Self::split_net_refund(split.gross_amount, 0, config.network_fee_share_bps);
                split.fee_bps = config.fee_bps;
                split.total_fee = clamped;
                split.network_fee =
                    clamped.saturating_mul(config.network_fee_share_bps as i128) / 10_000;
                split.processing_fee = clamped - split.network_fee;
                split.net_amount = split.gross_amount - clamped;
            }
        }
        split
    }

    /// Applies the configured fee to a refund payout, transferring the fee to the
    /// treasury and returning the reconciled breakdown. Issue #71.
    ///
    /// # Returns
    /// A [`NetRefund`] whose `net_amount` is what the customer receives. When no
    /// configuration exists or it is inactive, `total_fee` is `0` and
    /// `net_amount == amount`.
    pub(crate) fn deduct_refund_fee(
        env: &Env,
        refund_id: u64,
        amount: i128,
        token: &Address,
    ) -> Result<NetRefund, Error> {
        let config: RefundFeeConfig =
            match env.storage().instance().get(&SystemKey::RefundFeeConfig) {
                Some(c) => c,
                None => {
                    return Ok(Self::split_net_refund(
                        amount,
                        0,
                        DEFAULT_NETWORK_FEE_SHARE_BPS,
                    ));
                }
            };
        if !config.active {
            return Ok(Self::split_net_refund(
                amount,
                0,
                DEFAULT_NETWORK_FEE_SHARE_BPS,
            ));
        }

        let split = Self::preview_net_refund(env.clone(), amount);
        if split.total_fee > 0 {
            // Issue #71: the fee is taken in `token` when the treasury is
            // configured to collect in the same asset, otherwise in
            // `config.fee_token`. Falling back keeps the previous behaviour for
            // configs that never set `fee_token`.
            let fee_token = if config.fee_token == *token {
                token.clone()
            } else {
                config.fee_token.clone()
            };
            if fee_token != *token && Self::unreserved_refund_balance(env, &fee_token) < split.total_fee {
                return Err(Error::Ext(ExtError::RefundInsolvent));
            }
            token::Client::new(env, &fee_token).transfer(
                &env.current_contract_address(),
                &config.treasury,
                &split.total_fee,
            );
            let accumulated: i128 = env
                .storage()
                .instance()
                .get(&SystemKey::AccumulatedRefundFees)
                .unwrap_or(0);
            env.storage().instance().set(
                &SystemKey::AccumulatedRefundFees,
                &accumulated.saturating_add(split.total_fee),
            );
            (RefundFeeDeducted {
                refund_id,
                fee_amount: split.total_fee,
                net_refund_amount: split.net_amount,
                processing_fee: split.processing_fee,
                network_fee: split.network_fee,
                treasury: config.treasury,
            })
            .publish(env);
        }
        Ok(split)
    }

    pub fn withdraw_treasury_fees(env: Env, admin: Address) -> Result<i128, Error> {
        admin.require_auth();

        let stored_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&ArbitrationKey::AccumulatedTreasuryFees)
            .unwrap_or(0);

        if accumulated <= 0 {
            return Err(Error::Core(CoreError::InsufficientTreasuryFees));
        }

        // Reset accumulated fees
        env.storage()
            .instance()
            .set(&ArbitrationKey::AccumulatedTreasuryFees, &0i128);

        Ok(accumulated)
    }

    /// Set the arbitration stake configuration
    /// Requires admin authorization
    pub fn set_arbitration_stake_config(
        env: Env,
        admin: Address,
        config: ArbitrationStakeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        // Validate stake amount if enabled
        if config.enabled && config.amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationStakeConfig, &config);

        Ok(())
    }

    /// Get the current arbitration stake configuration
    pub fn get_arbitration_stake_config(env: Env) -> Option<ArbitrationStakeConfig> {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStakeConfig)
    }

    /// Get the stake information for a specific arbitration case
    pub fn get_arbitration_stake(env: Env, case_id: u64) -> Option<ArbitrationStake> {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStake(case_id))
    }

    /// Deposit a participation stake as a registered arbitrator.
    ///
    /// The stake is held in the configured arbitration stake token and can be
    /// slashed by the admin via [`Self::slash_arbitrator_stake`].
    ///
    /// # Errors
    /// Returns `InvalidAmount` if `amount` is not positive.
    /// Returns `NotArbitrator` if the caller is not a registered arbitrator.
    /// Returns `PolicyNotFound` if no arbitration stake config is set.
    pub fn deposit_arbitrator_stake(
        env: Env,
        arbitrator: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        arbitrator.require_auth();
        if amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);
        if !arbitrators.contains(&arbitrator) {
            return Err(Error::Core(CoreError::NotArbitrator));
        }

        let config: ArbitrationStakeConfig = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStakeConfig)
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        let key = ArbitrationKey::ArbitratorStake(arbitrator.clone());
        let current: i128 = env.storage().instance().get(&key).unwrap_or(0);
        let total = current
            .checked_add(amount)
            .ok_or(Error::Core(CoreError::InvalidAmount))?;

        token::Client::new(&env, &config.token).transfer(
            &arbitrator,
            &env.current_contract_address(),
            &amount,
        );
        env.storage().instance().set(&key, &total);

        ArbitratorStakeDeposited {
            arbitrator,
            amount,
            total_stake: total,
        }
        .publish(&env);

        Ok(total)
    }

    /// Get the participation stake currently held for an arbitrator.
    pub fn get_arbitrator_stake(env: Env, arbitrator: Address) -> i128 {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitratorStake(arbitrator))
            .unwrap_or(0)
    }

    /// Slash part of an arbitrator's stake for a fraudulent ruling or for
    /// missing an arbitration deadline, redistributing it to `recipient`
    /// (typically the affected customer or an insurance pool).
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be authorized).
    /// * `arbitrator` - The arbitrator whose stake is slashed.
    /// * `slash_amount` - The amount to slash.
    /// * `recipient` - The address that receives the slashed tokens.
    ///
    /// # Returns
    /// The arbitrator's remaining stake.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InvalidAmount` if `slash_amount` is not positive.
    /// Returns `InsufficientArbitratorStake` if `slash_amount` exceeds the stake.
    /// Returns `PolicyNotFound` if no arbitration stake config is set.
    pub fn slash_arbitrator_stake(
        env: Env,
        admin: Address,
        arbitrator: Address,
        slash_amount: i128,
        recipient: Address,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if slash_amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let key = ArbitrationKey::ArbitratorStake(arbitrator.clone());
        let current: i128 = env.storage().instance().get(&key).unwrap_or(0);
        if slash_amount > current {
            return Err(Error::Ext(ExtError::InsufficientArbitratorStake));
        }

        let config: ArbitrationStakeConfig = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStakeConfig)
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        let remaining = current - slash_amount;
        env.storage().instance().set(&key, &remaining);
        token::Client::new(&env, &config.token).transfer(
            &env.current_contract_address(),
            &recipient,
            &slash_amount,
        );

        ArbitratorStakeSlashed {
            arbitrator,
            amount: slash_amount,
            recipient,
            remaining_stake: remaining,
        }
        .publish(&env);

        Ok(remaining)
    }

    /// Get a paginated list of refunds filtered by status.
    ///
    /// # Arguments
    /// * `status` - The refund status to filter by.
    /// * `limit` - Maximum number of results to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of results to skip for pagination.
    ///
    /// # Returns
    /// A vector of `Refund` entries matching the given status.
    pub fn get_refunds_by_status(
        env: &Env,
        status: RefundStatus,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        let mut results: Vec<Refund> = Vec::new(env);
        let total = Self::get_refund_count_by_status(env, status.clone());

        if limit == 0 || offset >= total {
            return results;
        }

        let end = core::cmp::min(total, offset.saturating_add(Self::clamp_page_size(limit)));
        let mut index = offset;
        while index < end {
            if let Some(refund_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&DataKey::RefundsByStatus(status.clone(), index))
            {
                if let Some(refund) = env
                    .storage()
                    .instance()
                    .get::<_, Refund>(&DataKey::Refund(refund_id))
                {
                    results.push_back(refund);
                }
            }
            index += 1;
        }

        results
    }

    /// Get a paginated list of all refunds for a specific merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    /// * `limit` - Maximum number of results to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of results to skip for pagination.
    ///
    /// # Returns
    /// A vector of `Refund` entries for the merchant.
    pub fn get_merchant_refunds(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        let mut results: Vec<Refund> = Vec::new(&env);
        let total = Self::get_merchant_refund_count(&env, &merchant);

        if limit == 0 || offset >= total {
            return results;
        }

        let end = core::cmp::min(total, offset.saturating_add(Self::clamp_page_size(limit)));
        let mut index = offset;
        while index < end {
            if let Some(refund_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&DataKey::MerchantRefunds(merchant.clone(), index))
            {
                if let Some(refund) = env
                    .storage()
                    .instance()
                    .get::<_, Refund>(&DataKey::Refund(refund_id))
                {
                    results.push_back(refund);
                }
            }
            index += 1;
        }

        results
    }

    /// Get a paginated list of refunds for a merchant filtered by status.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    /// * `status` - The refund status to filter by.
    /// * `limit` - Maximum number of results to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of results to skip for pagination.
    ///
    /// # Returns
    /// A vector of `Refund` entries matching the merchant and status.
    pub fn get_merchant_refunds_by_status(
        env: Env,
        merchant: Address,
        status: RefundStatus,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        Self::get_merchant_refunds_by_status_internal(&env, &merchant, status, limit, offset)
    }

    /// Get a page of pending (requested) refunds for a merchant.
    ///
    /// Paginated with the page size capped at `MAX_QUERY_PAGE_SIZE`
    /// (Issue #87) so a merchant with a long refund backlog cannot return a
    /// result set larger than a single ledger entry.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    /// * `limit` - Maximum number of refunds to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of index slots to skip for pagination.
    ///
    /// # Returns
    /// A vector of at most `limit` `Refund` entries in `Requested` status.
    pub fn get_merchant_pending_refunds(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        Self::get_merchant_refunds_by_status_internal(
            &env,
            &merchant,
            RefundStatus::Requested,
            limit,
            offset,
        )
    }

    /// Get aggregate refund statistics for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// A `MerchantRefundSummary` containing total requests, approved/rejected counts,
    /// total refunded amount, and pending counts/amounts.
    pub fn get_merchant_refund_summary(env: Env, merchant: Address) -> MerchantRefundSummary {
        let total_requests = Self::get_merchant_refund_count(&env, &merchant);
        let mut total_approved = 0u64;
        let mut total_rejected = 0u64;
        let mut total_amount_refunded = 0i128;
        let mut pending_count = 0u64;
        let mut pending_amount = 0i128;

        let mut index = 0u64;
        while index < total_requests {
            if let Some(refund_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&DataKey::MerchantRefunds(merchant.clone(), index))
            {
                if let Some(refund) = env
                    .storage()
                    .instance()
                    .get::<_, Refund>(&DataKey::Refund(refund_id))
                {
                    match refund.status {
                        RefundStatus::Approved => {
                            total_approved += 1;
                            pending_count += 1;
                            pending_amount += refund.amount;
                        }
                        RefundStatus::Rejected => {
                            total_rejected += 1;
                        }
                        RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee => {
                            total_amount_refunded += refund.amount;
                        }
                        RefundStatus::Requested => {
                            pending_count += 1;
                            pending_amount += refund.amount;
                        }
                        RefundStatus::PendingAppeal | RefundStatus::EscalatedToSupremeCouncil => {
                            pending_count += 1;
                            pending_amount += refund.amount;
                        }
                        RefundStatus::PermanentlyDenied => {
                            total_rejected += 1;
                        }
                    }
                }
            }
            index += 1;
        }

        MerchantRefundSummary {
            total_requests,
            total_approved,
            total_rejected,
            total_amount_refunded,
            pending_count,
            pending_amount,
        }
    }

    /// Get a paginated list of refunds filtered by reason code.
    ///
    /// # Arguments
    /// * `code` - The refund reason code to filter by.
    /// * `limit` - Maximum number of results to return.
    /// * `offset` - Number of results to skip for pagination.
    ///
    /// # Returns
    /// A vector of `Refund` entries matching the given reason code.
    pub fn get_refunds_by_reason_code(
        env: &Env,
        code: RefundReasonCode,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        let mut results: Vec<Refund> = Vec::new(env);
        if limit == 0 {
            return results;
        }

        let total_refunds: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);

        let mut matched: u64 = 0;
        let mut collected: u64 = 0;
        let mut id: u64 = 1;
        while id <= total_refunds && collected < limit {
            if let Some(refund) = env
                .storage()
                .instance()
                .get::<_, Refund>(&DataKey::Refund(id))
            {
                if refund.reason_code == code {
                    if matched >= offset {
                        results.push_back(refund);
                        collected += 1;
                    }
                    matched += 1;
                }
            }
            id += 1;
        }

        results
    }

    /// The analytics epoch a timestamp falls in (30-day epochs).
    pub fn get_reason_epoch(_env: Env, timestamp: u64) -> u32 {
        storage::reason_epoch(timestamp)
    }

    /// A merchant's refund activity in `epoch_id`, one entry per reason code
    /// in a fixed order (zeroed where nothing happened). Reads exactly six
    /// entries, however much history there is.
    pub fn get_merchant_reason_analytics(
        env: Env,
        merchant: Address,
        epoch_id: u32,
    ) -> Vec<EpochReasonCodeStats> {
        Self::epoch_reason_stats(&env, Some(merchant), epoch_id)
    }

    /// Platform-wide refund activity in `epoch_id`, one entry per reason code.
    pub fn get_platform_reason_analytics(env: Env, epoch_id: u32) -> Vec<EpochReasonCodeStats> {
        Self::epoch_reason_stats(&env, None, epoch_id)
    }

    pub(crate) fn epoch_reason_stats(
        env: &Env,
        merchant: Option<Address>,
        epoch_id: u32,
    ) -> Vec<EpochReasonCodeStats> {
        let mut out = Vec::new(env);
        for reason in storage::ALL_REASON_CODES {
            out.push_back(storage::read_epoch_reason_stats(env, merchant.clone(), epoch_id, reason));
        }
        out
    }

    /// Epoch-over-epoch change in a merchant's requested refunds per reason
    /// code, in basis points: `(current - prior) * 10_000 / prior`.
    ///
    /// A zero prior epoch (including `current_epoch == 0`, which has none) is
    /// treated as a prior of one, so a reason appearing from nothing reports
    /// `current * 10_000` instead of dividing by zero; zero in both epochs
    /// is `0`. Reads twelve entries (six per epoch).
    pub fn get_reason_code_velocity_delta(
        env: Env,
        merchant: Address,
        current_epoch: u32,
    ) -> Vec<(RefundReasonCode, i64)> {
        let mut out = Vec::new(&env);
        for reason in storage::ALL_REASON_CODES {
            let current = storage::read_epoch_reason_stats(
                &env,
                Some(merchant.clone()),
                current_epoch,
                reason.clone(),
            )
            .count;
            let prior = match current_epoch.checked_sub(1) {
                Some(prior_epoch) => {
                    storage::read_epoch_reason_stats(
                        &env,
                        Some(merchant.clone()),
                        prior_epoch,
                        reason.clone(),
                    )
                    .count
                }
                None => 0,
            };
            out.push_back((reason, Self::velocity_bps(current, prior)));
        }
        out
    }

    pub(crate) fn velocity_bps(current: u64, prior: u64) -> i64 {
        let current = current.min(i64::MAX as u64 / 10_000) as i64;
        let prior = prior.min(i64::MAX as u64 / 10_000) as i64;
        if prior == 0 {
            return current * 10_000;
        }
        (current - prior) * 10_000 / prior
    }

    /// Get analytics showing the count of refunds for each reason code, sorted by frequency,
    /// restricted to refunds created within `[window_start, window_end]` (inclusive).
    ///
    /// The result is deterministic for a given window and is cached under
    /// `SystemKey::AnalyticsCache(window_start, window_end)`. The cache is invalidated
    /// (recomputed) only when a refund whose `created_at` falls inside that window is
    /// processed after the cache entry was written (see `process_refund_internal`).
    ///
    /// # Returns
    /// A vector of `(RefundReasonCode, count)` tuples sorted by descending count.
    pub fn get_reason_code_analytics(
        env: Env,
        window_start: u64,
        window_end: u64,
    ) -> Vec<(RefundReasonCode, u64)> {
        let cache_key = SystemKey::AnalyticsCache(window_start, window_end);
        if let Some(cached) = env
            .storage()
            .instance()
            .get::<_, Vec<(RefundReasonCode, u64)>>(&cache_key)
        {
            return cached;
        }

        let mut product_defect: u64 = 0;
        let mut non_delivery: u64 = 0;
        let mut duplicate_charge: u64 = 0;
        let mut unauthorized: u64 = 0;
        let mut customer_request: u64 = 0;
        let mut other: u64 = 0;

        let total_refunds: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);

        let mut id: u64 = 1;
        while id <= total_refunds {
            if let Some(refund) = env
                .storage()
                .instance()
                .get::<_, Refund>(&DataKey::Refund(id))
            {
                if refund.requested_at >= window_start && refund.requested_at <= window_end {
                    match refund.reason_code {
                        RefundReasonCode::ProductDefect => product_defect += 1,
                        RefundReasonCode::NonDelivery => non_delivery += 1,
                        RefundReasonCode::DuplicateCharge => duplicate_charge += 1,
                        RefundReasonCode::Unauthorized => unauthorized += 1,
                        RefundReasonCode::CustomerRequest => customer_request += 1,
                        RefundReasonCode::Other => other += 1,
                    }
                }
            }
            id += 1;
        }

        let mut ordered = [
            (RefundReasonCode::ProductDefect, product_defect),
            (RefundReasonCode::NonDelivery, non_delivery),
            (RefundReasonCode::DuplicateCharge, duplicate_charge),
            (RefundReasonCode::Unauthorized, unauthorized),
            (RefundReasonCode::CustomerRequest, customer_request),
            (RefundReasonCode::Other, other),
        ];

        ordered.sort_by(|a, b| {
            let count_cmp = b.1.cmp(&a.1);
            if count_cmp == core::cmp::Ordering::Equal {
                Self::reason_code_rank(&a.0).cmp(&Self::reason_code_rank(&b.0))
            } else {
                count_cmp
            }
        });

        let mut result = Vec::new(&env);
        for (code, count) in ordered {
            result.push_back((code, count));
        }

        env.storage().instance().set(&cache_key, &result);

        let mut windows: Vec<(u64, u64)> = env
            .storage()
            .instance()
            .get(&SystemKey::AnalyticsCacheWindows)
            .unwrap_or(Vec::new(&env));
        if !windows.iter().any(|w| w == (window_start, window_end)) {
            windows.push_back((window_start, window_end));
            env.storage()
                .instance()
                .set(&SystemKey::AnalyticsCacheWindows, &windows);
        }

        result
    }

    /// Invalidate any cached analytics window that contains `requested_at`.
    ///
    /// Only called when a refund is processed, per issue #382: caches are keyed by
    /// window and there is no bounded index of "cache keys ever written," so we
    /// track the small set of distinct windows queried so far and drop the ones
    /// whose range covers the newly processed refund's `requested_at`.
    pub(crate) fn invalidate_analytics_cache_for(env: &Env, requested_at: u64) {
        let windows: Vec<(u64, u64)> = env
            .storage()
            .instance()
            .get(&SystemKey::AnalyticsCacheWindows)
            .unwrap_or(Vec::new(env));
        for (window_start, window_end) in windows.iter() {
            if requested_at >= window_start && requested_at <= window_end {
                env.storage()
                    .instance()
                    .remove(&SystemKey::AnalyticsCache(window_start, window_end));
            }
        }
    }

    /// Get the total number of refunds in a given status.
    ///
    /// # Arguments
    /// * `status` - The refund status to count.
    ///
    /// # Returns
    /// The count of refunds in the specified status.
    pub fn get_refund_count_by_status(env: &Env, status: RefundStatus) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::RefundStatusCount(status))
            .unwrap_or(0)
    }

    /// Get the cumulative amount that has been refunded for a given payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to calculate the total for.
    ///
    /// # Returns
    /// The total refunded amount in the smallest denomination of the token.
    pub fn get_total_refunded_amount(env: &Env, payment_id: u64) -> i128 {
        let total_refunds: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);
        let mut total: i128 = 0;

        let mut id: u64 = 1;
        while id <= total_refunds {
            if let Some(refund) = env
                .storage()
                .instance()
                .get::<_, Refund>(&DataKey::Refund(id))
            {
                if refund.payment_id == payment_id && matches!(refund.status, RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee) {
                    total += refund.amount;
                }
            }
            id += 1;
        }

        total
    }

    /// Check whether a refund request for a given payment would exceed the original payment amount.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to check.
    /// * `requested_amount` - The refund amount being requested.
    /// * `original_amount` - The original payment amount.
    ///
    /// # Returns
    /// `Ok(true)` if the refund is allowed.
    ///
    /// # Errors
    /// Returns `TotalRefundsExceedsPayment` if the cumulative refunds would exceed the original amount.
    pub fn can_refund_payment(
        env: &Env,
        payment_id: u64,
        requested_amount: i128,
        original_amount: i128,
    ) -> Result<bool, Error> {
        let total_refunded = Self::get_total_refunded_amount(env, payment_id);
        if requested_amount.saturating_add(total_refunded) > original_amount {
            return Err(Error::Core(CoreError::TotalRefundsExceedPayment));
        }

        Ok(true)
    }

    pub(crate) fn sort_tiers(_env: &Env, tiers: Vec<RefundTier>) -> Vec<RefundTier> {
        let mut sorted = tiers.clone();
        let len = sorted.len();
        if len <= 1 {
            return sorted;
        }
        for i in 1..len {
            let mut j = i;
            while j > 0 {
                let current = sorted.get(j).unwrap();
                let prev = sorted.get(j - 1).unwrap();
                if current.days_from_purchase < prev.days_from_purchase {
                    sorted.set(j, prev);
                    sorted.set(j - 1, current);
                    j -= 1;
                } else {
                    break;
                }
            }
        }
        sorted
    }

    /// Set a refund policy for a merchant with tiered refund rules.
    ///
    /// Tiers are sorted by `days_from_purchase` in ascending order. Each tier
    /// specifies the maximum refund percentage (in basis points) within its time window.
    ///
    /// # Arguments
    /// * `merchant` - The merchant setting the policy (must authenticate).
    /// * `tiers` - A vector of `RefundTier` entries defining the policy tiers.
    ///
    /// # Errors
    /// Returns `RefundExceedsPolicy` if any tier has an invalid `max_refund_bps` value.
    pub fn set_refund_policy(
        env: Env,
        merchant: Address,
        tiers: Vec<RefundTier>,
    ) -> Result<(), Error> {
        // Require merchant authentication
        merchant.require_auth();

        // Validate max_refund_bps is within bounds for all tiers (0-10000 basis points)
        for tier in tiers.iter() {
            if let Err(_) = Self::validate_bps(tier.max_refund_bps) {
                return Err(Error::Core(CoreError::RefundExceedsPolicy));
            }
        }

        // Statutory jurisdiction floor (#552): a merchant policy may not
        // undercut the minimum window/percentage of its assigned country.
        cooldown_registry::validate_policy_against_floor(&env, &merchant, &tiers)?;

        // Sort tiers by days_from_purchase in ascending order
        let sorted_tiers = Self::sort_tiers(&env, tiers);

        let now = env.ledger().timestamp();
        let policy = RefundPolicy {
            merchant: merchant.clone(),
            tiers: sorted_tiers.clone(),
            active: true,
            created_at: now,
            updated_at: now,
            default_window_seconds: 30 * 24 * 60 * 60,
        };

        env.storage()
            .instance()
            .set(&DataKey::RefundPolicy(merchant.clone()), &policy);

        // ── Issue #134: version the policy ──────────────────────────────────
        let version_count: u32 = env
            .storage()
            .instance()
            .get(&PolicyKey::RefundPolicyVersionCount(merchant.clone()))
            .unwrap_or(0);
        let new_version = version_count + 1;
        let versioned = RefundPolicyVersion {
            version: new_version,
            policy: policy.clone(),
            created_at: now,
            created_by: merchant.clone(),
        };
        env.storage().instance().set(
            &PolicyKey::RefundPolicyVersion(merchant.clone(), new_version),
            &versioned,
        );
        env.storage().instance().set(
            &PolicyKey::RefundPolicyVersionCount(merchant.clone()),
            &new_version,
        );

        // Emit RefundPolicySet event
        (RefundPolicySet {
            merchant,
            tiers_count: sorted_tiers.len() as u32,
        })
        .publish(&env);

        Ok(())
    }

    // ── Issue #134: Policy versioning query functions ──────────────────────

    /// Get a specific versioned refund policy for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    /// * `version` - The version number to retrieve.
    ///
    /// # Returns
    /// The `RefundPolicyVersion` if found, `None` otherwise.
    pub fn get_refund_policy_version(
        env: Env,
        merchant: Address,
        version: u32,
    ) -> Option<RefundPolicyVersion> {
        env.storage()
            .instance()
            .get(&PolicyKey::RefundPolicyVersion(merchant, version))
    }

    /// Get the refund policy version that was in effect for a merchant at a given timestamp.
    ///
    /// Walks all versions in reverse order and returns the latest one created at or
    /// before the specified timestamp.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    /// * `timestamp` - The Unix timestamp to look up the policy for.
    ///
    /// # Returns
    /// The `RefundPolicyVersion` in effect at the given time, or `None` if no version existed.
    pub fn get_refund_policy_at_time(
        env: Env,
        merchant: Address,
        timestamp: u64,
    ) -> Option<RefundPolicyVersion> {
        let count: u32 = env
            .storage()
            .instance()
            .get(&PolicyKey::RefundPolicyVersionCount(merchant.clone()))
            .unwrap_or(0);
        if count == 0 {
            return None;
        }
        // Walk versions in reverse to find the latest one created at or before timestamp
        let mut result: Option<RefundPolicyVersion> = None;
        for v in 1..=count {
            if let Some(pv) = env
                .storage()
                .instance()
                .get::<PolicyKey, RefundPolicyVersion>(&PolicyKey::RefundPolicyVersion(
                    merchant.clone(),
                    v,
                ))
            {
                if pv.created_at <= timestamp {
                    result = Some(pv);
                }
            }
        }
        result
    }

    /// Get the full version history of refund policies for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// A vector of all `RefundPolicyVersion` entries in chronological order.
    pub fn get_refund_policy_history(env: Env, merchant: Address) -> Vec<RefundPolicyVersion> {
        let count: u32 = env
            .storage()
            .instance()
            .get(&PolicyKey::RefundPolicyVersionCount(merchant.clone()))
            .unwrap_or(0);
        let mut history = Vec::new(&env);
        for v in 1..=count {
            if let Some(pv) = env
                .storage()
                .instance()
                .get::<PolicyKey, RefundPolicyVersion>(&PolicyKey::RefundPolicyVersion(
                    merchant.clone(),
                    v,
                ))
            {
                history.push_back(pv);
            }
        }
        history
    }

    /// Get the current active refund policy for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// The current `RefundPolicy` if one exists, `None` otherwise.
    pub fn get_refund_policy(env: &Env, merchant: Address) -> Option<RefundPolicy> {
        env.storage()
            .instance()
            .get(&DataKey::RefundPolicy(merchant))
    }

    // ── Issue #93: Default refund policy management ────────────────────────

    /// Set the global default refund policy. Admin-only.
    pub fn set_default_refund_policy(
        env: Env,
        admin: Address,
        policy: RefundPolicy,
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
        env.storage()
            .instance()
            .set(&DataKey::DefaultRefundPolicy, &policy);
        (DefaultRefundPolicySet {
            set_by: admin,
            tiers_count: policy.tiers.len() as u32,
        })
        .publish(&env);
        Ok(())
    }

    /// Get the global default refund policy (returns None if not set).
    pub fn get_default_refund_policy(env: Env) -> Option<RefundPolicy> {
        env.storage().instance().get(&DataKey::DefaultRefundPolicy)
    }

    /// Internal helper used by request_refund / validate_against_policy.
    pub(crate) fn get_default_refund_policy_inner(env: &Env) -> Option<RefundPolicy> {
        env.storage().instance().get(&DataKey::DefaultRefundPolicy)
    }

    /// Remove the global default refund policy. Admin-only.
    pub fn remove_default_refund_policy(env: Env, admin: Address) -> Result<(), Error> {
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
            .remove(&DataKey::DefaultRefundPolicy);
        (DefaultRefundPolicyRemoved { removed_by: admin }).publish(&env);
        Ok(())
    }

    pub(crate) fn get_requires_admin_approval_inner(env: &Env, merchant: &Address) -> bool {
        let key = Symbol::new(env, "requires_admin_approval");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().get(&composite_key).unwrap_or(true)
    }

    pub(crate) fn set_requires_admin_approval_inner(env: &Env, merchant: &Address, value: bool) {
        let key = Symbol::new(env, "requires_admin_approval");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().set(&composite_key, &value);
    }

    pub(crate) fn get_auto_approve_below_inner(env: &Env, merchant: &Address) -> i128 {
        let key = Symbol::new(env, "auto_approve_below");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().get(&composite_key).unwrap_or(0)
    }

    pub(crate) fn set_auto_approve_below_inner(env: &Env, merchant: &Address, value: i128) {
        let key = Symbol::new(env, "auto_approve_below");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().set(&composite_key, &value);
    }

    pub(crate) fn get_auto_approve_below_ceiling_inner(env: &Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::AutoApproveBelowCeiling)
            .unwrap_or(0)
    }

    pub(crate) fn set_auto_approve_below_ceiling_inner(env: &Env, value: i128) {
        env.storage()
            .instance()
            .set(&DataKey::AutoApproveBelowCeiling, &value);
    }

    pub(crate) fn get_inherit_from_parent_inner(env: &Env, merchant: &Address) -> bool {
        let key = Symbol::new(env, "inherit_from_parent");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().get(&composite_key).unwrap_or(true)
    }

    pub(crate) fn set_inherit_from_parent_inner(env: &Env, merchant: &Address, inherit: bool) {
        let key = Symbol::new(env, "inherit_from_parent");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().set(&composite_key, &inherit);
    }

    /// Check whether a merchant's refunds require admin approval before processing.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// `true` if admin approval is required (the default), `false` otherwise.
    pub fn get_requires_admin_approval(env: Env, merchant: Address) -> bool {
        Self::get_requires_admin_approval_inner(&env, &merchant)
    }

    /// Set whether a merchant's refunds require admin approval before processing.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to configure (must authenticate).
    /// * `value` - `true` to require admin approval, `false` to allow auto-processing.
    pub fn set_requires_admin_approval(env: Env, merchant: Address, value: bool) {
        merchant.require_auth();
        Self::set_requires_admin_approval_inner(&env, &merchant, value);
    }

    /// Get the auto-approval threshold amount for a merchant.
    ///
    /// Refunds at or below this amount are automatically approved when admin approval
    /// is not required.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// The auto-approval threshold amount. Returns 0 if not configured.
    pub fn get_auto_approve_below(env: Env, merchant: Address) -> i128 {
        Self::get_auto_approve_below_inner(&env, &merchant)
    }

    /// Set the auto-approval threshold amount for a merchant.
    ///
    /// Refunds at or below this amount will be automatically approved when admin
    /// approval is not required.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to configure (must authenticate).
    /// * `value` - The threshold amount below which refunds are auto-approved.
    pub fn set_auto_approve_below(env: Env, merchant: Address, value: i128) -> Result<(), Error> {
        merchant.require_auth();
        let ceiling = Self::get_auto_approve_below_ceiling_inner(&env);
        if value > ceiling {
            return Err(Error::Core(CoreError::AutoApproveThresholdExceedsCeiling));
        }
        Self::set_auto_approve_below_inner(&env, &merchant, value);
        Ok(())
    }

    /// Get the platform-wide ceiling for merchant auto-approval thresholds.
    ///
    /// Refund thresholds above this value are rejected by `set_auto_approve_below()`.
    pub fn get_auto_approve_below_ceiling(env: Env) -> i128 {
        Self::get_auto_approve_below_ceiling_inner(&env)
    }

    /// Set the platform-wide ceiling for merchant auto-approval thresholds.
    ///
    /// # Arguments
    /// * `admin` - The contract admin configuring the ceiling.
    /// * `value` - The maximum auto-approval threshold any merchant may set.
    pub fn set_auto_approve_below_ceiling(
        env: Env,
        admin: Address,
        value: i128,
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
        Self::set_auto_approve_below_ceiling_inner(&env, value);
        Ok(())
    }

    /// Check whether a merchant inherits its refund policy from its parent merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query.
    ///
    /// # Returns
    /// `true` if inheritance is enabled (the default), `false` otherwise.
    pub fn get_inherit_from_parent(env: Env, merchant: Address) -> bool {
        Self::get_inherit_from_parent_inner(&env, &merchant)
    }

    /// Set whether a merchant inherits its refund policy from its parent merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to configure (must authenticate).
    /// * `inherit` - `true` to enable inheritance, `false` to disable it.
    pub fn set_inherit_from_parent(env: Env, merchant: Address, inherit: bool) {
        merchant.require_auth();
        Self::set_inherit_from_parent_inner(&env, &merchant, inherit);
    }

    /// Deactivate a merchant's refund policy so it is no longer enforced.
    ///
    /// # Arguments
    /// * `merchant` - The merchant whose policy should be deactivated (must authenticate).
    ///
    /// # Errors
    /// Returns `PolicyNotFound` if no policy exists for the merchant.
    /// Returns `PolicyInactive` if the policy is already inactive.
    pub fn deactivate_refund_policy(env: Env, merchant: Address) -> Result<(), Error> {
        // Require merchant authentication
        merchant.require_auth();

        let mut policy: RefundPolicy = env
            .storage()
            .instance()
            .get(&DataKey::RefundPolicy(merchant.clone()))
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        if !policy.active {
            return Err(Error::Core(CoreError::PolicyInactive));
        }

        policy.active = false;
        env.storage()
            .instance()
            .set(&DataKey::RefundPolicy(merchant.clone()), &policy);

        // Emit RefundPolicyDeactivated event
        (RefundPolicyDeactivated { merchant }).publish(&env);

        Ok(())
    }

    /// Override a refund decision as an admin and create an immutable audit log entry.
    ///
    /// Records the override with a SHA-256 transaction hash for integrity verification.
    /// Emits both `AdminRefundOverride` and legacy `PolicyOverrideApplied` events.
    ///
    /// # Arguments
    /// * `admin` - The contract admin performing the override.
    /// * `refund_id` - The ID of the refund to override.
    /// * `new_status` - The new status to apply to the refund.
    /// * `new_amount` - The new amount to apply to the refund.
    /// * `reason` - A human-readable reason for the override.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `RefundNotFound` if the refund does not exist.
    pub fn admin_override_policy(
        env: Env,
        admin: Address,
        refund_id: u64,
        new_status: RefundStatus,
        new_amount: i128,
        reason: String,
    ) -> Result<(), Error> {
        // Require admin authentication
        admin.require_auth();

        let admin_address: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;

        if admin != admin_address {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        // Verify refund exists and update it
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        Self::require_no_guarantee_payout(&env, refund_id)?;
        if new_status == RefundStatus::ProcessedViaGuarantee {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Apply override
        refund.status = new_status.clone();
        refund.amount = new_amount;
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);

        // Generate immutable audit log entry
        let override_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::AdminOverrideHistoryCount)
            .unwrap_or(0);

        let executed_at = env.ledger().timestamp();

        // Create hash of override details for immutability verification
        let mut hash_data = Bytes::new(&env);
        hash_data.append(&Bytes::from_slice(&env, &refund_id.to_be_bytes()));
        hash_data.append(&Bytes::from_slice(&env, &new_amount.to_be_bytes()));
        hash_data.append(&Bytes::from_slice(&env, &executed_at.to_be_bytes()));
        let transaction_hash = env.crypto().sha256(&hash_data);

        let audit_entry = AdminOverrideHistory {
            override_id,
            refund_id,
            admin: admin.clone(),
            reason: reason.clone(),
            override_amount: new_amount,
            override_status: new_status.clone(),
            executed_at,
            transaction_hash: transaction_hash.into(),
        };

        // Store immutable audit log entry
        env.storage()
            .instance()
            .set(&DataKey::AdminOverrideHistory(override_id), &audit_entry);

        // Increment counter
        env.storage()
            .instance()
            .set(&DataKey::AdminOverrideHistoryCount, &(override_id + 1));

        // Emit AdminRefundOverride event
        AdminRefundOverride {
            override_id,
            refund_id,
            admin: admin.clone(),
            reason: reason.clone(),
            override_amount: new_amount,
            override_status: new_status,
            executed_at,
        }
        .publish(&env);

        // Emit legacy PolicyOverrideApplied event for backward compatibility
        PolicyOverrideApplied {
            refund_id,
            admin,
            reason,
        }
        .publish(&env);

        Ok(())
    }

    /// Retrieve admin override audit log entry by override_id
    pub fn get_admin_override_history(env: Env, override_id: u64) -> Option<AdminOverrideHistory> {
        env.storage()
            .instance()
            .get(&DataKey::AdminOverrideHistory(override_id))
    }

    /// Get total count of admin override audit log entries
    pub fn get_admin_override_history_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::AdminOverrideHistoryCount)
            .unwrap_or(0)
    }

    // ── Issue #138: Refund policy inheritance for merchant hierarchies ────────

    /// Maximum depth allowed for policy inheritance chain
    pub(crate) const MAX_INHERITANCE_DEPTH: u32 = 5;

    /// Set the parent merchant for a child merchant to enable policy inheritance.
    /// Requires admin authorization.
    /// Validates against self-parent, circular references, and max depth.
    pub fn set_merchant_parent(
        env: Env,
        admin: Address,
        merchant: Address,
        parent: Address,
    ) -> Result<(), Error> {
        admin.require_auth();

        // Verify admin authorization
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        // Prevent self-parent
        if merchant == parent {
            return Err(Error::Core(CoreError::CircularInheritance));
        }

        // Check for circular reference by traversing up from parent
        // If we encounter the merchant in the parent's chain, it would create a cycle
        let mut visited = Vec::new(&env);
        visited.push_back(merchant.clone());

        let mut current = parent.clone();
        let mut depth: u32 = 1;

        while depth <= Self::MAX_INHERITANCE_DEPTH {
            if current == merchant {
                return Err(Error::Core(CoreError::CircularInheritance));
            }

            // Check if we've seen this address before (shouldn't happen but safety check)
            if visited.contains(&current) {
                return Err(Error::Core(CoreError::CircularInheritance));
            }
            visited.push_back(current.clone());

            // Move to next parent
            match Self::get_merchant_parent(&env, current.clone()) {
                Some(next_parent) => {
                    current = next_parent;
                    depth += 1;
                }
                None => break,
            }
        }

        // Validate max depth constraint (>= to prevent exceeding max, including the new merchant)
        if depth >= Self::MAX_INHERITANCE_DEPTH {
            return Err(Error::Core(CoreError::MaxInheritanceDepth));
        }

        // Store the parent relationship using Symbol-based key
        let key = Symbol::new(&env, "parent_of");
        let composite_key: (Symbol, Address) = (key, merchant.clone());
        env.storage().instance().set(&composite_key, &parent);

        Ok(())
    }

    /// Get the direct parent merchant of a given merchant.
    pub fn get_merchant_parent(env: &Env, merchant: Address) -> Option<Address> {
        let key = Symbol::new(env, "parent_of");
        let composite_key: (Symbol, Address) = (key, merchant);
        env.storage().instance().get(&composite_key)
    }

    /// Get the effective refund policy for a merchant, traversing the inheritance chain.
    /// Returns the first active explicit policy found, respecting inherit_from_parent flag.
    pub fn get_effective_refund_policy(env: Env, merchant: Address) -> Option<RefundPolicy> {
        let starting_policy = Self::get_refund_policy(&env, merchant.clone());
        let mut current = merchant.clone();
        let mut depth: u32 = 0;
        let mut visited = Vec::new(&env);

        while depth < Self::MAX_INHERITANCE_DEPTH {
            // Prevent infinite loops
            if visited.contains(&current) {
                return None; // Circular reference detected
            }
            visited.push_back(current.clone());

            // Try to get explicit policy for current merchant
            if let Some(policy) = Self::get_refund_policy(&env, current.clone()) {
                if policy.active {
                    // If this is the starting merchant, always return their own active policy
                    // A merchant's explicit policy always takes precedence for themselves
                    if current == merchant {
                        return Some(policy);
                    }
                    // We're at a parent in the chain - their policy is inheritable
                    return Some(policy);
                }
                // Policy is inactive - check if we should continue to parent
                if current == merchant && !Self::get_inherit_from_parent_inner(&env, &merchant) {
                    // Starting merchant has disabled inheritance and their policy is inactive
                    return Some(policy);
                }
                // Continue to parent (either inactive policy or merchant wants to inherit)
            }

            // Move to parent
            match Self::get_merchant_parent(&env, current.clone()) {
                Some(parent) => {
                    current = parent;
                    depth += 1;
                }
                None => break,
            }
        }

        // If we reached max depth, return None to indicate failure
        if depth >= Self::MAX_INHERITANCE_DEPTH {
            return None;
        }

        // Fallback logic after loop terminates:
        if let Some(policy) = starting_policy {
            return Some(policy);
        }
        Self::get_default_refund_policy_inner(&env)
    }

    /// Get the inheritance chain for a merchant (ancestry path).
    /// Returns vector from merchant → parent → grandparent → ... → root.
    /// Returns error if circular reference or max depth exceeded.
    pub fn get_policy_inheritance_chain(
        env: Env,
        merchant: Address,
    ) -> Result<Vec<Address>, Error> {
        let mut chain = Vec::new(&env);
        let mut current = merchant.clone();
        let mut depth: u32 = 0;

        chain.push_back(current.clone());

        while depth < Self::MAX_INHERITANCE_DEPTH {
            match Self::get_merchant_parent(&env, current.clone()) {
                Some(parent) => {
                    // Check for circular reference
                    if chain.contains(&parent) {
                        return Err(Error::Core(CoreError::CircularInheritance));
                    }
                    chain.push_back(parent.clone());
                    current = parent;
                    depth += 1;
                }
                None => break,
            }
        }

        // Check if we hit max depth
        if depth >= Self::MAX_INHERITANCE_DEPTH {
            return Err(Error::Core(CoreError::MaxInheritanceDepth));
        }

        Ok(chain)
    }

    /// Get the applicable refund basis points for a merchant and payment, considering
    /// policy inheritance and tier evaluation.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to evaluate.
    /// * `payment_id` - The payment ID to determine the applicable tier.
    ///
    /// # Returns
    /// The maximum refund amount in basis points (0-10000) applicable to the payment.
    pub fn get_applicable_refund_bps(env: Env, merchant: Address, payment_id: u64) -> u32 {
        let payment = match Self::get_external_payment(&env, payment_id) {
            Ok(p) => p,
            Err(_) => return 0,
        };
        let current_time = env.ledger().timestamp();
        let created_at = payment.created_at;

        // Traverse policy inheritance chain to find the effective policy
        let policy_opt = Self::get_effective_refund_policy(env.clone(), merchant);
        let policy = match policy_opt {
            Some(p) => p,
            None => return 0,
        };

        if !policy.active {
            return 0;
        }

        let elapsed_seconds = current_time.saturating_sub(created_at);
        let days_since_purchase = elapsed_seconds / (24 * 60 * 60);

        // Find the first tier (sorted ascending by days_from_purchase) where days_since_purchase <= tier.days_from_purchase
        for tier in policy.tiers.iter() {
            if days_since_purchase <= tier.days_from_purchase {
                return tier.max_refund_bps;
            }
        }

        0
    }
}
