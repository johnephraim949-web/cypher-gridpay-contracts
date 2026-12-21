//! PaymentContract entry points and helpers, part 4 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    /// Calculates the fee for a given amount and merchant (accounting for tier discount and waivers).
    pub fn calculate_fee(
        env: Env,
        amount: i128,
        merchant: Address,
        customer: Address,
        currency: Currency,
    ) -> i128 {
        let config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        let config = match config {
            None => {
                return 0;
            }
            Some(c) if !c.active => {
                return 0;
            }
            Some(c) => c,
        };

        // Mirror `deduct_fee` exactly: tier discount and risk surcharge are applied
        // first, then the promotional fee waiver (budget-capped) is subtracted so the
        // preview matches what completion actually deducts.
        let record = PaymentContract::get_or_default_merchant_fee_record(&env, merchant.clone());
        let risk_surcharge_bps =
            PaymentContract::risk_surcharge_bps(&env, &customer, amount, &currency);
        let effective_bps = (config.fee_bps as u64 + risk_surcharge_bps as u64).min(1000u64) as u32;
        let fee = PaymentContract::compute_fee_amount(
            &env,
            amount,
            effective_bps,
            &record.fee_tier,
            config.min_fee,
            config.max_fee,
            0, // risk surcharge already folded into `effective_bps`
        );
        if fee <= 0 {
            return 0;
        }

        let waived = match PaymentContract::fee_waiver_eligibility(&env, &merchant, &customer, fee)
        {
            Some((_, waived)) => waived,
            None => 0,
        };
        fee - waived
    }

    /// Returns the fee record for a given merchant.
    pub fn get_merchant_fee_record(env: Env, merchant: Address) -> MerchantFeeRecord {
        PaymentContract::get_or_default_merchant_fee_record(&env, merchant)
    }

    /// Returns only the current tier for a given merchant.
    pub fn get_merchant_tier(env: Env, merchant: Address) -> FeeTier {
        PaymentContract::get_or_default_merchant_fee_record(&env, merchant).fee_tier
    }

    /// Admin manually sets merchant tier (supports explicit downgrade/override).
    pub fn manually_set_merchant_tier(
        env: Env,
        admin: Address,
        merchant: Address,
        tier: FeeTier,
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

        let mut record =
            PaymentContract::get_or_default_merchant_fee_record(&env, merchant.clone());
        let old_tier = record.fee_tier.clone();
        record.fee_tier = tier.clone();
        if PaymentContract::tier_rank(&tier) < PaymentContract::tier_rank(&old_tier) {
            record.tier_volume_baseline = record.total_volume;
        }
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::FeeRecord(merchant)),
            &record,
        );
        Ok(())
    }

    /// Returns tier thresholds as (tier, minimum-volume) pairs.
    pub fn get_tier_thresholds(env: Env) -> Vec<(FeeTier, i128)> {
        PaymentContract::get_stored_or_default_thresholds(&env)
    }

    /// Admin sets ascending tier thresholds.
    pub fn set_tier_thresholds(
        env: Env,
        admin: Address,
        thresholds: Vec<(FeeTier, i128)>,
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

        PaymentContract::validate_thresholds(&thresholds)?;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TierThresholds), &thresholds);
        Ok(())
    }

    /// Returns the total fees accumulated in the contract.
    pub fn get_accumulated_fees(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0)
    }

    /// Sets the share of collected protocol fees reserved for completion relayers.
    pub fn set_relayer_stipend_bps(
        env: Env,
        admin: Address,
        relayer_stipend_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        let multisig: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if relayer_stipend_bps > 10_000 {
            return Err(Error::Basic(BasicError::InvalidBps));
        }
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::RelayerStipendBps),
            &relayer_stipend_bps,
        );
        Ok(())
    }

    /// Returns a relayer's accrued stipend for a token.
    pub fn get_relayer_stipend(env: Env, relayer: Address, token: Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::RelayerStipend(
                relayer, token,
            )))
            .unwrap_or(0)
    }

    /// Claims a relayer's accrued stipend in the token it was earned in.
    pub fn claim_relayer_stipend(
        env: Env,
        relayer: Address,
        token: Address,
    ) -> Result<i128, Error> {
        relayer.require_auth();
        let key = DataKey::Feature(FeatureKey::RelayerStipend(relayer.clone(), token.clone()));
        let amount: i128 = env.storage().instance().get(&key).unwrap_or(0);
        if amount <= 0 {
            return Err(Error::Feature(FeatureError::NothingToSweep));
        }
        env.storage().instance().set(&key, &0i128);
        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &relayer,
            &amount,
        );
        Ok(amount)
    }

    pub(crate) fn accrue_relayer_stipend(env: &Env, relayer: &Address, payment_id: u64) -> Result<(), Error> {
        let bps: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RelayerStipendBps))
            .unwrap_or(0);
        if bps == 0 {
            return Ok(());
        }
        let payment = PaymentContract::get_payment(env, payment_id);
        let fee: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PaymentFee(payment_id)))
            .unwrap_or(0);
        let stipend = fee.saturating_mul(bps as i128) / 10_000;
        if stipend <= 0 {
            return Ok(());
        }
        let balance_key =
            DataKey::Feature(FeatureKey::RelayerStipend(relayer.clone(), payment.token));
        let accrued: i128 = env.storage().instance().get(&balance_key).unwrap_or(0);
        env.storage()
            .instance()
            .set(&balance_key, &accrued.saturating_add(stipend));
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::AccumulatedFees),
            &accumulated.saturating_sub(stipend),
        );
        Ok(())
    }

    /// Admin withdraws accumulated fees to the treasury address.
    pub fn withdraw_fees(env: Env, admin: Address, amount: i128) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        let multisig: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let fee_config: FeeConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig))
            .ok_or(Error::Feature(FeatureError::FeeConfigNotFound))?;
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        if amount > accumulated {
            return Err(Error::Feature(FeatureError::InsufficientFees));
        }
        let total_pending: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::TotalPendingSettlement(
                fee_config.fee_token.clone(),
            )))
            .unwrap_or(0);
        let prepaid_liability: i128 = storage::get_persistent(
            &env,
            &DataKey::Feature(FeatureKey::PrepaidLiability(fee_config.fee_token.clone())),
        )
        .unwrap_or(0);
        let contract_balance = token::Client::new(&env, &fee_config.fee_token)
            .balance(&env.current_contract_address());
        let reserved = total_pending
            .checked_add(prepaid_liability)
            .ok_or(Error::Basic(BasicError::InvalidAmount))?;
        let available = contract_balance.checked_sub(reserved).unwrap_or(0);
        if amount > available {
            return Err(Error::Feature(FeatureError::InsufficientBalanceForSweep));
        }

        let token_client = token::Client::new(&env, &fee_config.fee_token);
        token_client.transfer(
            &env.current_contract_address(),
            &fee_config.treasury,
            &amount,
        );
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::AccumulatedFees),
            &(accumulated - amount),
        );
        Self::decrease_token_liability(&env, &fee_config.fee_token, amount);
        (FeesWithdrawn {
            amount,
            treasury: fee_config.treasury.clone(),
        })
        .publish(&env);
        Ok(())
    }

    /// Internal: deducts the platform fee from a payment, transfers fee to contract,
    /// updates merchant record and accumulated fees, and returns the net amount.
    pub(crate) fn deduct_fee(
        env: &Env,
        payment_id: u64,
        amount: i128,
        merchant: Address,
        token: &Address,
        customer: &Address,
        currency: Currency,
    ) -> (i128, i128) {
        let config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        let config = match config {
            None => {
                return (amount, 0);
            }
            Some(c) if !c.active => {
                return (amount, 0);
            }
            Some(c) => c,
        };

        if !PaymentContract::is_token_allowed(env, token) {
            return (amount, 0);
        }

        let record = PaymentContract::get_or_default_merchant_fee_record(env, merchant.clone());
        let risk_surcharge_bps =
            PaymentContract::risk_surcharge_bps(env, customer, amount, &currency);
        let effective_bps = (config.fee_bps as u64 + risk_surcharge_bps as u64).min(1000u64) as u32;
        let fee = PaymentContract::compute_fee_amount(
            env,
            amount,
            effective_bps,
            &record.fee_tier,
            config.min_fee,
            config.max_fee,
            0, // risk surcharge already folded into `effective_bps`
        );

        if fee <= 0 {
            return (amount, 0);
        }

        // Apply the merchant's promotional fee waiver (campaign budget cap,
        // per-address usage cap, validity window). The waiver state is persisted
        // here — before any external token transfer — so the counters cannot be
        // re-entered or double-spent by a token hook.
        let waived = PaymentContract::apply_fee_waiver(env, payment_id, &merchant, customer, fee);
        let fee = fee - waived;

        if fee <= 0 {
            // Fully waived: nothing to collect from the customer.
            return (amount, 0);
        }

        let net_amount = amount.saturating_sub(fee);

        // Transfer fee from customer to contract
        let token_client = token::Client::new(env, token);
        let contract_address = env.current_contract_address();
        token_client.transfer_from(&contract_address, customer, &contract_address, &fee);

        // Update accumulated fees
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::AccumulatedFees),
            &(accumulated + fee),
        );
        Self::increase_token_liability(env, token, fee);

        if risk_surcharge_bps > 0 {
            (RiskFeeApplied {
                payment_id,
                base_fee_bps: config.fee_bps,
                risk_surcharge_bps,
                total_fee_bps: effective_bps,
            })
            .publish(env);
        }

        (FeeCollected {
            payment_id,
            fee_amount: fee,
            merchant,
        })
        .publish(env);

        (net_amount, fee)
    }

    /// Computes the fee amount applying the tier discount, adding the
    /// risk-based surcharge, then clamping to min/max.
    pub(crate) fn compute_fee_amount(
        env: &Env,
        amount: i128,
        fee_bps: u32,
        tier: &FeeTier,
        min_fee: i128,
        max_fee: i128,
        risk_surcharge_bps: u32,
    ) -> i128 {
        let discount = PaymentContract::get_tier_discount_bps(tier);
        let effective_bps = fee_bps - (fee_bps * discount) / 10000 + risk_surcharge_bps;
        let raw_fee = fixed_math::mul_div_ceil_or_panic(env, amount, effective_bps as i128, 10000);

        let fee = if min_fee > 0 && raw_fee < min_fee {
            min_fee
        } else {
            raw_fee
        };
        let fee = if max_fee > 0 && fee > max_fee {
            max_fee
        } else {
            fee
        };

        if fee < 0 {
            0
        } else {
            fee
        }
    }

    /// Risk-based fee surcharge (in bps) applied to a payment on top of the
    /// tier/waiver-adjusted platform fee.
    ///
    /// Opt-in: returns 0 unless an admin has explicitly configured a
    /// `RiskFeeConfig`. Both the preview path (`calculate_fee`) and the
    /// deduction path (`deduct_fee`) call this so they stay in sync. Surcharge
    /// components: large amount, new customer (fewer than 3 prior payments),
    /// and high-risk currency (BTC/ETH).
    pub(crate) fn risk_surcharge_bps(env: &Env, customer: &Address, amount: i128, currency: &Currency) -> u32 {
        let config: RiskFeeConfig = match env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RiskFeeConfig))
        {
            Some(c) => c,
            None => return 0,
        };

        let mut surcharge: u32 = 0;

        if amount > config.large_amount_threshold {
            surcharge += config.large_amount_surcharge_bps;
        }

        let customer_payment_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(
                customer.clone(),
            )))
            .unwrap_or(0);
        if customer_payment_count < 3 {
            surcharge += config.new_customer_surcharge_bps;
        }

        match currency {
            Currency::BTC | Currency::ETH => {
                surcharge += config.high_risk_currency_surcharge;
            }
            _ => {}
        }

        surcharge
    }

    pub(crate) fn get_tier_discount_bps(tier: &FeeTier) -> u32 {
        match tier {
            FeeTier::Standard => 0,
            FeeTier::Premium => 750,     // 7.5% discount on fee
            FeeTier::Enterprise => 2000, // 20% discount on fee
        }
    }

    pub(crate) fn get_or_default_merchant_fee_record(env: &Env, merchant: Address) -> MerchantFeeRecord {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::FeeRecord(
                merchant.clone(),
            )))
            .unwrap_or(MerchantFeeRecord {
                merchant,
                total_fees_paid: 0,
                total_volume: 0,
                fee_tier: FeeTier::Standard,
                tier_volume_baseline: 0,
            })
    }

    pub(crate) fn default_tier_thresholds_for_volume() -> [(FeeTier, i128); 2] {
        [
            (FeeTier::Premium, PREMIUM_VOLUME_THRESHOLD),
            (FeeTier::Enterprise, ENTERPRISE_VOLUME_THRESHOLD),
        ]
    }

    pub(crate) fn get_stored_or_default_thresholds(env: &Env) -> Vec<(FeeTier, i128)> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::TierThresholds))
            .unwrap_or_else(|| {
                let defaults = PaymentContract::default_tier_thresholds_for_volume();
                Vec::from_array(env, defaults)
            })
    }

    pub(crate) fn tier_rank(tier: &FeeTier) -> u32 {
        match tier {
            FeeTier::Standard => 0,
            FeeTier::Premium => 1,
            FeeTier::Enterprise => 2,
        }
    }

    pub(crate) fn calculate_tier(env: &Env, total_volume: i128) -> FeeTier {
        let thresholds = PaymentContract::get_stored_or_default_thresholds(env);
        let mut premium_threshold = PREMIUM_VOLUME_THRESHOLD;
        let mut enterprise_threshold = ENTERPRISE_VOLUME_THRESHOLD;
        for pair in thresholds.iter() {
            match pair.0 {
                FeeTier::Standard => {}
                FeeTier::Premium => premium_threshold = pair.1,
                FeeTier::Enterprise => enterprise_threshold = pair.1,
            }
        }

        if total_volume >= enterprise_threshold {
            FeeTier::Enterprise
        } else if total_volume >= premium_threshold {
            FeeTier::Premium
        } else {
            FeeTier::Standard
        }
    }

    pub(crate) fn validate_thresholds(thresholds: &Vec<(FeeTier, i128)>) -> Result<(), Error> {
        if thresholds.len() < 2 || thresholds.len() > 3 {
            return Err(Error::Basic(BasicError::InvalidTierThresholds));
        }

        let mut has_premium = false;
        let mut has_enterprise = false;
        let mut prev_rank: Option<u32> = None;
        let mut prev_value: Option<i128> = None;

        for pair in thresholds.iter() {
            let rank = PaymentContract::tier_rank(&pair.0);
            if let Some(r) = prev_rank {
                if rank <= r {
                    return Err(Error::Basic(BasicError::InvalidTierThresholds));
                }
            }
            if let Some(v) = prev_value {
                if pair.1 <= v {
                    return Err(Error::Basic(BasicError::InvalidTierThresholds));
                }
            }
            if pair.1 < 0 {
                return Err(Error::Basic(BasicError::InvalidTierThresholds));
            }

            match pair.0 {
                FeeTier::Premium => has_premium = true,
                FeeTier::Enterprise => has_enterprise = true,
                FeeTier::Standard => {}
            }
            prev_rank = Some(rank);
            prev_value = Some(pair.1);
        }

        if !has_premium || !has_enterprise {
            return Err(Error::Basic(BasicError::InvalidTierThresholds));
        }
        Ok(())
    }

    pub(crate) fn update_merchant_fee_record_post_completion(
        env: &Env,
        merchant: Address,
        amount: i128,
        fee_amount: i128,
    ) {
        let mut record = PaymentContract::get_or_default_merchant_fee_record(env, merchant.clone());
        record.total_volume += amount;
        record.total_fees_paid += fee_amount;

        // Automatic tier changes are monotonic upgrades only.
        let old_tier = record.fee_tier.clone();
        let volume_for_tier = record
            .total_volume
            .saturating_sub(record.tier_volume_baseline);
        let computed_tier = PaymentContract::calculate_tier(env, volume_for_tier);
        if PaymentContract::tier_rank(&computed_tier) > PaymentContract::tier_rank(&record.fee_tier)
        {
            record.fee_tier = computed_tier.clone();
            (MerchantTierUpgraded {
                merchant: merchant.clone(),
                old_tier,
                new_tier: computed_tier,
            })
            .publish(env);
        }

        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::FeeRecord(merchant)),
            &record,
        );
    }

    // ── FEE WAIVER FUNCTIONS ───────────────────────────────────────────────────

    /// Grants a fee waiver to a merchant, reducing their platform fee by the specified BPS.
    ///
    /// The waiver applies to all future payments until it expires or is revoked, and is
    /// additionally bounded by the promotional campaign's aggregate budget
    /// (`max_total_waived_fee`), a per-address usage cap (`max_uses_per_address`) and a
    /// `valid_from`–`valid_until` time window.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `merchant` - The merchant to grant the waiver to.
    /// * `waiver_bps` - The fee reduction in basis points (0–10000, where 10000 = 100% waiver).
    /// * `campaign_id` - Identifier of the promotional campaign this waiver belongs to.
    /// * `max_total_waived_fee` - Aggregate ceiling of fees the campaign may waive.
    /// * `max_uses_per_address` - Maximum number of waived payments per customer address.
    /// * `valid_from` - The ledger timestamp from which the waiver is active.
    /// * `valid_until` - The ledger timestamp at which the waiver expires.
    /// * `reason` - A human-readable reason for granting the waiver.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized, the BPS value is invalid, or one
    /// of the campaign bounds is invalid.
    #[allow(clippy::too_many_arguments)]
    pub fn grant_fee_waiver(
        env: Env,
        admin: Address,
        merchant: Address,
        waiver_bps: u32,
        campaign_id: u64,
        max_total_waived_fee: i128,
        max_uses_per_address: u32,
        valid_from: u64,
        valid_until: u64,
        reason: String,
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

        // Validate waiver_bps is between 0 and 10000 (100%)
        if let Err(_) = Self::validate_bps(waiver_bps) {
            return Err(Error::Basic(BasicError::InvalidTierThresholds));
        }

        // Campaign bounds: a non-empty budget, at least one permitted use per
        // address, and a well-formed validity window.
        if max_total_waived_fee <= 0 || max_uses_per_address == 0 || valid_from > valid_until {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let waiver = FeeWaiver {
            merchant: merchant.clone(),
            waiver_bps,
            campaign_id,
            max_total_waived_fee,
            accumulated_waived_fee: 0,
            max_uses_per_address,
            valid_from,
            valid_until,
            reason,
            granted_by: admin.clone(),
        };

        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::FeeWaiver(merchant.clone())),
            &waiver,
        );

        (FeeWaiverGranted {
            merchant,
            waiver_bps,
            valid_until,
        })
        .publish(&env);

        Ok(())
    }

    /// Revokes an active fee waiver for a merchant.
    ///
    /// After revocation, the merchant reverts to their standard fee tier.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `merchant` - The merchant whose waiver should be revoked.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized or no waiver exists.
    pub fn revoke_fee_waiver(env: Env, admin: Address, merchant: Address) -> Result<(), Error> {
        admin.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if waiver exists
        let _waiver: FeeWaiver = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::FeeWaiver(
                merchant.clone(),
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))?; // Reuse existing error

        // Remove the waiver
        env.storage()
            .instance()
            .remove(&DataKey::Customer(CustomerDataKey::FeeWaiver(
                merchant.clone(),
            )));

        (FeeWaiverRevoked {
            merchant,
            revoked_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Returns the active fee waiver for a merchant, if any.
    ///
    /// Automatically removes and returns `None` if the waiver has expired, and returns
    /// `None` while the campaign's `valid_from` boundary has not been reached.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    ///
    /// # Returns
    /// `Some(FeeWaiver)` if a valid waiver exists, `None` otherwise.
    pub fn get_fee_waiver(env: Env, merchant: Address) -> Option<FeeWaiver> {
        let waiver: Option<FeeWaiver> =
            env.storage()
                .instance()
                .get(&DataKey::Customer(CustomerDataKey::FeeWaiver(
                    merchant.clone(),
                )));

        // Check if waiver is expired
        if let Some(w) = waiver {
            if env.ledger().timestamp() > w.valid_until {
                // Remove expired waiver and publish expiration event
                env.storage()
                    .instance()
                    .remove(&DataKey::Customer(CustomerDataKey::FeeWaiver(
                        merchant.clone(),
                    )));

                (FeeWaiverExpired { merchant }).publish(&env);
                None
            } else if env.ledger().timestamp() < w.valid_from {
                // Not yet active: keep the record but report no waiver.
                None
            } else {
                Some(w)
            }
        } else {
            None
        }
    }

    /// Computes the effective fee rate for a merchant after applying tier discount and waiver.
    ///
    /// Returns 0 if no fee config exists or fees are inactive.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to compute the effective fee for.
    ///
    /// # Returns
    /// The effective fee in basis points.
    pub fn get_effective_fee_bps(env: Env, merchant: Address) -> u32 {
        // Get base fee configuration
        let config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        let config = match config {
            None => return 0,
            Some(c) if !c.active => return 0,
            Some(c) => c,
        };

        // Get merchant's tier discount
        let record = PaymentContract::get_or_default_merchant_fee_record(&env, merchant.clone());
        let tier_discount = PaymentContract::get_tier_discount_bps(&record.fee_tier);
        let tier_adjusted_bps = config.fee_bps - (config.fee_bps * tier_discount) / 10000;

        // Get waiver discount (only while the campaign still has budget left)
        let waiver = PaymentContract::get_fee_waiver(env.clone(), merchant);
        if let Some(w) = waiver {
            if w.max_total_waived_fee
                .saturating_sub(w.accumulated_waived_fee)
                > 0
            {
                let waiver_adjusted_bps =
                    tier_adjusted_bps - (tier_adjusted_bps * w.waiver_bps) / 10000;
                waiver_adjusted_bps
            } else {
                tier_adjusted_bps
            }
        } else {
            tier_adjusted_bps
        }
    }

    /// Read-only fee-waiver eligibility check shared by the preview path
    /// (`calculate_fee`) and the deduction path (`deduct_fee`).
    ///
    /// Returns the eligible waiver together with the amount it may waive for
    /// `fee`, honouring:
    /// * the `valid_from`/`valid_until` time window,
    /// * the remaining campaign budget (`max_total_waived_fee - accumulated_waived_fee`),
    ///   capping the waiver so a partially exhausted campaign waives only what remains,
    /// * the per-address usage cap (`max_uses_per_address`).
    ///
    /// Returns `None` when no waiver applies.
    pub(crate) fn fee_waiver_eligibility(
        env: &Env,
        merchant: &Address,
        customer: &Address,
        fee: i128,
    ) -> Option<(FeeWaiver, i128)> {
        if fee <= 0 {
            return None;
        }

        let waiver: FeeWaiver =
            env.storage()
                .instance()
                .get(&DataKey::Customer(CustomerDataKey::FeeWaiver(
                    merchant.clone(),
                )))?;

        let now = env.ledger().timestamp();
        if now < waiver.valid_from || now > waiver.valid_until {
            return None;
        }

        let remaining_budget = waiver
            .max_total_waived_fee
            .saturating_sub(waiver.accumulated_waived_fee);
        if remaining_budget <= 0 {
            return None;
        }

        let uses: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::FeeWaiverUses(
                waiver.campaign_id,
                customer.clone(),
            )))
            .unwrap_or(0);
        if uses >= waiver.max_uses_per_address {
            return None;
        }

        let waived = core::cmp::min(
            fee.saturating_mul(waiver.waiver_bps as i128) / 10_000,
            remaining_budget,
        );
        if waived <= 0 {
            return None;
        }

        Some((waiver, waived))
    }

    /// Applies the merchant's active fee waiver for `payment_id`.
    ///
    /// The campaign's `accumulated_waived_fee` and the per-address usage counter are
    /// incremented atomically **before** any external token transfer, the campaign is
    /// automatically deactivated once the budget is exactly consumed, and a
    /// `FeeWaiverApplied` event carrying the remaining budget is emitted.
    ///
    /// Returns the amount waived (0 when no waiver applies).
    pub(crate) fn apply_fee_waiver(
        env: &Env,
        payment_id: u64,
        merchant: &Address,
        customer: &Address,
        fee: i128,
    ) -> i128 {
        let waiver_key = DataKey::Customer(CustomerDataKey::FeeWaiver(merchant.clone()));

        let (waiver, waived) =
            match PaymentContract::fee_waiver_eligibility(env, merchant, customer, fee) {
                Some(v) => v,
                None => {
                    // Deactivate a campaign whose budget is already fully consumed.
                    if let Some(w) = env
                        .storage()
                        .instance()
                        .get::<DataKey, FeeWaiver>(&waiver_key)
                    {
                        if w.max_total_waived_fee
                            .saturating_sub(w.accumulated_waived_fee)
                            <= 0
                        {
                            env.storage().instance().remove(&waiver_key);
                        }
                    }
                    return 0;
                }
            };

        let uses_key = DataKey::Customer(CustomerDataKey::FeeWaiverUses(
            waiver.campaign_id,
            customer.clone(),
        ));
        let uses: u32 = env.storage().instance().get(&uses_key).unwrap_or(0);

        // Effects first: budget and per-address counters are persisted before the
        // caller performs any external token transfer (checks-effects-interactions).
        let mut updated = waiver.clone();
        updated.accumulated_waived_fee = updated.accumulated_waived_fee.saturating_add(waived);
        env.storage().instance().set(&waiver_key, &updated);
        env.storage()
            .instance()
            .set(&uses_key, &(uses.saturating_add(1)));

        let remaining_budget = updated
            .max_total_waived_fee
            .saturating_sub(updated.accumulated_waived_fee);
        if remaining_budget == 0 {
            // Budget fully consumed → campaign deactivated automatically.
            env.storage().instance().remove(&waiver_key);
        }

        (FeeWaiverApplied {
            payment_id,
            campaign_id: updated.campaign_id,
            waived_amount: waived,
            remaining_budget,
        })
        .publish(env);

        waived
    }

    // ── FEE REBATE FUNCTIONS ──────────────────────────────────────────────────

    /// Configures the fee rebate program for merchants.
    ///
    /// When active, merchants accrue a rebate on fees paid above a volume threshold,
    /// which they can later claim via `claim_fee_rebate`.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `config` - The rebate configuration including BPS, threshold volume, and period.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn configure_fee_rebate(
        env: Env,
        admin: Address,
        config: FeeRebateConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        let multisig: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::FeeRebateConfig), &config);
        Ok(())
    }

    /// Returns the current rebate accrual state for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    ///
    /// # Returns
    /// `Some(MerchantRebateAccrual)` if accrual data exists, `None` otherwise.
    pub fn get_rebate_accrual(env: Env, merchant: Address) -> Option<MerchantRebateAccrual> {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::RebateAccrual(merchant)))
    }

    /// Claims the accrued fee rebate for a merchant.
    ///
    /// Transfers the rebate amount from accumulated fees to the merchant and resets the accrual.
    ///
    /// # Arguments
    /// * `merchant` - The merchant claiming the rebate.
    ///
    /// # Returns
    /// The rebate amount transferred on success.
    ///
    /// # Errors
    /// - `RebateConfigNotFound` if the rebate program is not configured or inactive.
    /// - `RebateThresholdNotMet` if no accrual data exists for the merchant.
    /// - `RebateAlreadyClaimed` if the accrued rebate is zero (already claimed).
    pub fn claim_fee_rebate(env: Env, merchant: Address) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        merchant.require_auth();

        let config: FeeRebateConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeRebateConfig))
            .ok_or(Error::Feature(FeatureError::RebateConfigNotFound))?;

        if !config.active {
            return Err(Error::Feature(FeatureError::RebateConfigNotFound));
        }

        let accrual: MerchantRebateAccrual = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::RebateAccrual(
                merchant.clone(),
            )))
            .ok_or(Error::Feature(FeatureError::RebateThresholdNotMet))?;

        if accrual.accrued_rebate == 0 {
            return Err(Error::Feature(FeatureError::RebateAlreadyClaimed));
        }

        let rebate = accrual.accrued_rebate;

        // Deduct from accumulated fees and transfer to merchant
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::AccumulatedFees),
            &(accumulated - rebate),
        );

        let fee_config: FeeConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig))
            .ok_or(Error::Feature(FeatureError::FeeConfigNotFound))?;
        let token_client = token::Client::new(&env, &fee_config.fee_token);
        token_client.transfer(&env.current_contract_address(), &merchant, &rebate);

        // Reset accrual (keep period_start and period_volume, zero out rebate)
        let reset = MerchantRebateAccrual {
            merchant: accrual.merchant,
            accrued_rebate: 0,
            period_start: accrual.period_start,
            period_volume: accrual.period_volume,
        };
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::RebateAccrual(merchant)),
            &reset,
        );

        Ok(rebate)
    }

    pub(crate) fn maybe_accrue_fee_rebate(
        env: &Env,
        merchant: Address,
        payment_amount: i128,
        fee_amount: i128,
    ) {
        let config: Option<FeeRebateConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeRebateConfig));
        let config = match config {
            Some(c) if c.active => c,
            _ => return,
        };

        let now = env.ledger().timestamp();

        let mut accrual: MerchantRebateAccrual = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::RebateAccrual(
                merchant.clone(),
            )))
            .unwrap_or(MerchantRebateAccrual {
                merchant: merchant.clone(),
                accrued_rebate: 0,
                period_start: now,
                period_volume: 0,
            });

        if config.rebate_period_seconds > 0
            && now.saturating_sub(accrual.period_start) >= config.rebate_period_seconds
        {
            accrual.period_start = now;
            accrual.period_volume = 0;
            accrual.accrued_rebate = 0;
        }

        accrual.period_volume = accrual.period_volume.saturating_add(payment_amount);
        if accrual.period_volume >= config.threshold_volume {
            let rebate = fixed_math::mul_div_floor_or_panic(
                env,
                fee_amount,
                config.rebate_bps as i128,
                10000,
            );
            accrual.accrued_rebate = accrual.accrued_rebate.saturating_add(rebate);
        }

        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::RebateAccrual(merchant)),
            &accrual,
        );
    }

    pub(crate) fn rebate_leaf_hash(
        env: &Env,
        pool_id: u64,
        index: u32,
        claimant: &Address,
        amount: i128,
    ) -> BytesN<32> {
        let mut data = Bytes::new(env);
        data.extend_from_slice(b"GRIDPAY_REBATE_V1");
        data.append(&env.current_contract_address().to_xdr(env));
        data.extend_from_array(&pool_id.to_be_bytes());
        data.extend_from_array(&index.to_be_bytes());
        data.append(&claimant.clone().to_xdr(env));
        data.extend_from_array(&amount.to_be_bytes());
        env.crypto().sha256(&data).into()
    }

    pub(crate) fn rebate_hash_pair(env: &Env, a: &BytesN<32>, b: &BytesN<32>) -> BytesN<32> {
        let mut left = a.clone();
        let mut right = b.clone();
        if right.to_array() < left.to_array() {
            core::mem::swap(&mut left, &mut right);
        }
        let mut data = Bytes::from_array(env, &[0x01u8]);
        data.extend_from_array(&left.to_array());
        data.extend_from_array(&right.to_array());
        env.crypto().sha256(&data).into()
    }

    pub(crate) fn verify_rebate_merkle_proof(
        env: &Env,
        leaf: BytesN<32>,
        proof: &Vec<BytesN<32>>,
        root: &BytesN<32>,
    ) -> bool {
        let mut node = leaf;
        for sibling in proof.iter() {
            node = Self::rebate_hash_pair(env, &node, &sibling);
        }
        node == *root
    }

    pub(crate) fn rebate_bitmap_key(pool_id: u64, index: u32) -> DataKey {
        DataKey::State(StateDataKey::RebateClaimedBitmap(pool_id, index / 128))
    }

    pub(crate) fn is_rebate_claimed(env: &Env, pool_id: u64, index: u32) -> bool {
        let key = Self::rebate_bitmap_key(pool_id, index);
        let word: u128 = storage::get_persistent(env, &key).unwrap_or(0);
        let bit = 1u128 << (index % 128);
        word & bit != 0
    }

    pub(crate) fn set_rebate_claimed(env: &Env, pool_id: u64, index: u32) {
        let key = Self::rebate_bitmap_key(pool_id, index);
        let mut word: u128 = storage::get_persistent(env, &key).unwrap_or(0);
        let bit = 1u128 << (index % 128);
        word |= bit;
        storage::set_persistent(env, &key, &word);
    }

    pub fn create_rebate_pool(
        env: Env,
        sponsor: Address,
        token: Address,
        merkle_root: BytesN<32>,
        total_funded: i128,
        expires_at: u64,
    ) -> Result<u64, Error> {
        sponsor.require_auth();
        if total_funded <= 0 {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        let now = env.ledger().timestamp();
        if expires_at <= now {
            return Err(Error::Payment(PaymentError::InvalidScheduleTime));
        }
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(&sponsor, &env.current_contract_address(), &total_funded);

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::RebatePoolCounter))
            .unwrap_or(0);
        let pool_id = counter + 1;
        let pool = RebatePool {
            pool_id,
            sponsor: sponsor.clone(),
            token: token.clone(),
            merkle_root,
            total_funded,
            total_claimed: 0,
            expires_at,
        };
        storage::set_persistent(
            &env,
            &DataKey::State(StateDataKey::RebatePool(pool_id)),
            &pool,
        );
        env.storage()
            .instance()
            .set(&DataKey::State(StateDataKey::RebatePoolCounter), &pool_id);

        RebatePoolCreated {
            pool_id,
            sponsor,
            token,
            total_funded,
            expires_at,
        }
        .publish(&env);
        Ok(pool_id)
    }

    pub fn claim_rebate(
        env: Env,
        claimant: Address,
        pool_id: u64,
        index: u32,
        amount: i128,
        proof: Vec<BytesN<32>>,
    ) -> Result<(), Error> {
        claimant.require_auth();
        if amount <= 0 {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        let pool_key = DataKey::State(StateDataKey::RebatePool(pool_id));
        let mut pool: RebatePool = storage::get_persistent(&env, &pool_key)
            .ok_or(Error::Feature(FeatureError::RebatePoolNotFound))?;
        let now = env.ledger().timestamp();
        if now > pool.expires_at {
            return Err(Error::Feature(FeatureError::RebatePoolNotExpired));
        }
        if Self::is_rebate_claimed(&env, pool_id, index) {
            return Err(Error::Feature(FeatureError::RebateClaimed));
        }
        let leaf = Self::rebate_leaf_hash(&env, pool_id, index, &claimant, amount);
        if !Self::verify_rebate_merkle_proof(&env, leaf, &proof, &pool.merkle_root) {
            return Err(Error::Feature(FeatureError::InvalidRebateProof));
        }
        let next_claimed = pool.total_claimed.saturating_add(amount);
        if next_claimed > pool.total_funded {
            return Err(Error::Feature(FeatureError::RebatePoolInsufficientFunds));
        }

        Self::set_rebate_claimed(&env, pool_id, index);
        pool.total_claimed = next_claimed;
        storage::set_persistent(&env, &pool_key, &pool);
        let token_client = token::Client::new(&env, &pool.token);
        token_client.transfer(&env.current_contract_address(), &claimant, &amount);

        RebateClaimed {
            pool_id,
            claimant,
            index,
            amount,
        }
        .publish(&env);
        Ok(())
    }

    pub fn reclaim_expired_rebate_pool(
        env: Env,
        sponsor: Address,
        pool_id: u64,
    ) -> Result<i128, Error> {
        sponsor.require_auth();
        let pool_key = DataKey::State(StateDataKey::RebatePool(pool_id));
        let mut pool: RebatePool = storage::get_persistent(&env, &pool_key)
            .ok_or(Error::Feature(FeatureError::RebatePoolNotFound))?;
        if pool.sponsor != sponsor {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let now = env.ledger().timestamp();
        if now <= pool.expires_at {
            return Err(Error::Feature(FeatureError::RebatePoolNotExpired));
        }
        let remaining = pool.total_funded.saturating_sub(pool.total_claimed);
        if remaining <= 0 {
            return Err(Error::Feature(FeatureError::RebatePoolInsufficientFunds));
        }
        pool.total_claimed = pool.total_funded;
        storage::set_persistent(&env, &pool_key, &pool);
        let token_client = token::Client::new(&env, &pool.token);
        token_client.transfer(&env.current_contract_address(), &sponsor, &remaining);

        RebatePoolReclaimed {
            pool_id,
            sponsor,
            amount: remaining,
        }
        .publish(&env);
        Ok(remaining)
    }

    pub(crate) fn validate_batch_size(len: u32) -> Result<(), Error> {
        const MAX_BATCH_SIZE: u32 = 50;
        if len == 0 || len > MAX_BATCH_SIZE {
            return Err(Error::Basic(BasicError::InvalidBatchSize));
        }
        Ok(())
    }

    /// Creates multiple payments in a single transaction.
    ///
    /// Each unique customer in the batch must authorize the transaction. Individual
    /// payment failures do not revert the entire batch — results are returned per entry.
    ///
    /// # Arguments
    /// * `entries` - A vector of `BatchPaymentEntry` structs describing each payment.
    ///
    /// # Returns
    /// A vector of `BatchResult` indicating success/failure for each entry.
    ///
    /// # Errors
    /// - `InvalidBatchSize` if the batch is empty or exceeds 50 entries.
    /// - `ContractPaused` if the contract is paused.
    pub fn create_batch_payment(
        env: Env,
        entries: Vec<BatchPaymentEntry>,
    ) -> Result<Vec<BatchResult>, Error> {
        Self::require_not_paused(&env, "create_batch_payment")?;
        PaymentContract::validate_batch_size(entries.len())?;

        // Require auth for all unique customers in the batch
        let mut seen_customers: Vec<Address> = Vec::new(&env);
        for entry in entries.iter() {
            if !seen_customers.contains(&entry.customer) {
                entry.customer.require_auth();
                seen_customers.push_back(entry.customer.clone());
            }
        }

        let mut results = Vec::new(&env);

        for entry in entries.iter() {
            let result = PaymentContract::do_create_payment(
                &env,
                entry.customer.clone(),
                entry.merchant.clone(),
                entry.amount,
                entry.token.clone(),
                entry.currency.clone(),
                entry.expiration_duration,
                entry.metadata.clone(),
            );

            match result {
                Ok(payment_id) => {
                    results.push_back(BatchResult {
                        payment_id,
                        success: true,
                        error_code: None,
                    });
                }
                Err(e) => {
                    results.push_back(BatchResult {
                        payment_id: 0,
                        success: false,
                        error_code: Some(e.to_u32()),
                    });
                }
            }
        }

        Ok(results)
    }

    /// Completes multiple payments in a single transaction.
    ///
    /// Only admin (multisig) users may call this. Each payment is individually
    /// completed — failures do not revert the batch.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the batch completion.
    /// * `payment_ids` - A vector of payment IDs to complete.
    ///
    /// # Returns
    /// A vector of `BatchResult` indicating success/failure for each payment.
    ///
    /// # Errors
    /// - `InvalidBatchSize` if the batch is empty or exceeds 50 entries.
    /// - `Unauthorized` if the caller is not a multisig admin.
    /// - `ContractPaused` if the contract is paused.
    pub fn complete_batch_payment(
        env: Env,
        admin: Address,
        payment_ids: Vec<u64>,
    ) -> Result<Vec<BatchResult>, Error> {
        Self::require_not_paused(&env, "complete_batch_payment")?;
        admin.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        PaymentContract::validate_batch_size(payment_ids.len())?;

        let mut results = Vec::new(&env);

        for payment_id in payment_ids.iter() {
            let result = PaymentContract::do_complete_payment(&env, payment_id);

            match result {
                Ok(()) => {
                    results.push_back(BatchResult {
                        payment_id,
                        success: true,
                        error_code: None,
                    });
                }
                Err(e) => {
                    results.push_back(BatchResult {
                        payment_id,
                        success: false,
                        error_code: Some(e.to_u32()),
                    });
                }
            }
        }

        Ok(results)
    }

    /// Cancels multiple payments in a single transaction.
    ///
    /// The caller must be authorized for each payment (customer, merchant, or admin).
    /// Individual cancellation failures do not revert the batch.
    ///
    /// # Arguments
    /// * `caller` - The address authorizing the cancellations.
    /// * `payment_ids` - A vector of payment IDs to cancel.
    ///
    /// # Returns
    /// A vector of `BatchResult` indicating success/failure for each payment.
    ///
    /// # Errors
    /// - `InvalidBatchSize` if the batch is empty or exceeds 50 entries.
    /// - `ContractPaused` if the contract is paused.
    pub fn cancel_batch_payment(
        env: Env,
        caller: Address,
        payment_ids: Vec<u64>,
    ) -> Result<Vec<BatchResult>, Error> {
        Self::require_not_paused(&env, "cancel_batch_payment")?;
        caller.require_auth();

        PaymentContract::validate_batch_size(payment_ids.len())?;

        let mut results = Vec::new(&env);

        for payment_id in payment_ids.iter() {
            let result = PaymentContract::do_cancel_payment(&env, caller.clone(), payment_id);

            match result {
                Ok(()) => {
                    results.push_back(BatchResult {
                        payment_id,
                        success: true,
                        error_code: None,
                    });
                }
                Err(e) => {
                    results.push_back(BatchResult {
                        payment_id,
                        success: false,
                        error_code: Some(e.to_u32()),
                    });
                }
            }
        }

        Ok(results)
    }

    /// Creates a batch of payments atomically with aggregated transfers.
    ///
    /// Validates each entry (currency, metadata, sanctions, rate limits, spend limits),
    /// creates payment records, and executes token transfers. Transfers to merchants
    /// are aggregated by token/merchant pair for gas efficiency.
    ///
    /// # Arguments
    /// * `admin` - Admin address initiating the batch (must be a multi-sig admin).
    /// * `entries` - Vector of `BatchPaymentEntry` items to process.
    ///
    /// # Returns
    /// A vector of `BatchResult` indicating success/failure and payment ID for each entry.
    ///
    /// # Errors
    /// Returns an error if the contract is paused, admin is unauthorized,
    /// or the batch size exceeds the configured maximum.
    pub fn create_payment_batch_optimized(
        env: Env,
        admin: Address,
        entries: Vec<BatchPaymentEntry>,
    ) -> Result<Vec<BatchResult>, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "create_payment_batch_optimized")?;
        admin.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        PaymentContract::validate_batch_size(entries.len())?;

        // Require auth for all unique customers in the batch
        let mut seen_customers: Vec<Address> = Vec::new(&env);
        for entry in entries.iter() {
            if !seen_customers.contains(&entry.customer) {
                entry.customer.require_auth();
                seen_customers.push_back(entry.customer.clone());
            }
        }

        let mut results = Vec::new(&env);
        let mut groups: Vec<(Address, Address, i128)> = Vec::new(&env);

        for entry in entries.iter() {
            // Validate currency
            if !PaymentContract::is_valid_currency(&entry.currency) {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(Error::Basic(BasicError::InvalidCurrency).to_u32()),
                });
                continue;
            }

            // Validate metadata size
            if entry.metadata.len() > MAX_METADATA_SIZE {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(Error::Basic(BasicError::MetadataTooLarge).to_u32()),
                });
                continue;
            }

            // Enforce sanctions/flag checks
            if PaymentContract::is_address_flagged(env.clone(), entry.customer.clone())
                && !PaymentContract::is_allowlisted(&env, &entry.customer)
            {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(Error::Basic(BasicError::AddressFlagged).to_u32()),
                });
                continue;
            }

            // Check rate limits
            if let Err(e) =
                PaymentContract::check_rate_limit_internal(&env, &entry.customer, entry.amount)
            {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(e.to_u32()),
                });
                continue;
            }

            // Check merchant rate limits
            if let Err(e) =
                PaymentContract::check_merchant_rate_limit(&env, &entry.merchant, entry.amount)
            {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(e.to_u32()),
                });
                continue;
            }

            // Check customer spend limit
            if let Err(e) =
                PaymentContract::check_and_update_spend_limit(&env, &entry.customer, entry.amount)
            {
                results.push_back(BatchResult {
                    payment_id: 0,
                    success: false,
                    error_code: Some(e.to_u32()),
                });
                continue;
            }

            // Create payment record
            let counter: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Payment(PaymentKey::Counter))
                .unwrap_or(0);
            let payment_id = counter + 1;

            let current_timestamp = env.ledger().timestamp();
            let expires_at = if entry.expiration_duration > 0 {
                current_timestamp + entry.expiration_duration
            } else {
                0
            };

            let payment = Payment {
                id: payment_id,
                customer: entry.customer.clone(),
                merchant: entry.merchant.clone(),
                amount: entry.amount,
                token: entry.token.clone(),
                currency: entry.currency.clone(),
                status: PaymentStatus::Completed, // optimized batch: create + complete in one call
                created_at: current_timestamp,
                expires_at,
                metadata: entry.metadata.clone(),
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
                    entry.customer.clone(),
                )))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::Payments(
                    entry.customer.clone(),
                    customer_count,
                )),
                &payment_id,
            );
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::PaymentCount(entry.customer.clone())),
                &(customer_count + 1),
            );

            // Index by merchant
            let merchant_count: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                    entry.merchant.clone(),
                )))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::Payments(
                    entry.merchant.clone(),
                    merchant_count,
                )),
                &payment_id,
            );
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::PaymentCount(entry.merchant.clone())),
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
                        entry.merchant.clone(),
                        page_num,
                    )))
                    .unwrap_or_else(|| Vec::new(&env));
                page.push_back(payment_id);
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                        entry.merchant.clone(),
                        page_num,
                    )),
                    &page,
                );
            }

            // Deduct fee
            let (net_amount, fee_amount) = PaymentContract::deduct_fee(
                &env,
                payment_id,
                entry.amount,
                entry.merchant.clone(),
                &entry.token,
                &entry.customer,
                entry.currency.clone(),
            );

            // Pull merchant proceeds into the contract, then settle to merchant.
            let token_client = token::Client::new(&env, &entry.token);
            let contract_address = env.current_contract_address();
            token_client.transfer_from(
                &contract_address,
                &entry.customer,
                &contract_address,
                &net_amount,
            );

            PaymentContract::settle_or_accumulate(
                &env,
                entry.merchant.clone(),
                entry.token.clone(),
                net_amount,
            )?;

            // Update merchant fee record
            PaymentContract::update_merchant_fee_record_post_completion(
                &env,
                entry.merchant.clone(),
                entry.amount,
                fee_amount,
            );

            // Update analytics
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
            analytics.total_payments_completed += 1;
            env.storage()
                .instance()
                .set(&DataKey::Feature(FeatureKey::PaymentAnalytics), &analytics);
            let mut m_analytics: MerchantAnalytics = env
                .storage()
                .instance()
                .get(&DataKey::Merchant(MerchantDataKey::Analytics(
                    entry.merchant.clone(),
                )))
                .unwrap_or(MerchantAnalytics {
                    total_payments: 0,
                    total_volume: 0,
                    total_completed: 0,
                    total_cancelled: 0,
                    total_refunded: 0,
                    total_refunded_volume: 0,
                });
            m_analytics.total_completed += 1;
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::Analytics(entry.merchant.clone())),
                &m_analytics,
            );

            // Add to group
            let mut found = false;
            for i in 0..groups.len() {
                let (t, m, sum) = groups.get(i).unwrap();
                if t == entry.token && m == entry.merchant {
                    groups.set(i, (t, m, sum + net_amount));
                    found = true;
                    break;
                }
            }
            if !found {
                groups.push_back((entry.token.clone(), entry.merchant.clone(), net_amount));
            }

            results.push_back(BatchResult {
                payment_id,
                success: true,
                error_code: None,
            });
        }

        Ok(results)
    }

    /// Estimates the gas cost for executing a batch payment operation.
    ///
    /// Uses a rough heuristic based on entry count and unique token/merchant groups.
    ///
    /// # Arguments
    /// * `entries` - The batch payment entries to estimate gas for.
    ///
    /// # Returns
    /// Estimated gas units as a `u32`.
    pub fn get_batch_gas_estimate(env: Env, entries: Vec<BatchPaymentEntry>) -> u32 {
        // Estimate based on number of entries and groups
        let mut groups: Vec<(Address, Address)> = Vec::new(&env);
        for entry in entries.iter() {
            let mut found = false;
            for g in groups.iter() {
                if g.0 == entry.token && g.1 == entry.merchant {
                    found = true;
                    break;
                }
            }
            if !found {
                groups.push_back((entry.token.clone(), entry.merchant.clone()));
            }
        }
        // Rough estimate: base cost + per entry + per group
        1000 + (entries.len() as u32) * 500 + (groups.len() as u32) * 300
    }

    /// Creates a conditional payment that is only completed when a specified condition is met.
    ///
    /// The payment is created in `Pending` status and stored with its condition.
    /// The condition can be time-based, oracle-based, or cross-contract state-based.
    ///
    /// # Arguments
    /// * `customer` - The customer initiating the payment (must authorize).
    /// * `merchant` - The merchant receiving the payment.
    /// * `amount` - Payment amount in base token units.
    /// * `token` - Address of the token contract.
    /// * `currency` - Currency enum for the payment.
    /// * `expiration_duration` - Seconds until the payment expires (0 for no expiration).
    /// * `metadata` - Optional descriptive metadata string.
    /// * `condition` - The `ConditionType` that must be satisfied to complete payment.
    ///
    /// # Returns
    /// The payment ID on success.
    ///
    /// # Errors
    /// Returns an error if the base payment creation fails.
    pub fn create_conditional_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
        condition: ConditionType,
    ) -> Result<u64, Error> {
        customer.require_auth();

        // Create the base payment first
        let payment_id = PaymentContract::do_create_payment(
            &env,
            customer.clone(),
            merchant.clone(),
            amount,
            token.clone(),
            currency,
            expiration_duration,
            metadata,
        )?;

        // Create the conditional payment
        let conditional_payment = ConditionalPayment {
            payment_id,
            condition: condition.clone(),
            condition_met: false,
            evaluated_at: None,
        };

        env.storage().instance().set(
            &DataKey::State(StateDataKey::ConditionalPayment(payment_id)),
            &conditional_payment,
        );

        // Publish event with condition type
        let condition_type_str = match &condition {
            ConditionType::TimestampAfter(_) => String::from_str(&env, "TimestampAfter"),
            ConditionType::TimestampBefore(_) => String::from_str(&env, "TimestampBefore"),
            ConditionType::OraclePrice(_, _, _, _) => String::from_str(&env, "OraclePrice"),
            ConditionType::CrossContractState(_, _) => String::from_str(&env, "CrossContractState"),
        };

        (ConditionalPaymentCreated {
            payment_id,
            condition_type: condition_type_str,
        })
        .publish(&env);

        // Funds are now held: storage must outlive the payment's deadline.
        Self::keep_payment_alive(&env, payment_id);

        Ok(payment_id)
    }
}
