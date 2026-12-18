//! PaymentContract entry points and helpers, part 5 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    /// Evaluates the condition of a conditional payment and caches the result.
    ///
    /// For time-based conditions, compares the current ledger timestamp against
    /// the target. For cross-contract conditions, invokes the target contract
    /// to retrieve its state hash. Oracle conditions are not yet supported.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the conditional payment to evaluate.
    ///
    /// # Returns
    /// `true` if the condition is met, `false` otherwise.
    ///
    /// # Errors
    /// Returns an error if the conditional payment is not found or if
    /// oracle/cross-contract evaluation fails.
    pub fn evaluate_condition(env: Env, payment_id: u64) -> Result<bool, Error> {
        let mut conditional_payment: ConditionalPayment = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ConditionalPayment(
                payment_id,
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        // Return cached result if already evaluated
        if let Some(_evaluated_at) = conditional_payment.evaluated_at {
            return Ok(conditional_payment.condition_met);
        }

        let current_timestamp = env.ledger().timestamp();
        let condition_met = match &conditional_payment.condition {
            ConditionType::TimestampAfter(timestamp) => current_timestamp > *timestamp,
            ConditionType::TimestampBefore(timestamp) => current_timestamp < *timestamp,
            ConditionType::OraclePrice(_oracle_contract, _asset, _threshold, _comparison) => {
                // Mock oracle call - in real implementation this would call the oracle contract
                // For now, return false to indicate oracle call failed
                return Err(Error::Basic(BasicError::OracleCallFailed));
            }
            ConditionType::CrossContractState(target_contract, expected_state_hash) => {
                let fetched = env
                    .try_invoke_contract::<BytesN<32>, Error>(
                        target_contract,
                        &Symbol::new(&env, "get_state_hash"),
                        Vec::new(&env),
                    )
                    .map_err(|_| Error::Feature(FeatureError::ConditionEvaluationFailed))?
                    .map_err(|_| Error::Feature(FeatureError::ConditionEvaluationFailed))?;
                fetched == *expected_state_hash
            }
        };

        // Cache the result
        conditional_payment.condition_met = condition_met;
        conditional_payment.evaluated_at = Some(current_timestamp);

        env.storage().instance().set(
            &DataKey::State(StateDataKey::ConditionalPayment(payment_id)),
            &conditional_payment,
        );

        (ConditionEvaluated {
            payment_id,
            met: condition_met,
            evaluated_at: current_timestamp,
        })
        .publish(&env);

        Ok(condition_met)
    }

    /// Completes a conditional payment after evaluating its condition.
    ///
    /// Only an admin can call this function. The payment must be in `Pending` status,
    /// not expired, and the condition must evaluate to `true`.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `payment_id` - The ID of the conditional payment to complete.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the admin is unauthorized, payment not found,
    /// already processed, expired, or condition not met.
    pub fn complete_conditional_payment(
        env: Env,
        admin: Address,
        payment_id: u64,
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

        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        // Check if conditional payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::ConditionalPayment(
                payment_id,
            )))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        // Check if payment is expired
        if PaymentContract::is_payment_expired(&env, payment_id) {
            return Err(Error::Payment(PaymentError::Expired));
        }

        // Evaluate condition
        let condition_met = PaymentContract::evaluate_condition(env.clone(), payment_id)?;
        if !condition_met {
            return Err(Error::Feature(FeatureError::ConditionNotMet));
        }

        // Complete the payment
        PaymentContract::do_complete_payment(&env, payment_id)?;

        Ok(())
    }

    /// Executes a conditional payment if its condition is met.
    ///
    /// Unlike `complete_conditional_payment`, this can be called by anyone.
    /// It evaluates the condition and completes the payment atomically.
    /// If already completed, it returns `Ok(())` silently.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the conditional payment.
    ///
    /// # Returns
    /// `Ok(())` on success or if already completed.
    ///
    /// # Errors
    /// Returns an error if the payment is not found, not in pending status,
    /// or the condition is not met.
    pub fn execute_if_condition_met(env: Env, payment_id: u64) -> Result<(), Error> {
        if !env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::ConditionalPayment(
                payment_id,
            )))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }
        let payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status == PaymentStatus::Completed {
            return Ok(());
        }
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let condition_met = PaymentContract::evaluate_condition(env.clone(), payment_id)?;
        if !condition_met {
            return Err(Error::Feature(FeatureError::ConditionNotMet));
        }
        PaymentContract::do_complete_payment(&env, payment_id)
    }

    /// Retrieves the conditional payment record for a given payment ID.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the conditional payment.
    ///
    /// # Returns
    /// The `ConditionalPayment` record.
    ///
    /// # Errors
    /// Returns `PaymentError::NotFound` if no conditional payment exists.
    pub fn get_conditional_payment(env: Env, payment_id: u64) -> Result<ConditionalPayment, Error> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::ConditionalPayment(
                payment_id,
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))
    }

    // ── ANALYTICS FUNCTIONS ────────────────────────────────────────────────

    /// Returns the global payment analytics for the entire platform.
    ///
    /// # Returns
    /// A `PaymentAnalytics` struct with aggregate counts and volume totals.
    /// Returns zeroed defaults if no analytics data has been recorded.
    pub fn get_payment_analytics(env: Env) -> PaymentAnalytics {
        env.storage()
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
            })
    }

    /// Returns analytics data for a specific merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query analytics for.
    ///
    /// # Returns
    /// A `MerchantAnalytics` struct with per-merchant payment counts and volume.
    /// Returns zeroed defaults if no analytics data exists for this merchant.
    pub fn get_merchant_analytics(env: Env, merchant: Address) -> MerchantAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::Analytics(merchant)))
            .unwrap_or(MerchantAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_completed: 0,
                total_cancelled: 0,
                total_refunded: 0,
                total_refunded_volume: 0,
            })
    }

    /// Returns the total transaction volume for a specific merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address.
    ///
    /// # Returns
    /// Total volume as `i128`.
    pub fn get_merchant_total_volume(env: Env, merchant: Address) -> i128 {
        PaymentContract::get_merchant_analytics(env, merchant).total_volume
    }

    /// Returns analytics data for a specific customer.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query analytics for.
    ///
    /// # Returns
    /// A `CustomerAnalytics` struct with payment counts, volume, and behavioral metrics.
    pub fn get_customer_analytics(env: Env, customer: Address) -> CustomerAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::Analytics(customer)))
            .unwrap_or(PaymentContract::default_customer_analytics())
    }

    /// Returns the top merchants by volume for a given customer, up to the specified limit.
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    /// * `limit` - Maximum number of merchants to return.
    ///
    /// # Returns
    /// A vector of `(Address, i128)` tuples representing (merchant, total_volume),
    /// sorted by descending volume.
    pub fn get_customer_top_merchants(
        env: Env,
        customer: Address,
        limit: u32,
    ) -> Vec<(Address, i128)> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::MerchantCount(
                customer.clone(),
            )))
            .unwrap_or(0);

        let mut pairs: Vec<(Address, i128)> = Vec::new(&env);
        for i in 0..count {
            if let Some(merchant) =
                env.storage()
                    .instance()
                    .get::<DataKey, Address>(&DataKey::Customer(CustomerDataKey::MerchantList(
                        customer.clone(),
                        i,
                    )))
            {
                let vol: i128 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Customer(CustomerDataKey::MerchantVolume(
                        customer.clone(),
                        merchant.clone(),
                    )))
                    .unwrap_or(0);
                pairs.push_back((merchant, vol));
            }
        }

        // Select top `limit` by descending volume (selection without in-place swap)
        let result_len = core::cmp::min(pairs.len(), limit);
        let mut result: Vec<(Address, i128)> = Vec::new(&env);
        let mut selected: Vec<bool> = Vec::new(&env);
        for _ in 0..pairs.len() {
            selected.push_back(false);
        }

        for _ in 0..result_len {
            let mut best_idx: u32 = 0;
            let mut best_vol: i128 = -1;
            for j in 0..pairs.len() {
                if !selected.get(j).unwrap_or(true) {
                    let vol = pairs.get(j).map(|(_, v)| v).unwrap_or(0);
                    if vol > best_vol {
                        best_vol = vol;
                        best_idx = j;
                    }
                }
            }
            if best_vol >= 0 {
                result.push_back(pairs.get(best_idx).unwrap());
                selected.set(best_idx, true);
            }
        }
        result
    }

    /// Returns the total spending volume for a customer in a specific month.
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    /// * `month_timestamp` - Unix timestamp representing the start of the month.
    ///
    /// # Returns
    /// Volume as `i128` for the specified month. Returns 0 if no data exists.
    pub fn get_customer_monthly_volume(env: Env, customer: Address, month_timestamp: u64) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::MonthlyVolume(
                customer,
                month_timestamp,
            )))
            .unwrap_or(0)
    }

    /// Returns hourly analytics buckets for a merchant within a time range.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address.
    /// * `from` - Start timestamp (inclusive).
    /// * `to` - End timestamp (exclusive).
    ///
    /// # Returns
    /// A vector of `AnalyticsBucket` for each hour that has recorded data.
    ///
    /// # Errors
    /// Returns an error if `from >= to`.
    pub fn get_merchant_analytics_range(
        env: Env,
        merchant: Address,
        from: u64,
        to: u64,
    ) -> Result<Vec<AnalyticsBucket>, Error> {
        if from >= to {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        let mut out = Vec::new(&env);
        let mut bucket_start = PaymentContract::hour_bucket_start(from);
        while bucket_start < to {
            if let Some(bucket) =
                env.storage()
                    .instance()
                    .get::<DataKey, AnalyticsBucket>(&DataKey::Merchant(
                        MerchantDataKey::AnalyticsBucket(merchant.clone(), bucket_start),
                    ))
            {
                out.push_back(bucket);
            }
            bucket_start += 3600;
        }
        Ok(out)
    }

    /// Returns the platform-wide daily analytics bucket for a given day.
    ///
    /// # Arguments
    /// * `day_timestamp` - Any timestamp within the target day.
    ///
    /// # Returns
    /// An `AnalyticsBucket` with aggregated daily metrics (payments, volume, refunds, failures).
    pub fn get_platform_analytics_daily(env: Env, day_timestamp: u64) -> AnalyticsBucket {
        let day_start = PaymentContract::day_bucket_start(day_timestamp);
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PlatformAnalyticsDaily(
                day_start,
            )))
            .unwrap_or(AnalyticsBucket {
                bucket_start: day_start,
                bucket_end: day_start + 86400,
                total_payments: 0,
                total_volume: 0,
                total_refunds: 0,
                failed_count: 0,
            })
    }

    /// Returns the top merchants across the platform by total volume.
    ///
    /// # Arguments
    /// * `limit` - Maximum number of merchants to return.
    ///
    /// # Returns
    /// A vector of `(Address, i128)` tuples representing (merchant, total_volume),
    /// sorted by descending volume.
    pub fn get_top_merchants_by_volume(env: Env, limit: u32) -> Vec<(Address, i128)> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::GlobalMerchantCount))
            .unwrap_or(0);
        let mut pairs: Vec<(Address, i128)> = Vec::new(&env);
        for i in 0..count {
            if let Some(merchant) = env
                .storage()
                .instance()
                .get::<DataKey, Address>(&DataKey::Merchant(MerchantDataKey::GlobalList(i)))
            {
                let analytics =
                    PaymentContract::get_merchant_analytics(env.clone(), merchant.clone());
                pairs.push_back((merchant, analytics.total_volume));
            }
        }

        let result_len = core::cmp::min(pairs.len(), limit);
        let mut result: Vec<(Address, i128)> = Vec::new(&env);
        let mut selected: Vec<bool> = Vec::new(&env);
        for _ in 0..pairs.len() {
            selected.push_back(false);
        }
        for _ in 0..result_len {
            let mut best_idx: u32 = 0;
            let mut best_vol: i128 = i128::MIN;
            for j in 0..pairs.len() {
                if !selected.get(j).unwrap_or(true) {
                    let vol = pairs.get(j).map(|(_, v)| v).unwrap_or(0);
                    if vol > best_vol {
                        best_vol = vol;
                        best_idx = j;
                    }
                }
            }
            if best_vol != i128::MIN {
                result.push_back(pairs.get(best_idx).unwrap());
                selected.set(best_idx, true);
            }
        }
        result
    }

    pub(crate) fn hour_bucket_start(ts: u64) -> u64 {
        (ts / 3600) * 3600
    }

    pub(crate) fn day_bucket_start(ts: u64) -> u64 {
        (ts / 86400) * 86400
    }

    pub(crate) fn update_merchant_bucket(
        env: &Env,
        merchant: Address,
        ts: u64,
        payment_delta: u64,
        volume_delta: i128,
        refund_delta: i128,
        failed_delta: u64,
    ) {
        let bucket_start = PaymentContract::hour_bucket_start(ts);
        let mut bucket: AnalyticsBucket = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::AnalyticsBucket(
                merchant.clone(),
                bucket_start,
            )))
            .unwrap_or(AnalyticsBucket {
                bucket_start,
                bucket_end: bucket_start + 3600,
                total_payments: 0,
                total_volume: 0,
                total_refunds: 0,
                failed_count: 0,
            });
        bucket.total_payments += payment_delta;
        bucket.total_volume += volume_delta;
        bucket.total_refunds += refund_delta;
        bucket.failed_count += failed_delta;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::AnalyticsBucket(merchant, bucket_start)),
            &bucket,
        );
    }

    pub(crate) fn update_platform_daily_bucket(
        env: &Env,
        ts: u64,
        volume_delta: i128,
        refund_delta: i128,
        failed_delta: u64,
    ) {
        let day_start = PaymentContract::day_bucket_start(ts);
        let mut bucket: AnalyticsBucket = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PlatformAnalyticsDaily(
                day_start,
            )))
            .unwrap_or(AnalyticsBucket {
                bucket_start: day_start,
                bucket_end: day_start + 86400,
                total_payments: 0,
                total_volume: 0,
                total_refunds: 0,
                failed_count: 0,
            });
        if volume_delta > 0 {
            bucket.total_payments += 1;
        }
        bucket.total_volume += volume_delta;
        bucket.total_refunds += refund_delta;
        bucket.failed_count += failed_delta;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PlatformAnalyticsDaily(day_start)),
            &bucket,
        );
    }

    pub(crate) fn default_customer_analytics() -> CustomerAnalytics {
        CustomerAnalytics {
            total_payments: 0,
            total_volume: 0,
            total_refunds: 0,
            avg_transaction_size: 0,
            peak_hour: 0,
            top_merchant: None,
            top_merchant_volume: 0,
            first_payment_at: 0,
            last_payment_at: 0,
        }
    }

    // ── PAUSE FUNCTIONS ────────────────────────────────────────────────────

    /// Pauses the entire contract, blocking all guarded functions.
    ///
    /// Only callable by a multi-sig admin. Records the pause event
    /// in the pause history for audit purposes.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `reason` - Human-readable reason for pausing.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// Alias for pause_contract to pause all operations.
    pub fn pause(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        Self::pause_contract(env, admin, reason)
    }

    pub fn pause_contract(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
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
            .get(&DataKey::State(StateDataKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: String::from_str(&env, "global"),
            paused: true,
            changed_by: admin.clone(),
            changed_at: now,
            reason: reason.clone(),
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryEntry(history_count)),
            &entry,
        );
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryCount),
            &(history_count + 1),
        );
        (ContractPausedEvent {
            paused_by: admin,
            reason,
            paused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Unpauses the entire contract, re-enabling all guarded functions.
    ///
    /// Only callable by a multi-sig admin. Records the unpause event
    /// in the pause history for audit purposes.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an authorized admin.
    pub fn unpause_contract(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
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
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: String::from_str(&env, "global"),
            paused: false,
            changed_by: admin.clone(),
            changed_at: now,
            reason: String::from_str(&env, ""),
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryEntry(history_count)),
            &entry,
        );
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryCount),
            &(history_count + 1),
        );
        (ContractUnpausedEvent {
            unpaused_by: admin,
            unpaused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Pauses a specific function, preventing it from being called.
    ///
    /// Only callable by a multi-sig admin. The operation is idempotent;
    /// pausing an already-paused function is a no-op.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `function_name` - The name of the function to pause.
    /// * `reason` - Human-readable reason for the pause.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an authorized admin.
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
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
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
        // Idempotent: only add if not already in list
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
            .get(&DataKey::State(StateDataKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: function_name.clone(),
            paused: true,
            changed_by: admin.clone(),
            changed_at: now,
            reason: reason.clone(),
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryEntry(history_count)),
            &entry,
        );
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryCount),
            &(history_count + 1),
        );
        (FunctionPausedEvent {
            function_name,
            paused_by: admin,
            reason,
        })
        .publish(&env);
        Ok(())
    }

    /// Unpauses a specific function, allowing it to be called again.
    ///
    /// Only callable by a multi-sig admin. Records the unpause event
    /// in the pause history.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `function_name` - The name of the function to unpause.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an authorized admin.
    pub fn unpause_function(env: Env, admin: Address, function_name: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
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
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: function_name.clone(),
            paused: false,
            changed_by: admin.clone(),
            changed_at: now,
            reason: String::from_str(&env, ""),
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryEntry(history_count)),
            &entry,
        );
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PauseHistoryCount),
            &(history_count + 1),
        );
        (FunctionUnpausedEvent {
            function_name,
            unpaused_by: admin,
        })
        .publish(&env);
        Ok(())
    }

    /// Pause a merchant account, blocking all new subscriptions and recurring payments.
    pub fn pause_merchant(env: Env, admin: Address, merchant: Address) -> Result<(), Error> {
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
            &DataKey::Merchant(MerchantDataKey::MerchantPaused(merchant.clone())),
            &true,
        );
        Ok(())
    }

    /// Unpause a merchant account, allowing new subscriptions and recurring payments.
    pub fn unpause_merchant(env: Env, admin: Address, merchant: Address) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .remove(&DataKey::Merchant(MerchantDataKey::MerchantPaused(
                merchant,
            )));
        Ok(())
    }

    /// Returns the current global pause state of the contract.
    ///
    /// # Returns
    /// A `PauseState` struct indicating whether the contract is globally paused,
    /// which individual functions are paused, and who/when it was paused.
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

    /// Checks whether a specific function is currently paused.
    ///
    /// Returns `true` if the contract is globally paused or if the given
    /// function name is in the paused functions list.
    ///
    /// # Arguments
    /// * `function_name` - The name of the function to check.
    ///
    /// # Returns
    /// `true` if the function is paused, `false` otherwise.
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

    /// Sets an automatic escrow rule for a merchant.
    ///
    /// When enabled, qualifying payments to this merchant will trigger
    /// automatic escrow creation via the configured escrow contract.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `merchant` - The merchant this rule applies to.
    /// * `escrow_bps` - Percentage of payment to escrow, in basis points.
    /// * `min_amount` - Minimum payment amount to trigger escrow.
    /// * `token` - Token address that the rule applies to.
    /// * `escrow_contract` - Address of the escrow contract to use.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the contract is paused or the caller is not an admin.
    pub fn set_auto_escrow_rule(
        env: Env,
        admin: Address,
        merchant: Address,
        escrow_bps: u32,
        min_amount: i128,
        token: Address,
        escrow_contract: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "set_auto_escrow_rule")?;
        admin.require_auth();

        // Verify caller is admin
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let rule = AutoEscrowRule {
            merchant: merchant.clone(),
            escrow_bps,
            min_amount,
            token,
            active: true,
            escrow_contract,
        };

        env.storage().instance().set(
            &DataKey::State(StateDataKey::AutoEscrowRule(merchant)),
            &rule,
        );

        Ok(())
    }

    /// Retrieves the auto-escrow rule for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address.
    ///
    /// # Returns
    /// `Some(AutoEscrowRule)` if a rule exists, `None` otherwise.
    pub fn get_auto_escrow_rule(env: Env, merchant: Address) -> Option<AutoEscrowRule> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::AutoEscrowRule(merchant)))
    }

    /// Removes the auto-escrow rule for a merchant.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `merchant` - The merchant whose escrow rule should be removed.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the contract is paused, caller is not an admin,
    /// or no escrow rule exists for the merchant.
    pub fn remove_auto_escrow_rule(
        env: Env,
        admin: Address,
        merchant: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "remove_auto_escrow_rule")?;
        admin.require_auth();

        // Verify caller is admin
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if rule exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::AutoEscrowRule(
                merchant.clone(),
            )))
        {
            return Err(Error::Feature(FeatureError::AutoEscrowRuleNotFound));
        }

        env.storage()
            .instance()
            .remove(&DataKey::State(StateDataKey::AutoEscrowRule(merchant)));

        Ok(())
    }

    /// Triggers automatic escrow for a completed payment if an active rule exists.
    ///
    /// Calculates the escrow amount based on the merchant's escrow rule (basis points),
    /// creates an escrow via the escrow contract, and emits an event.
    /// This function can be called by anyone after a payment is completed.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to create escrow for.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the payment is not found, escrow was already triggered,
    /// the rule is not found/inactive, or token/amount requirements are not met.
    /// Returns the amount that an active, matching, not-yet-triggered auto-escrow
    /// rule would carve out of `payment` for escrow, or 0 if no rule applies.
    pub(crate) fn get_auto_escrow_carveout(env: &Env, payment: &Payment) -> i128 {
        if env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::AutoEscrowTriggered(
                payment.id,
            )))
        {
            return 0;
        }

        let rule = match env
            .storage()
            .instance()
            .get::<DataKey, AutoEscrowRule>(&DataKey::State(StateDataKey::AutoEscrowRule(
                payment.merchant.clone(),
            ))) {
            Some(rule) => rule,
            None => return 0,
        };

        if !rule.active || payment.amount < rule.min_amount || payment.token != rule.token {
            return 0;
        }

        fixed_math::mul_div_floor_or_panic(env, payment.amount, rule.escrow_bps as i128, 10000)
    }

    pub fn trigger_auto_escrow(env: &Env, payment_id: u64) -> Result<(), Error> {
        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let payment = PaymentContract::get_payment(env, payment_id);

        // Check if auto-escrow already triggered for this payment
        if env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::AutoEscrowTriggered(
                payment_id,
            )))
        {
            return Err(Error::Feature(FeatureError::AutoEscrowAlreadyTriggered));
        }

        // Get auto-escrow rule for merchant
        let rule = env
            .storage()
            .instance()
            .get::<DataKey, AutoEscrowRule>(&DataKey::State(StateDataKey::AutoEscrowRule(
                payment.merchant.clone(),
            )))
            .ok_or(Error::Feature(FeatureError::AutoEscrowRuleNotFound))?;

        // Rule must be active
        if !rule.active {
            return Err(Error::Feature(FeatureError::AutoEscrowRuleNotFound));
        }

        // Check if payment amount meets minimum
        if payment.amount < rule.min_amount {
            // Silently skip if below minimum (no error)
            return Ok(());
        }

        // Check token matches the rule
        if payment.token != rule.token {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        // Calculate escrow amount based on bps (basis points)
        // escrow_bps is in basis points, so divide by 10000
        let escrow_amount = PaymentContract::get_auto_escrow_carveout(env, &payment);
        if escrow_amount == 0 {
            return Ok(());
        }

        // Create escrow using the escrow contract
        let escrow_client = EscrowContractClient::new(&env, &rule.escrow_contract);
        let release_timestamp = env.ledger().timestamp() + 86400 * 30; // 30 days
        let expiry_timestamp = release_timestamp + 86400 * 7;
        let escrow_id = escrow_client.create_escrow(
            &payment.customer,
            &payment.merchant,
            &escrow_amount,
            &payment.token,
            &release_timestamp,
            &0u64, // min_hold_period
            &expiry_timestamp,
            &true,
        );

        // Mark escrow as triggered for this payment
        env.storage().instance().set(
            &DataKey::State(StateDataKey::AutoEscrowTriggered(payment_id)),
            &escrow_id,
        );

        // Emit event
        (AutoEscrowTriggered {
            payment_id,
            merchant: payment.merchant,
            escrow_id,
            amount: payment.amount,
            escrow_amount,
        })
        .publish(&env);

        Ok(())
    }

    pub(crate) fn require_merchant_not_paused(env: &Env, merchant: &Address) -> Result<(), Error> {
        let merchant_paused: bool = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::MerchantPaused(
                merchant.clone(),
            )))
            .unwrap_or(false);
        if merchant_paused {
            return Err(Error::Subscription(SubscriptionError::MerchantPaused));
        }
        Ok(())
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
                    return Err(Error::Basic(BasicError::FunctionPaused));
                }
            }
        }
        Ok(())
    }

    // ── LARGE PAYMENT MULTI-SIG FUNCTIONS ─────────────────────────────────────

    /// Sets the threshold amount above which payments require multi-sig approval.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `threshold` - The payment amount threshold. Setting to 0 disables multi-sig.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn set_large_payment_threshold(
        env: Env,
        admin: Address,
        threshold: i128,
    ) -> Result<(), Error> {
        admin.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::LargePaymentThreshold),
            &threshold,
        );

        (LargePaymentThresholdUpdated {
            threshold,
            updated_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Returns the current large payment threshold.
    ///
    /// # Returns
    /// The threshold amount as `i128`. A value of 0 means multi-sig is disabled.
    pub fn get_large_payment_threshold(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::LargePaymentThreshold))
            .unwrap_or(0) // Default threshold of 0 disables multi-sig requirement
    }

    /// Proposes a large payment for multi-sig approval.
    ///
    /// The payment amount must exceed the configured large payment threshold.
    /// The merchant who owns the payment becomes the initial approver.
    /// The proposal expires after `proposal_ttl` seconds from the multi-sig config.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment.
    /// * `payment_id` - The ID of the payment to propose.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not the payment merchant, the payment
    /// amount does not exceed the threshold, or a proposal already exists.
    pub fn propose_large_payment(
        env: Env,
        merchant: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        merchant.require_auth();

        // Verify payment exists and belongs to merchant
        let payment: Payment = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        if payment.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if payment amount exceeds threshold
        let threshold: i128 = PaymentContract::get_large_payment_threshold(env.clone());
        if threshold == 0 || payment.amount <= threshold {
            return Err(Error::Proposal(ProposalError::RequiresMultiSig));
        }

        // Check if proposal already exists
        if env
            .storage()
            .instance()
            .get::<DataKey, LargePaymentProposal>(&DataKey::State(
                StateDataKey::LargePaymentProposal(payment_id),
            ))
            .is_some()
        {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        let now = env.ledger().timestamp();
        let expires_at = now + config.proposal_ttl;

        let mut approvals = Vec::new(&env);
        approvals.push_back(merchant.clone());

        let proposal = LargePaymentProposal {
            payment_id,
            approvals,
            required: config.required_signatures,
            proposed_at: now,
            expires_at,
            executed: false,
        };

        env.storage().instance().set(
            &DataKey::State(StateDataKey::LargePaymentProposal(payment_id)),
            &proposal,
        );

        (LargePaymentProposed {
            payment_id,
            proposer: merchant,
            required_approvals: config.required_signatures,
            expires_at,
        })
        .publish(&env);

        Ok(())
    }

    /// Approves a large payment proposal as a multi-sig admin.
    ///
    /// Each admin can only approve once. The proposal expires after the configured TTL.
    /// Once the required number of approvals is reached, the payment can be executed.
    ///
    /// # Arguments
    /// * `approver` - Admin address (must be a multi-sig admin).
    /// * `payment_id` - The ID of the payment proposal to approve.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the approver is not an admin, the proposal is not found,
    /// already executed, expired, or the approver has already approved.
    pub fn approve_large_payment(
        env: Env,
        approver: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        approver.require_auth();

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&approver) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: LargePaymentProposal = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::LargePaymentProposal(
                payment_id,
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        if proposal.executed {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Proposal(ProposalError::ProposalExpired));
        }

        if proposal.approvals.contains(&approver) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        proposal.approvals.push_back(approver.clone());

        env.storage().instance().set(
            &DataKey::State(StateDataKey::LargePaymentProposal(payment_id)),
            &proposal,
        );

        (LargePaymentApproved {
            payment_id,
            approver,
            approval_count: proposal.approvals.len() as u32,
        })
        .publish(&env);

        Ok(())
    }

    /// Executes an approved large payment proposal.
    ///
    /// Transfers funds from customer to merchant and marks both the payment
    /// and proposal as completed. Requires the proposal to have enough approvals
    /// and not be expired.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the large payment to execute.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the proposal is not found, expired, has insufficient
    /// approvals, or the payment is not in pending status.
    pub fn execute_large_payment(env: Env, payment_id: u64) -> Result<(), Error> {
        // Ensure multi-sig has been initialised.
        env.storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        let mut proposal: LargePaymentProposal = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::LargePaymentProposal(
                payment_id,
            )))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        if proposal.executed {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Proposal(ProposalError::ProposalExpired));
        }

        if proposal.approvals.len() < proposal.required {
            return Err(Error::Proposal(ProposalError::InsufficientApprovals));
        }

        let payment: Payment = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        // Run the same completion path as a normal payment: platform fee
        // deduction (incl. risk surcharge), finality-delay hold, payment
        // forwarding, loyalty/rebate accrual, auto-escrow and analytics.
        PaymentContract::do_complete_payment(&env, payment_id)?;

        proposal.executed = true;
        env.storage().instance().set(
            &DataKey::State(StateDataKey::LargePaymentProposal(payment_id)),
            &proposal,
        );

        (LargePaymentExecuted { payment_id }).publish(&env);

        Ok(())
    }

    /// Returns the large payment proposal for a given payment ID.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment.
    ///
    /// # Returns
    /// The `LargePaymentProposal` record.
    ///
    /// # Panics
    /// Panics if no proposal exists for the given payment ID.
    pub fn get_large_payment_proposal(env: Env, payment_id: u64) -> LargePaymentProposal {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::LargePaymentProposal(
                payment_id,
            )))
            .expect("Large payment proposal not found")
    }

    /// Set payment metadata with encrypted content reference
    /// Only payment customer, merchant, or admin can set metadata
    /// Content hash is immutable after first set
    pub fn set_payment_metadata(
        env: Env,
        caller: Address,
        payment_id: u64,
        content_ref: String,
        content_hash: BytesN<32>,
        encrypted: bool,
    ) -> Result<(), Error> {
        caller.require_auth();

        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let payment = PaymentContract::get_payment(&env, payment_id);

        // Verify caller is customer, merchant, or admin
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::Admin))
            .unwrap();
        if caller != payment.customer && caller != payment.merchant && caller != admin {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if metadata already exists
        let existing_metadata: Option<PaymentMetadata> = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Metadata(payment_id)));

        if let Some(existing) = existing_metadata {
            // Metadata already set - emit update event with new version
            let new_version = existing.version + 1;
            let updated_metadata = PaymentMetadata {
                payment_id,
                content_ref: content_ref.clone(),
                content_hash: existing.content_hash, // Keep original hash immutable
                encrypted,
                updated_at: env.ledger().timestamp(),
                version: new_version,
            };

            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::Metadata(payment_id)),
                &updated_metadata,
            );

            PaymentMetadataUpdated {
                payment_id,
                content_ref,
                updated_by: caller,
                version: new_version,
            }
            .publish(&env);
        } else {
            // First time setting metadata
            let metadata = PaymentMetadata {
                payment_id,
                content_ref: content_ref.clone(),
                content_hash,
                encrypted,
                updated_at: env.ledger().timestamp(),
                version: 1,
            };

            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::Metadata(payment_id)),
                &metadata,
            );

            PaymentMetadataSet {
                payment_id,
                content_ref,
                encrypted,
                set_by: caller,
            }
            .publish(&env);
        }

        Ok(())
    }

    /// Get payment metadata
    pub fn get_payment_metadata(env: Env, payment_id: u64) -> Option<PaymentMetadata> {
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Metadata(payment_id)))
    }

    /// Verify metadata integrity by comparing provided hash against stored hash
    /// Returns true if hashes match, false otherwise
    pub fn verify_metadata_integrity(
        env: Env,
        payment_id: u64,
        plaintext_hash: BytesN<32>,
    ) -> bool {
        let metadata: Option<PaymentMetadata> = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Metadata(payment_id)));

        match metadata {
            Some(meta) => meta.content_hash == plaintext_hash,
            None => false,
        }
    }

    /// Set structured payment memo with hash-verified reference field
    /// Memo hash is immutable after first set to ensure integrity
    pub fn set_payment_memo(
        env: Env,
        caller: Address,
        payment_id: u64,
        memo_ref: String,
        memo_hash: BytesN<32>,
    ) -> Result<(), Error> {
        caller.require_auth();

        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let payment = PaymentContract::get_payment(&env, payment_id);

        // Verify caller is customer, merchant, or admin
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::Admin))
            .unwrap();
        if caller != payment.customer && caller != payment.merchant && caller != admin {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if memo already exists
        let existing_memo: Option<PaymentMemo> = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Memo(payment_id)));

        let current_time = env.ledger().timestamp();

        if let Some(existing) = existing_memo {
            // Archive current version into sliding-window history (capped at MAX_MEMO_VERSIONS)
            let mut history: Vec<PaymentMemo> = env
                .storage()
                .instance()
                .get(&DataKey::Payment(PaymentKey::MemoVersion(payment_id)))
                .unwrap_or_else(|| Vec::new(&env));
            if history.len() >= MAX_MEMO_VERSIONS {
                // Drop oldest entry by rebuilding without index 0
                let mut trimmed = Vec::new(&env);
                for i in 1..history.len() {
                    trimmed.push_back(history.get(i).unwrap());
                }
                history = trimmed;
            }
            history.push_back(existing.clone());
            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::MemoVersion(payment_id)),
                &history,
            );

            // Memo already set - emit update event with new version
            let new_version = existing.version + 1;

            // Create reference hash linking memo to payment for integrity verification
            let mut ref_bytes = Bytes::new(&env);
            ref_bytes.extend_from_array(&payment_id.to_be_bytes());
            ref_bytes.push_back(b':');
            ref_bytes.append(&existing.memo_hash.clone().into());
            let reference_hash = env.crypto().sha256(&ref_bytes);

            let updated_memo = PaymentMemo {
                payment_id,
                memo_ref: memo_ref.clone(),
                memo_hash: existing.memo_hash, // Keep original hash immutable
                reference_hash: reference_hash.into(),
                created_at: existing.created_at,
                updated_at: current_time,
                version: new_version,
                created_by: existing.created_by,
            };

            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::Memo(payment_id)),
                &updated_memo,
            );

            PaymentMemoUpdated {
                payment_id,
                memo_ref,
                updated_by: caller,
                version: new_version,
            }
            .publish(&env);
        } else {
            // First time setting memo
            // Create reference hash linking memo to payment for integrity verification
            let mut ref_bytes = Bytes::new(&env);
            ref_bytes.extend_from_array(&payment_id.to_be_bytes());
            ref_bytes.push_back(b':');
            ref_bytes.append(&memo_hash.clone().into());
            let reference_hash = env.crypto().sha256(&ref_bytes);

            let memo = PaymentMemo {
                payment_id,
                memo_ref: memo_ref.clone(),
                memo_hash,
                reference_hash: reference_hash.into(),
                created_at: current_time,
                updated_at: current_time,
                version: 1,
                created_by: caller.clone(),
            };

            env.storage()
                .instance()
                .set(&DataKey::Payment(PaymentKey::Memo(payment_id)), &memo);

            PaymentMemoSet {
                payment_id,
                memo_ref,
                set_by: caller,
            }
            .publish(&env);
        }

        Ok(())
    }

    /// Get payment memo
    pub fn get_payment_memo(env: Env, payment_id: u64) -> Option<PaymentMemo> {
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Memo(payment_id)))
    }

    /// Verify memo integrity by comparing provided hash against stored memo hash
    /// Returns true if hashes match, false otherwise
    pub fn verify_memo_integrity(env: Env, payment_id: u64, plaintext_hash: BytesN<32>) -> bool {
        let memo: Option<PaymentMemo> = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Memo(payment_id)));

        match memo {
            Some(m) => m.memo_hash == plaintext_hash,
            None => false,
        }
    }

    /// Verify memo reference integrity using the reference hash
    /// Returns true if the reference hash matches the stored reference hash
    pub fn verify_memo_reference(
        env: Env,
        payment_id: u64,
        expected_reference_hash: BytesN<32>,
    ) -> bool {
        let memo: Option<PaymentMemo> = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Memo(payment_id)));

        match memo {
            Some(m) => m.reference_hash == expected_reference_hash,
            None => false,
        }
    }

    /// Calculates a risk score for a payment based on amount, customer history, and currency.
    ///
    /// Higher scores indicate higher risk. Used by `get_effective_fee_for_payment`
    /// to determine the dynamic fee surcharge.
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    /// * `merchant` - The merchant address.
    /// * `amount` - The payment amount.
    /// * `currency` - The currency of the payment.
    ///
    /// # Returns
    /// Risk score as basis points (0 = no additional risk).
    pub fn calculate_risk_score(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        currency: Currency,
    ) -> u32 {
        let config: RiskFeeConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RiskFeeConfig))
            .unwrap_or(RiskFeeConfig {
                base_fee_bps: 100,                 // 1%
                large_amount_threshold: 1000000,   // 10,000 USDC/USDT
                large_amount_surcharge_bps: 50,    // 0.5%
                new_customer_surcharge_bps: 100,   // 1%
                high_risk_currency_surcharge: 200, // 2%
            });

        let mut risk_score = 0;

        // Large amount risk
        if amount > config.large_amount_threshold {
            risk_score += config.large_amount_surcharge_bps;
        }

        // New customer risk (simplified - in production would check payment history)
        let customer_payment_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(customer)))
            .unwrap_or(0);
        if customer_payment_count < 3 {
            risk_score += config.new_customer_surcharge_bps;
        }

        // High risk currency
        match currency {
            Currency::BTC | Currency::ETH => {
                risk_score += config.high_risk_currency_surcharge;
            }
            _ => {}
        }

        risk_score
    }

    /// Calculates the total effective fee for a payment including risk-based surcharges.
    ///
    /// Combines the base fee with the risk score from `calculate_risk_score`.
    /// The total fee is capped at 1000 basis points (10%).
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    /// * `merchant` - The merchant address.
    /// * `amount` - The payment amount.
    /// * `currency` - The currency of the payment.
    ///
    /// # Returns
    /// Total effective fee in basis points.
    pub fn get_effective_fee_for_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        currency: Currency,
    ) -> u32 {
        let risk_config: RiskFeeConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RiskFeeConfig))
            .unwrap_or(RiskFeeConfig {
                base_fee_bps: 100, // 1%
                large_amount_threshold: 1000000,
                large_amount_surcharge_bps: 50,
                new_customer_surcharge_bps: 100,
                high_risk_currency_surcharge: 200,
            });
        let fee_config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        let base_fee_bps = fee_config.map_or(risk_config.base_fee_bps, |cfg| cfg.fee_bps);

        let risk_surcharge = Self::calculate_risk_score(env, customer, merchant, amount, currency);
        let total_fee = base_fee_bps as u64 + risk_surcharge as u64;

        // Fee cap at 1000 bps (10%)
        if total_fee > 1000 {
            1000
        } else {
            total_fee as u32
        }
    }

    /// Updates the risk-based fee configuration for dynamic fee calculation.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be the contract admin).
    /// * `config` - The new `RiskFeeConfig` to apply.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not the admin, `base_fee_bps` exceeds 1000,
    /// or `large_amount_threshold` is not positive.
    pub fn set_risk_fee_config(
        env: Env,
        admin: Address,
        config: RiskFeeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();

        // Verify admin is the contract admin
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::Admin))
            .expect("Admin not set");
        if admin != stored_admin {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Validate configuration
        if config.base_fee_bps > 1000 {
            return Err(Error::Feature(FeatureError::InvalidFeeConfig));
        }
        if config.large_amount_threshold <= 0 {
            return Err(Error::Feature(FeatureError::InvalidFeeConfig));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::RiskFeeConfig), &config);
        Ok(())
    }

    pub(crate) fn get_prepaid_vault_internal(env: &Env, vault_id: u64) -> Result<PrepaidVault, Error> {
        storage::get_prepaid_vault(env, &storage::PrepaidVaultKey::Vault(vault_id))
            .ok_or(Error::Feature(FeatureError::PrepaidVaultNotFound))
    }

    pub(crate) fn save_prepaid_vault_internal(env: &Env, vault: &PrepaidVault) {
        storage::set_prepaid_vault(env, &storage::PrepaidVaultKey::Vault(vault.vault_id), vault);
    }
}
