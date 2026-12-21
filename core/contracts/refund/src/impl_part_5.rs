//! RefundContract entry points and helpers, part 5 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    /// Pause a specific contract function while keeping others operational.
    ///
    /// # Arguments
    /// * `admin` - The contract admin pausing the function.
    /// * `function_name` - The name of the function to pause.
    /// * `reason` - A human-readable reason for the pause.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn pause_function(
        env: Env,
        admin: Address,
        function_name: String,
        reason: String,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        let now = env.ledger().timestamp();
        let mut pause_state = if let Some(state) = env
            .storage()
            .instance()
            .get::<SystemKey, PauseState>(&SystemKey::PauseStateKey)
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
            .set(&SystemKey::PauseStateKey, &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::PauseHistoryCount)
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: function_name.clone(),
            paused: true,
            changed_by: admin.clone(),
            changed_at: now,
            reason: reason.clone(),
        };
        env.storage()
            .instance()
            .set(&SystemKey::PauseHistoryEntry(history_count), &entry);
        env.storage()
            .instance()
            .set(&SystemKey::PauseHistoryCount, &(history_count + 1));
        (FunctionPausedEvent {
            function_name,
            paused_by: admin,
            reason,
        })
        .publish(&env);
        Ok(())
    }

    /// Unpause a previously paused contract function.
    ///
    /// # Arguments
    /// * `admin` - The contract admin unpausing the function.
    /// * `function_name` - The name of the function to unpause.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn unpause_function(env: Env, admin: Address, function_name: String) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if let Some(mut state) = env
            .storage()
            .instance()
            .get::<SystemKey, PauseState>(&SystemKey::PauseStateKey)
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
                .set(&SystemKey::PauseStateKey, &state);
        }
        let now = env.ledger().timestamp();
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::PauseHistoryCount)
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: function_name.clone(),
            paused: false,
            changed_by: admin.clone(),
            changed_at: now,
            reason: String::from_str(&env, ""),
        };
        env.storage()
            .instance()
            .set(&SystemKey::PauseHistoryEntry(history_count), &entry);
        env.storage()
            .instance()
            .set(&SystemKey::PauseHistoryCount, &(history_count + 1));
        (FunctionUnpausedEvent {
            function_name,
            unpaused_by: admin,
        })
        .publish(&env);
        Ok(())
    }

    /// Get the current global pause state of the contract.
    ///
    /// # Returns
    /// A `PauseState` struct indicating whether the contract is globally paused,
    /// which functions are individually paused, and who initiated the pause.
    pub fn get_pause_state(env: Env) -> PauseState {
        env.storage()
            .instance()
            .get(&SystemKey::PauseStateKey)
            .unwrap_or(PauseState {
                globally_paused: false,
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: env.current_contract_address(),
                pause_reason: String::from_str(&env, ""),
            })
    }

    /// Check whether a specific function is currently paused.
    ///
    /// # Arguments
    /// * `function_name` - The name of the function to check.
    ///
    /// # Returns
    /// `true` if the function is paused (either individually or due to a global pause).
    pub fn is_function_paused(env: Env, function_name: String) -> bool {
        if let Some(state) = env
            .storage()
            .instance()
            .get::<SystemKey, PauseState>(&SystemKey::PauseStateKey)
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

    pub(crate) fn reason_code_rank(code: &RefundReasonCode) -> u32 {
        match code {
            RefundReasonCode::ProductDefect => 0,
            RefundReasonCode::NonDelivery => 1,
            RefundReasonCode::DuplicateCharge => 2,
            RefundReasonCode::Unauthorized => 3,
            RefundReasonCode::CustomerRequest => 4,
            RefundReasonCode::Other => 5,
        }
    }

    pub(crate) fn require_not_paused(env: &Env, function_name: &str) -> Result<(), Error> {
        Self::require_no_migration_in_progress(env)?;
        if let Some(state) = env
            .storage()
            .instance()
            .get::<SystemKey, PauseState>(&SystemKey::PauseStateKey)
        {
            if state.globally_paused {
                return Err(Error::Core(CoreError::ContractPaused));
            }
            let fn_str = String::from_str(env, function_name);
            for fn_name in state.paused_functions.iter() {
                if fn_name == fn_str {
                    return Err(Error::Core(CoreError::FunctionPaused));
                }
            }
        }
        Ok(())
    }

    // ── CIRCUIT BREAKER ────────────────────────────────────────────────────

    /// Set the circuit breaker configuration that monitors refund volume ratios.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the configuration.
    /// * `config` - The `CircuitBreakerConfig` with thresholds and cooldown settings.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_circuit_breaker_config(
        env: Env,
        admin: Address,
        config: CircuitBreakerConfig,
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
            .set(&SystemKey::CircuitBreakerConfigKey, &config);
        Ok(())
    }

    /// Get the current state of the circuit breaker.
    ///
    /// # Returns
    /// A `CircuitBreakerState` indicating whether the breaker is tripped, the trip count,
    /// the last observed refund rate, and the auto-reset timestamp.
    pub fn get_circuit_breaker_state(env: Env) -> CircuitBreakerState {
        let mut state = env
            .storage()
            .instance()
            .get::<SystemKey, CircuitBreakerState>(&SystemKey::CircuitBreakerStateKey)
            .unwrap_or(CircuitBreakerState {
                tripped: false,
                tripped_at: None,
                trip_count: 0,
                last_refund_rate_bps: 0,
                resets_at: None,
            });
        #[cfg(test)]
        {
            if TEST_TRIPPED.with(|t| t.load(core::sync::atomic::Ordering::SeqCst)) {
                state.tripped = true;
                state.trip_count =
                    TEST_TRIP_COUNT.with(|tc| tc.load(core::sync::atomic::Ordering::SeqCst));
                let resets_at =
                    TEST_RESETS_AT.with(|r| r.load(core::sync::atomic::Ordering::SeqCst));
                if resets_at > 0 {
                    state.resets_at = Some(resets_at);
                }
            }
        }
        state
    }

    /// Manually reset the circuit breaker and clear the tripped state.
    ///
    /// # Arguments
    /// * `admin` - The contract admin resetting the circuit breaker.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn reset_circuit_breaker(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        let mut state = Self::get_circuit_breaker_state(env.clone());
        state.tripped = false;
        state.tripped_at = None;
        state.resets_at = None;
        env.storage()
            .instance()
            .set(&SystemKey::CircuitBreakerStateKey, &state);
        #[cfg(test)]
        {
            TEST_TRIPPED.with(|t| t.store(false, core::sync::atomic::Ordering::SeqCst));
            TEST_TRIP_COUNT.with(|tc| tc.store(0, core::sync::atomic::Ordering::SeqCst));
            TEST_RESETS_AT.with(|r| r.store(0, core::sync::atomic::Ordering::SeqCst));
        }
        let now = env.ledger().timestamp();
        CircuitBreakerResetEvent {
            reset_by: admin,
            reset_at: now,
        }
        .publish(&env);
        Ok(())
    }

    /// Check whether the circuit breaker is currently active (tripped and not yet reset).
    ///
    /// # Returns
    /// `true` if the circuit breaker is tripped and the cooldown has not elapsed.
    pub fn check_circuit_breaker(env: Env) -> bool {
        let config: CircuitBreakerConfig = match env
            .storage()
            .instance()
            .get(&SystemKey::CircuitBreakerConfigKey)
        {
            Some(c) => c,
            None => return false,
        };
        if !config.enabled {
            return false;
        }
        let state = Self::get_circuit_breaker_state(env.clone());
        if !state.tripped {
            return false;
        }
        let now = env.ledger().timestamp();
        if let Some(resets_at) = state.resets_at {
            now < resets_at
        } else {
            true
        }
    }

    pub(crate) fn effective_global_rate_limit(global: &GlobalRefundRateLimit, now: u64) -> (u32, u64) {
        if global.next_config_effective_at > 0 && now >= global.next_config_effective_at {
            (
                global.next_max_requests_per_window,
                global.next_window_seconds,
            )
        } else {
            (global.max_requests_per_window, global.window_seconds)
        }
    }

    pub(crate) fn check_and_update_customer_refund_rate_limit(
        env: &Env,
        customer: Address,
    ) -> Result<(), Error> {
        let global_limit_opt = env
            .storage()
            .instance()
            .get::<DataKey, GlobalRefundRateLimit>(&DataKey::GlobalRefundRateLimit);
        let customer_limit_opt = env
            .storage()
            .instance()
            .get::<DataKey, CustomerRefundRateLimit>(&DataKey::CustomerRefundRateLimit(
                customer.clone(),
            ));
        if global_limit_opt.is_none() && customer_limit_opt.is_none() {
            return Ok(());
        }
        let now = env.ledger().timestamp();
        let mut limit = match customer_limit_opt {
            Some(l) => l,
            None => {
                let g = global_limit_opt.as_ref().unwrap();
                let (max_requests, window_seconds) = Self::effective_global_rate_limit(g, now);
                CustomerRefundRateLimit {
                    customer: customer.clone(),
                    window_start: now,
                    request_count: 0,
                    max_requests_per_window: max_requests,
                    window_seconds,
                    custom_override: false,
                }
            }
        };
        if now >= limit.window_start + limit.window_seconds {
            limit.window_start = now;
            limit.request_count = 0;
            if !limit.custom_override {
                if let Some(ref g) = global_limit_opt {
                    let (max_requests, window_seconds) = Self::effective_global_rate_limit(g, now);
                    limit.max_requests_per_window = max_requests;
                    limit.window_seconds = window_seconds;
                }
            }
        }
        if limit.request_count >= limit.max_requests_per_window {
            return Err(Error::Core(CoreError::RefundRateLimitExceeded));
        }
        limit.request_count += 1;
        env.storage()
            .instance()
            .set(&DataKey::CustomerRefundRateLimit(customer), &limit);
        Ok(())
    }

    pub(crate) fn check_and_update_circuit_breaker(
        env: &Env,
        refund_amount: i128,
        payment_amount: i128,
    ) -> Result<(), Error> {
        let config: CircuitBreakerConfig = match env
            .storage()
            .instance()
            .get(&SystemKey::CircuitBreakerConfigKey)
        {
            Some(c) => c,
            None => return Ok(()),
        };

        if !config.enabled {
            return Ok(());
        }

        let now = env.ledger().timestamp();
        let mut state = Self::get_circuit_breaker_state(env.clone());

        // Auto-reset after cooldown
        if state.tripped {
            if let Some(resets_at) = state.resets_at {
                if now >= resets_at {
                    state.tripped = false;
                    state.tripped_at = None;
                    state.resets_at = None;
                    env.storage()
                        .instance()
                        .set(&SystemKey::CircuitBreakerStateKey, &state);
                    #[cfg(test)]
                    {
                        TEST_TRIPPED.with(|t| t.store(false, core::sync::atomic::Ordering::SeqCst));
                        TEST_TRIP_COUNT
                            .with(|tc| tc.store(0, core::sync::atomic::Ordering::SeqCst));
                        TEST_RESETS_AT.with(|r| r.store(0, core::sync::atomic::Ordering::SeqCst));
                    }
                } else {
                    return Err(Error::Core(CoreError::CircuitBreakerTripped));
                }
            } else {
                return Err(Error::Core(CoreError::CircuitBreakerTripped));
            }
        }

        // Reset window if expired
        let window_start: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::WindowStart)
            .unwrap_or(0);

        if now >= window_start + config.measurement_window_seconds || window_start == 0 {
            env.storage().instance().set(&SystemKey::WindowStart, &now);
            env.storage()
                .instance()
                .set(&SystemKey::WindowRefundVolume, &0i128);
            env.storage()
                .instance()
                .set(&SystemKey::WindowPaymentVolume, &0i128);
        }

        let new_refund_vol: i128 = env
            .storage()
            .instance()
            .get(&SystemKey::WindowRefundVolume)
            .unwrap_or(0)
            + refund_amount;

        let new_payment_vol: i128 = env
            .storage()
            .instance()
            .get(&SystemKey::WindowPaymentVolume)
            .unwrap_or(0)
            + payment_amount;

        if new_payment_vol <= 0 {
            return Ok(());
        }

        let rate_bps = ((new_refund_vol * 10000) / new_payment_vol) as u32;

        // Issue #59: trip on absolute rolling refund volume exceeding the
        // configured threshold, independent of the rate-based check above.
        let volume_exceeded =
            config.max_refund_volume > 0 && new_refund_vol > config.max_refund_volume;

        if rate_bps > config.max_refund_rate_bps || volume_exceeded {
            state.tripped = true;
            state.tripped_at = Some(now);
            state.trip_count += 1;
            state.last_refund_rate_bps = rate_bps;
            state.resets_at = Some(now + config.cooldown_seconds);
            env.storage()
                .instance()
                .set(&SystemKey::CircuitBreakerStateKey, &state);
            #[cfg(test)]
            {
                TEST_TRIPPED.with(|t| t.store(true, core::sync::atomic::Ordering::SeqCst));
                TEST_TRIP_COUNT
                    .with(|tc| tc.store(state.trip_count, core::sync::atomic::Ordering::SeqCst));
                TEST_RESETS_AT.with(|r| {
                    r.store(
                        now + config.cooldown_seconds,
                        core::sync::atomic::Ordering::SeqCst,
                    )
                });
            }
            CircuitBreakerTrippedEvent {
                refund_rate_bps: rate_bps,
                tripped_at: now,
            }
            .publish(env);
            return Err(Error::Core(CoreError::CircuitBreakerTripped));
        }

        env.storage()
            .instance()
            .set(&SystemKey::WindowRefundVolume, &new_refund_vol);
        env.storage()
            .instance()
            .set(&SystemKey::WindowPaymentVolume, &new_payment_vol);

        Ok(())
    }

    /// Check for fraud signals on an address based on its refund rate relative to payment count.
    ///
    /// If the refund rate exceeds the configured threshold and the address has
    /// sufficient transaction history, a `FraudSignal` is created or updated.
    ///
    /// # Arguments
    /// * `address` - The address to check for fraud signals.
    ///
    /// # Returns
    /// The `FraudSignal` if one exists and has not been reviewed, `None` otherwise.
    // Fraud detection functions (#137)
    pub fn check_fraud_signals(env: Env, address: Address) -> Option<FraudSignal> {
        // Get fraud config
        let config: FraudConfig = env
            .storage()
            .instance()
            .get(&SystemKey::FraudConfig)
            .unwrap_or(FraudConfig {
                max_refund_rate_bps: 2000, // 20%
                min_transactions_for_check: 5,
                enabled: true,
            });

        if !config.enabled {
            return None;
        }

        // Get customer's payment and refund statistics from payment contract
        // For now, we'll use a simplified approach - in production, this would
        // query the payment contract for actual statistics
        let total_payments = Self::get_customer_payment_count(&env, &address);
        let total_refunds = Self::get_customer_refund_count(&env, &address);

        // Skip if below minimum transaction threshold
        if total_payments < config.min_transactions_for_check {
            return None;
        }

        // Calculate refund rate
        let refund_rate_bps: u32 = if total_payments > 0 {
            ((total_refunds * 10000) / total_payments) as u32
        } else {
            0
        };

        // Check if refund rate exceeds threshold
        if refund_rate_bps > config.max_refund_rate_bps {
            let existing_signal: Option<FraudSignal> = env
                .storage()
                .instance()
                .get(&SystemKey::FraudSignal(address.clone()));

            match existing_signal {
                Some(mut signal) if !signal.reviewed => {
                    // Update existing signal
                    signal.refund_rate_bps = refund_rate_bps as u32;
                    signal.total_payments = total_payments;
                    signal.total_refunds = total_refunds;
                    env.storage()
                        .instance()
                        .set(&SystemKey::FraudSignal(address), &signal);
                    Some(signal)
                }
                None => {
                    // Create new fraud signal
                    let signal = FraudSignal {
                        address: address.clone(),
                        refund_rate_bps: refund_rate_bps as u32,
                        total_payments,
                        total_refunds,
                        flagged_at: env.ledger().timestamp(),
                        reviewed: false,
                    };
                    env.storage()
                        .instance()
                        .set(&SystemKey::FraudSignal(address.clone()), &signal);

                    // Add to flagged addresses index: store both the ordered
                    // address entry and the updated counter so the list can
                    // be fully reconstructed by get_flagged_addresses.
                    let flagged_count: u64 = env
                        .storage()
                        .instance()
                        .get(&SystemKey::FlaggedAddressesIndex)
                        .unwrap_or(0);
                    env.storage()
                        .instance()
                        .set(&SystemKey::FlaggedAddress(flagged_count), &address.clone());
                    env.storage()
                        .instance()
                        .set(&SystemKey::FlaggedAddressesIndex, &(flagged_count + 1));

                    // Emit fraud signal raised event
                    (FraudSignalRaised {
                        address,
                        refund_rate_bps: refund_rate_bps as u32,
                    })
                    .publish(&env);

                    Some(signal)
                }
                _ => None, // Already reviewed or exists
            }
        } else {
            None
        }
    }

    /// Get all addresses that have been flagged for potential fraud.
    ///
    /// # Returns
    /// A vector of `FraudSignal` entries for all flagged addresses.
    pub fn get_flagged_addresses(env: Env) -> Vec<FraudSignal> {
        let mut flagged = Vec::new(&env);

        let total: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::FlaggedAddressesIndex)
            .unwrap_or(0);

        for i in 0..total {
            if let Some(address) = env
                .storage()
                .instance()
                .get::<SystemKey, Address>(&SystemKey::FlaggedAddress(i))
            {
                if let Some(signal) = env
                    .storage()
                    .instance()
                    .get::<SystemKey, FraudSignal>(&SystemKey::FraudSignal(address))
                {
                    flagged.push_back(signal);
                }
            }
        }

        flagged
    }

    /// Mark a fraud signal as reviewed by an admin, allowing the address to continue
    /// requesting refunds.
    ///
    /// # Arguments
    /// * `admin` - The contract admin marking the signal as reviewed.
    /// * `address` - The flagged address to review.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `FraudSignalNotFound` if no fraud signal exists for the address.
    pub fn mark_fraud_reviewed(env: Env, admin: Address, address: Address) -> Result<(), Error> {
        admin.require_auth();

        // Verify admin is the contract admin
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("Admin not set");
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut signal: FraudSignal = env
            .storage()
            .instance()
            .get(&SystemKey::FraudSignal(address.clone()))
            .ok_or(Error::Ext(ExtError::FraudSignalNotFound))?;

        signal.reviewed = true;
        env.storage()
            .instance()
            .set(&SystemKey::FraudSignal(address.clone()), &signal);

        // Emit fraud signal reviewed event
        (FraudSignalReviewed {
            address,
            reviewed_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Set the fraud detection configuration thresholds.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the configuration.
    /// * `config` - The `FraudConfig` with detection parameters.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_fraud_config(env: Env, admin: Address, config: FraudConfig) -> Result<(), Error> {
        admin.require_auth();

        // Verify admin is the contract admin
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("Admin not set");
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        env.storage()
            .instance()
            .set(&SystemKey::FraudConfig, &config);

        Ok(())
    }

    // Helper functions for fraud detection
    pub(crate) fn get_customer_payment_count(env: &Env, address: &Address) -> u64 {
        let payment_contract: Address = match env
            .storage()
            .instance()
            .get(&DataKey::PaymentContractAddress)
        {
            Some(addr) => addr,
            None => return 0,
        };

        let func = Symbol::new(env, "get_payment_count_by_customer");
        let args = (address.clone(),).into_val(env);

        match env.try_invoke_contract::<u64, soroban_sdk::InvokeError>(
            &payment_contract,
            &func,
            args,
        ) {
            Ok(Ok(count)) => count,
            _ => 0,
        }
    }

    pub(crate) fn get_customer_refund_count(env: &Env, address: &Address) -> u64 {
        // Count refunds for this address
        let refund_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CustomerRefundCount(address.clone()))
            .unwrap_or(0);
        refund_count
    }

    /// Appends a refund id to a customer's history index, capping the number
    /// of entries kept in "hot" instance storage. Once the cap is exceeded,
    /// the oldest entry is moved to persistent storage so per-customer
    /// history can grow without bound while the instance storage footprint
    /// (loaded on every invocation) stays fixed.
    pub(crate) fn append_customer_refund_history(env: &Env, customer: &Address, refund_id: u64) {
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CustomerRefundCount(customer.clone()))
            .unwrap_or(0);

        env.storage().instance().set(
            &DataKey::CustomerRefunds(customer.clone(), customer_count),
            &refund_id,
        );
        env.storage().instance().set(
            &DataKey::CustomerRefundCount(customer.clone()),
            &(customer_count + 1),
        );

        let start: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CustomerRefundHistoryStart(customer.clone()))
            .unwrap_or(0);
        let hot_len = customer_count + 1 - start;
        if hot_len > CUSTOMER_HISTORY_HOT_CAP {
            if let Some(archived_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&DataKey::CustomerRefunds(customer.clone(), start))
            {
                storage::set_persistent(
                    env,
                    &DataKey::CustomerRefundsArchive(customer.clone(), start),
                    &archived_id,
                );
            }
            env.storage()
                .instance()
                .remove(&DataKey::CustomerRefunds(customer.clone(), start));
            env.storage().instance().set(
                &DataKey::CustomerRefundHistoryStart(customer.clone()),
                &(start + 1),
            );
        }
    }

    /// Reads a customer's refund id at a given history index, transparently
    /// falling back to the archive when the entry has aged out of hot storage.
    pub(crate) fn get_customer_refund_id_at(env: &Env, customer: &Address, index: u64) -> Option<u64> {
        let start: u64 = env
            .storage()
            .instance()
            .get(&DataKey::CustomerRefundHistoryStart(customer.clone()))
            .unwrap_or(0);
        if index < start {
            storage::get_persistent(
                env,
                &DataKey::CustomerRefundsArchive(customer.clone(), index),
            )
        } else {
            env.storage()
                .instance()
                .get(&DataKey::CustomerRefunds(customer.clone(), index))
        }
    }

    /// Set the per-customer refund cooldown configuration.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the configuration.
    /// * `config` - Cooldown duration and enable flag.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_refund_cooldown_config(
        env: Env,
        admin: Address,
        config: RefundCooldownConfig,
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
            .set(&SystemKey::RefundCooldownConfig, &config);
        Ok(())
    }

    /// Returns the configured per-customer refund cooldown, if any.
    pub fn get_refund_cooldown_config(env: Env) -> Option<RefundCooldownConfig> {
        env.storage()
            .instance()
            .get(&SystemKey::RefundCooldownConfig)
    }

    pub(crate) fn check_customer_refund_cooldown(env: &Env, customer: &Address) -> Result<(), Error> {
        let config: RefundCooldownConfig = match env
            .storage()
            .instance()
            .get::<SystemKey, RefundCooldownConfig>(&SystemKey::RefundCooldownConfig)
        {
            Some(c) if c.enabled => c,
            _ => return Ok(()),
        };

        let record: CustomerRefundCooldown = match env
            .storage()
            .instance()
            .get(&SystemKey::CustomerRefundCooldown(customer.clone()))
        {
            Some(r) => r,
            None => return Ok(()),
        };

        let now = env.ledger().timestamp();

        // Issue #4: Exponential backoff.
        // Effective cooldown = base × multiplier^(consecutive_denied_attempts - 1),
        // capped at u64::MAX to prevent overflow.
        let effective_cooldown = Self::compute_effective_cooldown(&config, &record);

        let elapsed = now.saturating_sub(record.last_refund_requested_at);
        if elapsed < effective_cooldown {
            let available_at = record
                .last_refund_requested_at
                .saturating_add(effective_cooldown);
            RefundCooldownEnforced {
                customer: customer.clone(),
                last_refund_at: record.last_refund_requested_at,
                cooldown_seconds: effective_cooldown,
                available_at,
            }
            .publish(env);
            return Err(Error::Core(CoreError::RefundCooldownActive));
        }

        Ok(())
    }

    /// Issue #4: Compute the effective cooldown window for a customer.
    ///
    /// Formula: `base × multiplier^max(0, n-1)` where `n` is the number of
    /// consecutive denied attempts, capped at `max_attempts` when non-zero.
    pub(crate) fn compute_effective_cooldown(
        config: &RefundCooldownConfig,
        record: &CustomerRefundCooldown,
    ) -> u64 {
        let multiplier = config.backoff_multiplier;
        if multiplier <= 1 || record.consecutive_denied_attempts == 0 {
            return config.cooldown_seconds;
        }
        // Cap the exponent if max_attempts is configured.
        let exponent = if config.max_attempts > 0 {
            (record.consecutive_denied_attempts - 1).min(config.max_attempts - 1)
        } else {
            record.consecutive_denied_attempts - 1
        };
        // Compute base * multiplier^exponent using saturating arithmetic.
        let mut result: u64 = config.cooldown_seconds;
        for _ in 0..exponent {
            result = result.saturating_mul(multiplier as u64);
        }
        result
    }

    pub(crate) fn update_customer_refund_cooldown(env: &Env, customer: &Address) -> Result<(), Error> {
        let config: RefundCooldownConfig = match env
            .storage()
            .instance()
            .get(&SystemKey::RefundCooldownConfig)
        {
            Some(c) => c,
            None => return Ok(()), // No cooldown configured, skip
        };
        if !config.enabled {
            return Ok(());
        }
        // Preserve existing attempt count when updating the timestamp.
        let existing: Option<CustomerRefundCooldown> = env
            .storage()
            .instance()
            .get(&SystemKey::CustomerRefundCooldown(customer.clone()));
        let consecutive_denied_attempts = existing
            .map(|r| r.consecutive_denied_attempts)
            .unwrap_or(0);
        let record = CustomerRefundCooldown {
            customer: customer.clone(),
            last_refund_requested_at: env.ledger().timestamp(),
            cooldown_seconds: config.cooldown_seconds,
            consecutive_denied_attempts,
        };
        env.storage().instance().set(
            &SystemKey::CustomerRefundCooldown(customer.clone()),
            &record,
        );
        Ok(())
    }

    /// Issue #4: Increment the consecutive-denial counter for a customer.
    ///
    /// Called when a refund is rejected/denied so the next attempt faces a
    /// longer backoff window.
    pub(crate) fn record_customer_denied_attempt(env: &Env, customer: &Address) {
        let config: RefundCooldownConfig = match env
            .storage()
            .instance()
            .get::<SystemKey, RefundCooldownConfig>(&SystemKey::RefundCooldownConfig)
        {
            Some(c) if c.enabled => c,
            _ => return,
        };
        let mut record: CustomerRefundCooldown = env
            .storage()
            .instance()
            .get(&SystemKey::CustomerRefundCooldown(customer.clone()))
            .unwrap_or(CustomerRefundCooldown {
                customer: customer.clone(),
                last_refund_requested_at: env.ledger().timestamp(),
                cooldown_seconds: config.cooldown_seconds,
                consecutive_denied_attempts: 0,
            });
        record.consecutive_denied_attempts = record.consecutive_denied_attempts.saturating_add(1);
        env.storage().instance().set(
            &SystemKey::CustomerRefundCooldown(customer.clone()),
            &record,
        );
    }

    /// Issue #4: Reset the consecutive-denial counter for a customer after a
    /// successful refund payout so honest customers are not permanently penalised.
    pub(crate) fn reset_customer_denied_attempts(env: &Env, customer: &Address) {
        if let Some(mut record) = env
            .storage()
            .instance()
            .get::<SystemKey, CustomerRefundCooldown>(&SystemKey::CustomerRefundCooldown(
                customer.clone(),
            ))
        {
            record.consecutive_denied_attempts = 0;
            env.storage().instance().set(
                &SystemKey::CustomerRefundCooldown(customer.clone()),
                &record,
            );
        }
    }

    // Issue #147: Customer refund history functions

    /// Get paginated refund history for a customer, sorted newest-first.
    ///
    /// The page size is capped at `MAX_QUERY_PAGE_SIZE` (Issue #87) so the
    /// returned history can never exceed a single ledger entry.
    pub fn get_customer_refund_history(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        let mut results: Vec<Refund> = Vec::new(&env);
        let total = Self::get_customer_refund_count(&env, &customer);

        if limit == 0 || offset >= total {
            return results;
        }

        // Issue #87: never build a result set larger than a single page.
        let page_size = Self::clamp_page_size(limit);

        // Iterate in reverse order (newest first)
        let mut collected = 0u64;
        let mut skipped = 0u64;
        let mut index = total;

        while index > 0 && collected < page_size {
            index -= 1;

            if skipped < offset {
                skipped += 1;
                continue;
            }

            if let Some(refund_id) = Self::get_customer_refund_id_at(&env, &customer, index) {
                if let Some(refund) = env
                    .storage()
                    .instance()
                    .get::<_, Refund>(&DataKey::Refund(refund_id))
                {
                    results.push_back(refund);
                    collected += 1;
                }
            }
        }

        results
    }

    /// Get the total count of refunds for a customer (public version)
    pub fn get_customer_refund_count_public(env: Env, customer: Address) -> u64 {
        Self::get_customer_refund_count(&env, &customer)
    }

    /// Get summary statistics for a customer's refunds
    pub fn get_customer_refund_summary(env: Env, customer: Address) -> CustomerRefundSummary {
        let total_requested = Self::get_customer_refund_count(&env, &customer);
        let mut total_approved = 0u64;
        let mut total_amount_refunded = 0i128;
        let mut total_processing_time = 0u64;
        let mut processed_count = 0u64;

        let mut index = 0u64;
        while index < total_requested {
            if let Some(refund_id) = Self::get_customer_refund_id_at(&env, &customer, index) {
                if let Some(refund) = env
                    .storage()
                    .instance()
                    .get::<_, Refund>(&DataKey::Refund(refund_id))
                {
                    match refund.status {
                        RefundStatus::Approved | RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee => {
                            total_approved += 1;
                        }
                        _ => {}
                    }

                    if matches!(refund.status, RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee) {
                        total_amount_refunded += refund.amount;

                        // Calculate processing time if we have both timestamps
                        if let Some(processed_at) = refund.processed_at {
                            let processing_time = processed_at.saturating_sub(refund.requested_at);
                            total_processing_time =
                                total_processing_time.saturating_add(processing_time);
                            processed_count += 1;
                        }
                    }
                }
            }
            index += 1;
        }

        let avg_processing_time = if processed_count > 0 {
            total_processing_time / processed_count
        } else {
            0
        };

        CustomerRefundSummary {
            total_requested,
            total_approved,
            total_amount_refunded,
            avg_processing_time,
        }
    }

    pub(crate) fn get_merchant_refund_count(env: &Env, merchant: &Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::MerchantRefundCount(merchant.clone()))
            .unwrap_or(0)
    }

    // Issue #144: Notification hook functions
    pub(crate) const MAX_HOOKS_PER_EVENT: u32 = 10;

    /// Verify the subscriber address is a reachable contract that implements `ping()`.
    pub(crate) fn validate_notification_hook_subscriber(env: &Env, subscriber: &Address) -> Result<(), Error> {
        match env.try_invoke_contract::<(), soroban_sdk::InvokeError>(
            subscriber,
            &Symbol::new(env, "ping"),
            ().into_val(env),
        ) {
            Ok(Ok(_)) => Ok(()),
            _ => Err(Error::Ext(ExtError::InvalidHookAddress)),
        }
    }

    /// Register a notification hook for specific refund events
    pub fn register_notification_hook(
        env: Env,
        subscriber: Address,
        events: Vec<RefundEventType>,
    ) -> Result<u64, Error> {
        subscriber.require_auth();

        // Check that at least one event is specified
        if events.is_empty() {
            return Err(Error::Core(CoreError::InvalidAmount)); // Reusing error for invalid input
        }

        Self::validate_notification_hook_subscriber(&env, &subscriber)?;

        // Check max hooks per event type
        for event_type in events.iter() {
            let count: u32 = env
                .storage()
                .instance()
                .get(&SystemKey::HooksByEventCount(event_type.clone()))
                .unwrap_or(0);

            if count >= Self::MAX_HOOKS_PER_EVENT {
                return Err(Error::Ext(ExtError::MaxHooksPerEventReached));
            }
        }

        // Generate hook ID
        let hook_id: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::NotificationHookCounter)
            .unwrap_or(0)
            + 1;

        env.storage()
            .instance()
            .set(&SystemKey::NotificationHookCounter, &hook_id);

        // Create hook
        let hook = NotificationHook {
            hook_id,
            subscriber: subscriber.clone(),
            events: events.clone(),
            active: true,
        };

        // Store hook
        env.storage()
            .instance()
            .set(&SystemKey::NotificationHook(hook_id), &hook);

        // Index by event type
        for event_type in events.iter() {
            let count: u32 = env
                .storage()
                .instance()
                .get(&SystemKey::HooksByEventCount(event_type.clone()))
                .unwrap_or(0);

            env.storage().instance().set(
                &SystemKey::HooksByEvent(event_type.clone(), count as u64),
                &hook_id,
            );

            env.storage().instance().set(
                &SystemKey::HooksByEventCount(event_type.clone()),
                &(count + 1),
            );
        }

        // Index by subscriber
        let subscriber_count: u32 = env
            .storage()
            .instance()
            .get(&SystemKey::SubscriberHookCount(subscriber.clone()))
            .unwrap_or(0);

        env.storage().instance().set(
            &SystemKey::SubscriberHooks(subscriber.clone(), subscriber_count as u64),
            &hook_id,
        );

        env.storage().instance().set(
            &SystemKey::SubscriberHookCount(subscriber.clone()),
            &(subscriber_count + 1),
        );

        // Emit event
        (HookRegistered {
            hook_id,
            subscriber,
            event_count: events.len(),
        })
        .publish(&env);

        Ok(hook_id)
    }

    /// Deregister a notification hook
    pub fn deregister_hook(env: Env, subscriber: Address, hook_id: u64) -> Result<(), Error> {
        subscriber.require_auth();

        // Get hook
        let hook: NotificationHook = env
            .storage()
            .instance()
            .get(&SystemKey::NotificationHook(hook_id))
            .ok_or(Error::Ext(ExtError::HookNotFound))?;

        // Verify ownership
        if hook.subscriber != subscriber {
            return Err(Error::Ext(ExtError::HookNotOwnedBySubscriber));
        }

        // Mark as inactive
        let mut updated_hook = hook.clone();
        updated_hook.active = false;

        env.storage()
            .instance()
            .set(&SystemKey::NotificationHook(hook_id), &updated_hook);

        // Decrement per-event hook counters
        for event_type in hook.events.iter() {
            let count: u32 = env
                .storage()
                .instance()
                .get(&SystemKey::HooksByEventCount(event_type.clone()))
                .unwrap_or(0);
            if count > 0 {
                env.storage().instance().set(
                    &SystemKey::HooksByEventCount(event_type.clone()),
                    &(count - 1),
                );
            }
        }

        // Decrement per-subscriber hook counter
        let subscriber_count: u32 = env
            .storage()
            .instance()
            .get(&SystemKey::SubscriberHookCount(subscriber.clone()))
            .unwrap_or(0);
        if subscriber_count > 0 {
            env.storage().instance().set(
                &SystemKey::SubscriberHookCount(subscriber.clone()),
                &(subscriber_count - 1),
            );
        }

        // Emit event
        (HookDeregistered {
            hook_id,
            subscriber,
        })
        .publish(&env);

        Ok(())
    }

    /// Get all hooks registered for a specific event type
    pub fn get_hooks_for_event(env: Env, event_type: RefundEventType) -> Vec<NotificationHook> {
        let mut hooks: Vec<NotificationHook> = Vec::new(&env);

        let count: u32 = env
            .storage()
            .instance()
            .get(&SystemKey::HooksByEventCount(event_type.clone()))
            .unwrap_or(0);

        for i in 0..count {
            if let Some(hook_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&SystemKey::HooksByEvent(event_type.clone(), i as u64))
            {
                if let Some(hook) = env
                    .storage()
                    .instance()
                    .get::<_, NotificationHook>(&SystemKey::NotificationHook(hook_id))
                {
                    if hook.active {
                        hooks.push_back(hook);
                    }
                }
            }
        }

        hooks
    }

    /// Get all hooks for a subscriber
    pub fn get_subscriber_hooks(env: Env, subscriber: Address) -> Vec<NotificationHook> {
        let mut hooks: Vec<NotificationHook> = Vec::new(&env);

        let count: u32 = env
            .storage()
            .instance()
            .get(&SystemKey::SubscriberHookCount(subscriber.clone()))
            .unwrap_or(0);

        for i in 0..count {
            if let Some(hook_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&SystemKey::SubscriberHooks(subscriber.clone(), i as u64))
            {
                if let Some(hook) = env
                    .storage()
                    .instance()
                    .get::<_, NotificationHook>(&SystemKey::NotificationHook(hook_id))
                {
                    if hook.active {
                        hooks.push_back(hook);
                    }
                }
            }
        }

        hooks
    }

    /// Internal function to invoke hooks for a specific event
    pub(crate) fn invoke_hooks(env: &Env, event_type: RefundEventType, refund_id: u64) {
        let count: u32 = env
            .storage()
            .instance()
            .get(&SystemKey::HooksByEventCount(event_type.clone()))
            .unwrap_or(0);

        for i in 0..count {
            if let Some(hook_id) = env
                .storage()
                .instance()
                .get::<_, u64>(&SystemKey::HooksByEvent(event_type.clone(), i as u64))
            {
                if let Some(hook) = env
                    .storage()
                    .instance()
                    .get::<_, NotificationHook>(&SystemKey::NotificationHook(hook_id))
                {
                    if hook.active && hook.events.contains(&event_type) {
                        // Attempt to invoke the subscriber contract
                        // Using try_invoke_contract to isolate failures
                        let result = env.try_invoke_contract::<(), soroban_sdk::InvokeError>(
                            &hook.subscriber,
                            &Symbol::new(env, "on_refund_event"),
                            (event_type.clone(), refund_id).into_val(env),
                        );

                        // If hook invocation fails, emit failure event but don't revert
                        if result.is_err() {
                            (HookInvocationFailed {
                                hook_id: hook.hook_id,
                                subscriber: hook.subscriber.clone(),
                                event_type: event_type.clone(),
                                refund_id,
                            })
                            .publish(env);
                        }
                    }
                }
            }
        }
    }

    // ── Merchant standing ─────────────────────────────────────────────────

    /// Set a merchant's standing. Admin only.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_merchant_status(
        env: Env,
        admin: Address,
        merchant: Address,
        status: MerchantStatus,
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
            .set(&EligibilityKey::MerchantStatus(merchant.clone()), &status);

        MerchantStatusUpdated {
            merchant,
            status,
            updated_by: admin,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns a merchant's standing, defaulting to `Active` when unset.
    pub fn get_merchant_status(env: Env, merchant: Address) -> MerchantStatus {
        if Self::protection_debt_active(&env, &merchant) {
            return MerchantStatus::Suspended;
        }
        env.storage()
            .instance()
            .get(&EligibilityKey::MerchantStatus(merchant))
            .unwrap_or(MerchantStatus::Active)
    }

    pub(crate) fn require_merchant_active(env: &Env, merchant: &Address) -> Result<(), Error> {
        if Self::get_merchant_status(env.clone(), merchant.clone()) != MerchantStatus::Active {
            return Err(Error::Ext(ExtError::MerchantNotEligible));
        }
        Ok(())
    }

    /// Customers may still request refunds from a `Restricted` merchant;
    /// `Suspended` and `Sanctioned` merchants are blocked.
    pub(crate) fn require_merchant_not_suspended(env: &Env, merchant: &Address) -> Result<(), Error> {
        match Self::get_merchant_status(env.clone(), merchant.clone()) {
            MerchantStatus::Active | MerchantStatus::Restricted => Ok(()),
            _ => Err(Error::Ext(ExtError::MerchantNotEligible)),
        }
    }

    /// A refund pays out for an `Active` merchant, or for a `Restricted` one
    /// when the stored admin processes it (manual sign-off).
    pub(crate) fn require_merchant_settleable(env: &Env, merchant: &Address, processed_by: &Address) -> Result<(), Error> {
        match Self::get_merchant_status(env.clone(), merchant.clone()) {
            MerchantStatus::Active => Ok(()),
            MerchantStatus::Restricted => {
                let admin: Option<Address> = env.storage().instance().get(&DataKey::Admin);
                if admin.as_ref() == Some(processed_by) {
                    Ok(())
                } else {
                    Err(Error::Ext(ExtError::MerchantNotEligible))
                }
            }
            _ => Err(Error::Ext(ExtError::MerchantNotEligible)),
        }
    }

    // ── Refund-risk auto-throttling ───────────────────────────────────────

    /// Sets the refund-risk thresholds. Admin only. Ratios must satisfy
    /// `warning <= restricted <= suspended <= 10_000`, and the sample floor
    /// must be at least 1.
    pub fn set_merchant_risk_thresholds(
        env: Env,
        admin: Address,
        thresholds: MerchantRiskThresholds,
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
        if thresholds.warning_ratio_bps > thresholds.restricted_ratio_bps
            || thresholds.restricted_ratio_bps > thresholds.suspended_ratio_bps
            || thresholds.suspended_ratio_bps > 10_000
            || thresholds.min_sample_tx_count == 0
        {
            return Err(Error::Core(CoreError::InvalidAmount));
        }
        env.storage()
            .instance()
            .set(&EligibilityKey::RiskThresholds, &thresholds);
        Ok(())
    }

    /// The configured thresholds, if auto-throttling is on.
    pub fn get_merchant_risk_thresholds(env: Env) -> Option<MerchantRiskThresholds> {
        env.storage().instance().get(&EligibilityKey::RiskThresholds)
    }

    /// The merchant's refund-risk counters for the current window.
    pub fn get_merchant_risk_window(env: Env, merchant: Address) -> MerchantRiskWindow {
        Self::load_risk_window(&env, &merchant)
    }

    pub(crate) fn load_risk_window(env: &Env, merchant: &Address) -> MerchantRiskWindow {
        let now = env.ledger().timestamp();
        match storage::get_persistent::<_, MerchantRiskWindow>(
            env,
            &EligibilityKey::MerchantRisk(merchant.clone()),
        ) {
            Some(window) if now < window.window_start.saturating_add(MERCHANT_RISK_WINDOW_SECS) => {
                window
            }
            // No window yet, or it has elapsed: start a fresh one.
            _ => MerchantRiskWindow {
                window_start: now,
                refund_count: 0,
                high_risk_refund_count: 0,
                total_refund_volume: 0,
            },
        }
    }

    pub(crate) fn is_high_risk(reason: &RefundReasonCode) -> bool {
        matches!(
            reason,
            RefundReasonCode::Unauthorized
                | RefundReasonCode::NonDelivery
                | RefundReasonCode::ProductDefect
        )
    }

    /// Counts a substantiated (processed) refund against its merchant and,
    /// when thresholds are configured and the sample floor is met, escalates
    /// the merchant's standing: `Active` -> `Restricted` -> `Suspended`.
    /// It never lowers a standing and never touches `Sanctioned`.
    pub(crate) fn record_substantiated_refund(env: &Env, refund: &Refund) {
        let mut window = Self::load_risk_window(env, &refund.merchant);
        window.refund_count = window.refund_count.saturating_add(1);
        if Self::is_high_risk(&refund.reason_code) {
            window.high_risk_refund_count = window.high_risk_refund_count.saturating_add(1);
        }
        window.total_refund_volume = window.total_refund_volume.saturating_add(refund.amount);
        storage::set_persistent(env, &EligibilityKey::MerchantRisk(refund.merchant.clone()), &window);

        let thresholds: MerchantRiskThresholds =
            match env.storage().instance().get(&EligibilityKey::RiskThresholds) {
                Some(t) => t,
                None => return,
            };
        if window.refund_count < thresholds.min_sample_tx_count {
            return;
        }
        let ratio_bps =
            (window.high_risk_refund_count as u64 * 10_000 / window.refund_count as u64) as u32;
        let from = Self::get_merchant_status(env.clone(), refund.merchant.clone());
        let to = if ratio_bps >= thresholds.suspended_ratio_bps {
            MerchantStatus::Suspended
        } else if ratio_bps >= thresholds.restricted_ratio_bps {
            MerchantStatus::Restricted
        } else {
            from.clone()
        };
        let escalates = matches!(
            (&from, &to),
            (MerchantStatus::Active, MerchantStatus::Restricted)
                | (MerchantStatus::Active, MerchantStatus::Suspended)
                | (MerchantStatus::Restricted, MerchantStatus::Suspended)
        );
        if escalates {
            env.storage()
                .instance()
                .set(&EligibilityKey::MerchantStatus(refund.merchant.clone()), &to);
        } else if ratio_bps < thresholds.warning_ratio_bps || from != MerchantStatus::Active {
            return;
        }
        MerchantAutoThrottled {
            merchant: refund.merchant.clone(),
            from: from.clone(),
            to: if escalates { to } else { from },
            ratio_bps,
            sample_size: window.refund_count,
        }
        .publish(env);
    }

    // ── Issue #148: Customer eligibility registry ─────────────────────────

    /// Set or update the refund eligibility rule for a customer under a specific merchant.
    /// Only the merchant themselves or the admin may call this.
    pub fn set_refund_eligibility(
        env: Env,
        merchant: Address,
        customer: Address,
        rule: EligibilityRule,
        reason_hash: BytesN<32>,
    ) -> Result<(), Error> {
        // Require merchant auth; admin can also call via mock_all_auths in tests
        merchant.require_auth();
        Self::write_refund_eligibility(&env, merchant, customer, rule, reason_hash);
        Ok(())
    }

    /// Stores an eligibility entry (keeping any category terms) without an
    /// auth check, so authenticated entry points can share it.
    pub(crate) fn write_refund_eligibility(
        env: &Env,
        merchant: Address,
        customer: Address,
        rule: EligibilityRule,
        reason_hash: BytesN<32>,
    ) {
        let key = EligibilityKey::Entry(merchant.clone(), customer.clone());
        let existing: Option<RefundEligibilityEntry> = env.storage().instance().get(&key);
        let is_new = existing.is_none();
        // Issue #234: changing the rule keeps any configured category terms.
        let entry = match existing {
            Some(mut entry) => {
                entry.rule = rule.clone();
                entry.reason_hash = reason_hash;
                entry.set_at = env.ledger().timestamp();
                entry
            }
            None => RefundEligibilityEntry {
                customer: customer.clone(),
                merchant: merchant.clone(),
                rule: rule.clone(),
                reason_hash,
                set_at: env.ledger().timestamp(),
                category_bitmask: 0,
                restocking_fee_bps: 0,
                max_restocking_fee_cap: 0,
                allow_partial_consumption: true,
                exempt_reason_codes: Vec::new(env),
            },
        };
        env.storage().instance().set(&key, &entry);

        // If this is a new entry, append to the merchant's customer index
        if is_new {
            let count: u64 = env
                .storage()
                .instance()
                .get(&EligibilityKey::MerchantCustomerCount(merchant.clone()))
                .unwrap_or(0);
            env.storage().instance().set(
                &EligibilityKey::MerchantCustomerIndex(merchant.clone(), count),
                &customer,
            );
            env.storage().instance().set(
                &EligibilityKey::MerchantCustomerCount(merchant.clone()),
                &(count + 1),
            );
        }

        (EligibilitySet {
            merchant,
            customer,
            rule,
        })
        .publish(env);
    }

    /// Issue #234: configure category-specific refund terms for a (merchant,
    /// customer) pair. Creates an `Allow` entry if none exists.
    ///
    /// # Errors
    /// Returns `RestockingFeeTooHigh` if `restocking_fee_bps` exceeds
    /// `MAX_RESTOCKING_FEE_BPS` and `InvalidAmount` for a negative cap.
    pub fn set_refund_eligibility_terms(
        env: Env,
        merchant: Address,
        customer: Address,
        category_bitmask: u64,
        restocking_fee_bps: u32,
        max_restocking_fee_cap: i128,
        allow_partial_consumption: bool,
        exempt_reason_codes: Vec<RefundReasonCode>,
    ) -> Result<(), Error> {
        merchant.require_auth();
        if restocking_fee_bps > MAX_RESTOCKING_FEE_BPS {
            return Err(Error::Ext(ExtError::RestockingFeeTooHigh));
        }
        if max_restocking_fee_cap < 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let key = EligibilityKey::Entry(merchant.clone(), customer.clone());
        if !env.storage().instance().has(&key) {
            Self::write_refund_eligibility(
                &env,
                merchant.clone(),
                customer.clone(),
                EligibilityRule::Allow,
                BytesN::from_array(&env, &[0u8; 32]),
            );
        }
        let mut entry: RefundEligibilityEntry = env.storage().instance().get(&key).unwrap();
        entry.category_bitmask = category_bitmask;
        entry.restocking_fee_bps = restocking_fee_bps;
        entry.max_restocking_fee_cap = max_restocking_fee_cap;
        entry.allow_partial_consumption = allow_partial_consumption;
        entry.exempt_reason_codes = exempt_reason_codes;
        entry.set_at = env.ledger().timestamp();
        env.storage().instance().set(&key, &entry);
        Ok(())
    }

    /// Issue #234: the eligibility entry whose category terms apply to a
    /// refund of `payment_id`, if any.
    pub(crate) fn matching_eligibility_terms(
        env: &Env,
        merchant: &Address,
        customer: &Address,
        payment_id: u64,
    ) -> Option<RefundEligibilityEntry> {
        let entry: RefundEligibilityEntry = env
            .storage()
            .instance()
            .get(&EligibilityKey::Entry(merchant.clone(), customer.clone()))?;
        if entry.category_bitmask == 0 {
            return Some(entry);
        }
        let category: u32 = env
            .storage()
            .instance()
            .get(&RefundExtKey::PaymentCategoryTag(payment_id))?;
        if category < 64 && entry.category_bitmask & (1u64 << category) != 0 {
            Some(entry)
        } else {
            None
        }
    }

    /// Issue #234: restocking fee for a refund. Defect, fraud and duplicate
    /// claims are statutorily exempt regardless of merchant configuration.
    pub(crate) fn restocking_fee(env: &Env, refund: &Refund) -> i128 {
        if matches!(
            refund.reason_code,
            RefundReasonCode::Unauthorized
                | RefundReasonCode::DuplicateCharge
                | RefundReasonCode::ProductDefect
        ) {
            return 0;
        }
        match Self::matching_eligibility_terms(
            env,
            &refund.merchant,
            &refund.customer,
            refund.payment_id,
        ) {
            Some(terms) if !terms.exempt_reason_codes.contains(&refund.reason_code) => {
                let fee = refund.amount.saturating_mul(terms.restocking_fee_bps as i128) / 10_000;
                core::cmp::min(terms.max_restocking_fee_cap, fee)
            }
            _ => 0,
        }
    }

    /// Return the eligibility rule for a (merchant, customer) pair.
    /// Defaults to `Allow` when no entry exists.
    pub fn check_refund_eligibility(
        env: Env,
        merchant: Address,
        customer: Address,
    ) -> EligibilityRule {
        Self::check_refund_eligibility_internal(&env, &merchant, &customer)
    }

    /// Internal version that borrows `env` by reference.
    pub(crate) fn check_refund_eligibility_internal(
        env: &Env,
        merchant: &Address,
        customer: &Address,
    ) -> EligibilityRule {
        env.storage()
            .instance()
            .get::<EligibilityKey, RefundEligibilityEntry>(&EligibilityKey::Entry(
                merchant.clone(),
                customer.clone(),
            ))
            .map(|e| e.rule)
            .unwrap_or(EligibilityRule::Allow)
    }

    /// Remove an eligibility entry for a (merchant, customer) pair.
    /// Returns `EligibilityEntryNotFound` if no entry exists.
    /// Only the merchant or admin may call this.
    pub fn remove_refund_eligibility(
        env: Env,
        merchant: Address,
        customer: Address,
    ) -> Result<(), Error> {
        merchant.require_auth();

        let key = EligibilityKey::Entry(merchant.clone(), customer.clone());
        if !env.storage().instance().has(&key) {
            return Err(Error::Ext(ExtError::EligibilityEntryNotFound));
        }
        env.storage().instance().remove(&key);

        // Compact the merchant's customer index by swapping with the last element
        let count: u64 = env
            .storage()
            .instance()
            .get(&EligibilityKey::MerchantCustomerCount(merchant.clone()))
            .unwrap_or(0);

        if count > 0 {
            // Find the position of this customer in the index
            let mut found_index: Option<u64> = None;
            for i in 0..count {
                let idx_key = EligibilityKey::MerchantCustomerIndex(merchant.clone(), i);
                if let Some(addr) = env
                    .storage()
                    .instance()
                    .get::<EligibilityKey, Address>(&idx_key)
                {
                    if addr == customer {
                        found_index = Some(i);
                        break;
                    }
                }
            }

            if let Some(pos) = found_index {
                let last = count - 1;
                if pos != last {
                    // Swap with last
                    let last_key = EligibilityKey::MerchantCustomerIndex(merchant.clone(), last);
                    let last_addr: Address = env.storage().instance().get(&last_key).unwrap();
                    env.storage().instance().set(
                        &EligibilityKey::MerchantCustomerIndex(merchant.clone(), pos),
                        &last_addr,
                    );
                }
                // Remove the last slot
                env.storage()
                    .instance()
                    .remove(&EligibilityKey::MerchantCustomerIndex(
                        merchant.clone(),
                        last,
                    ));
                env.storage().instance().set(
                    &EligibilityKey::MerchantCustomerCount(merchant.clone()),
                    &last,
                );
            }
        }

        (EligibilityRemoved { merchant, customer }).publish(&env);

        Ok(())
    }

    /// Return all eligibility entries for a merchant.
    pub fn get_merchant_eligibility_list(
        env: Env,
        merchant: Address,
    ) -> Vec<RefundEligibilityEntry> {
        let mut results = Vec::new(&env);
        let count: u64 = env
            .storage()
            .instance()
            .get(&EligibilityKey::MerchantCustomerCount(merchant.clone()))
            .unwrap_or(0);

        for i in 0..count {
            if let Some(customer) = env.storage().instance().get::<EligibilityKey, Address>(
                &EligibilityKey::MerchantCustomerIndex(merchant.clone(), i),
            ) {
                if let Some(entry) = env
                    .storage()
                    .instance()
                    .get::<EligibilityKey, RefundEligibilityEntry>(&EligibilityKey::Entry(
                        merchant.clone(),
                        customer,
                    ))
                {
                    results.push_back(entry);
                }
            }
        }

        results
    }
}
