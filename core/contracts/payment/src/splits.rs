//! Split-payment DAG, payment forwarding rules and platform fee sweep logic
//! (issue #550).
//!
//! The entry points live in this module's own `#[contractimpl]` block
//! (the pattern escrow's `retainer.rs` already uses), with identical names
//! and signatures, so the exported Soroban WASM ABI is unchanged while the
//! monolith shrinks. Auth, reentrancy-guard scopes
//! and Checks-Effects-Interactions ordering are exactly as they were in
//! `lib.rs` — this is a move, not a rewrite.

use super::*;

#[contractimpl]
impl PaymentContract {
    /// Configures automatic payment forwarding for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant setting up forwarding (must authorize)
    /// * `forward_to` - The address to forward a portion of payments to
    /// * `forward_bps` - The percentage to forward in basis points (1-10000)
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the forward_bps is invalid, a forwarding loop
    /// is detected, or the contract is paused.
    pub fn set_payment_forward(
        env: Env,
        merchant: Address,
        forward_to: Address,
        forward_bps: u32,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "set_payment_forward")?;
        merchant.require_auth();

        // Validate forward_bps: must be between 1 and 10000
        if let Err(_) = Self::validate_bps(forward_bps) {
            return Err(Error::Feature(FeatureError::InvalidForwardBps));
        }

        // Get configured max depth (default 5)
        let max_depth: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MaxForwardDepth))
            .unwrap_or(5);

        // Detect cycles and enforce depth limit by walking the forward chain
        {
            let mut current = forward_to.clone();
            for _depth in 0..max_depth {
                if current == merchant {
                    return Err(Error::Feature(FeatureError::ForwardLoop));
                }
                match env
                    .storage()
                    .instance()
                    .get::<DataKey, PaymentForwardConfig>(&DataKey::Feature(
                        FeatureKey::PaymentForwardConfig(current.clone()),
                    )) {
                    Some(next) => current = next.forward_to,
                    None => break,
                }
            }
            // If we exhausted max_depth iterations, the chain is too long
            if env
                .storage()
                .instance()
                .has(&DataKey::Feature(FeatureKey::PaymentForwardConfig(
                    current.clone(),
                )))
            {
                return Err(Error::Feature(FeatureError::ForwardLoop));
            }
        }

        // Create and store the forward config
        let config = PaymentForwardConfig {
            merchant: merchant.clone(),
            forward_to: forward_to.clone(),
            forward_bps,
            active: true,
        };

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentForwardConfig(merchant.clone())),
            &config,
        );

        (PaymentForwardConfigSet {
            merchant: merchant.clone(),
            forward_to,
            forward_bps,
        })
        .publish(&env);

        Ok(())
    }

    /// Removes the payment forwarding configuration for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant removing forwarding (must authorize)
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if no forwarding config exists or the contract is paused.
    pub fn remove_payment_forward(env: Env, merchant: Address) -> Result<(), Error> {
        Self::require_not_paused(&env, "remove_payment_forward")?;
        merchant.require_auth();

        // Check if the forward config exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Feature(FeatureKey::PaymentForwardConfig(
                merchant.clone(),
            )))
        {
            return Err(Error::Feature(FeatureError::ForwardConfigNotFound));
        }

        // Remove the forward config
        env.storage()
            .instance()
            .remove(&DataKey::Feature(FeatureKey::PaymentForwardConfig(
                merchant.clone(),
            )));

        (PaymentForwardConfigRemoved {
            merchant: merchant.clone(),
        })
        .publish(&env);

        Ok(())
    }

    /// Retrieves the payment forwarding configuration for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    ///
    /// # Returns
    /// `Ok(PaymentForwardConfig)` if configured, or an error if no config is found.
    pub fn get_forward_config(env: Env, merchant: Address) -> Result<PaymentForwardConfig, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentForwardConfig(
                merchant,
            )))
            .ok_or(Error::Feature(FeatureError::ForwardConfigNotFound))
    }

    /// Creates a split payment that distributes funds to multiple recipients.
    ///
    /// Each recipient specifies their share in basis points; total shares must equal 10000.
    /// Up to 10 recipients are allowed. The payment is created in `Pending` status.
    ///
    /// # Arguments
    /// * `customer` - The customer initiating the payment (must authorize).
    /// * `merchant` - The primary merchant for the payment.
    /// * `amount` - Total payment amount in base token units.
    /// * `token` - Address of the token contract.
    /// * `recipients` - Vector of `SplitRecipient` with addresses and share_bps.
    ///
    /// # Returns
    /// The payment ID on success.
    ///
    /// # Errors
    /// Returns an error if there are too many recipients, shares don't sum to 10000,
    /// the customer is a recipient, a recipient share is below the minimum,
    /// or the customer's spend limit is exceeded.
    pub fn create_split_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        recipients: Vec<SplitRecipient>,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        customer.require_auth();

        if recipients.len() > 10 {
            return Err(Error::Feature(FeatureError::TooManyRecipients));
        }

        let total_bps: u32 = recipients.iter().map(|r| r.share_bps).sum();
        if total_bps != 10000 {
            return Err(Error::Feature(FeatureError::InvalidSplitShares));
        }

        for r in recipients.iter() {
            if r.address == customer {
                return Err(Error::Feature(FeatureError::SenderIsRecipient));
            }
        }

        let min_split: Option<i128> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinSplitAmount));
        if let Some(min_amount) = min_split {
            for r in recipients.iter() {
                let share = (amount * r.share_bps as i128) / 10000;
                if share < min_amount {
                    return Err(Error::Feature(FeatureError::BelowMinSplitAmount));
                }
            }
        }

        // Check customer spend limit (#282)
        PaymentContract::check_and_update_spend_limit(&env, &customer, amount)?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Counter))
            .unwrap_or(0);
        let payment_id = counter + 1;

        let token_client = token::Client::new(&env, &token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&customer, &contract_address, &amount);

        let current_timestamp = env.ledger().timestamp();
        let payment = Payment {
            id: payment_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token,
            currency: Currency::USDC,
            status: PaymentStatus::Pending,
            created_at: current_timestamp,
            expires_at: 0,
            metadata: String::from_str(&env, ""),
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
                customer.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Payments(customer.clone(), customer_count)),
            &payment_id,
        );
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::PaymentCount(customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                merchant.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Payments(merchant.clone(), merchant_count)),
            &payment_id,
        );
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::PaymentCount(merchant.clone())),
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
                    merchant.clone(),
                    page_num,
                )))
                .unwrap_or_else(|| Vec::new(&env));
            page.push_back(payment_id);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                    merchant.clone(),
                    page_num,
                )),
                &page,
            );
        }

        // Update global analytics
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
        analytics.total_payments_created += 1;
        analytics.total_volume += amount;
        if customer_count == 0 {
            analytics.unique_customers += 1;
        }
        if merchant_count == 0 {
            analytics.unique_merchants += 1;
            let global_count: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::GlobalMerchantCount))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Merchant(MerchantDataKey::GlobalList(global_count)),
                &merchant,
            );
            env.storage().instance().set(
                &DataKey::Config(ConfigKey::GlobalMerchantCount),
                &(global_count + 1),
            );
        }
        env.storage()
            .instance()
            .set(&DataKey::Feature(FeatureKey::PaymentAnalytics), &analytics);

        // Update merchant analytics (per-merchant total volume)
        let mut m_analytics: MerchantAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::Analytics(
                merchant.clone(),
            )))
            .unwrap_or(MerchantAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_completed: 0,
                total_cancelled: 0,
                total_refunded: 0,
                total_refunded_volume: 0,
            });
        m_analytics.total_payments += 1;
        m_analytics.total_volume += amount;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Analytics(merchant.clone())),
            &m_analytics,
        );

        // Update customer analytics
        let mut c_analytics: CustomerAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::Analytics(
                customer.clone(),
            )))
            .unwrap_or(CustomerAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_refunds: 0,
                avg_transaction_size: 0,
                peak_hour: 0,
                top_merchant: None,
                top_merchant_volume: 0,
                first_payment_at: 0,
                last_payment_at: 0,
            });
        c_analytics.total_payments += 1;
        c_analytics.total_volume += amount;
        c_analytics.avg_transaction_size =
            c_analytics.total_volume / (c_analytics.total_payments as i128);
        if c_analytics.first_payment_at == 0 {
            c_analytics.first_payment_at = current_timestamp;
        }
        c_analytics.last_payment_at = current_timestamp;

        // Track per-merchant volume
        let prev_merchant_vol: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::MerchantVolume(
                customer.clone(),
                merchant.clone(),
            )))
            .unwrap_or(0);
        let new_merchant_vol = prev_merchant_vol + amount;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::MerchantVolume(
                customer.clone(),
                merchant.clone(),
            )),
            &new_merchant_vol,
        );
        if prev_merchant_vol == 0 {
            let m_count: u64 = env
                .storage()
                .instance()
                .get(&DataKey::Customer(CustomerDataKey::MerchantCount(
                    customer.clone(),
                )))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::MerchantList(customer.clone(), m_count)),
                &merchant,
            );
            env.storage().instance().set(
                &DataKey::Customer(CustomerDataKey::MerchantCount(customer.clone())),
                &(m_count + 1),
            );
        }
        if new_merchant_vol > c_analytics.top_merchant_volume {
            c_analytics.top_merchant_volume = new_merchant_vol;
            c_analytics.top_merchant = Some(merchant.clone());
        }
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Analytics(customer.clone())),
            &c_analytics,
        );

        let config = PaymentSplitConfig {
            payment_id,
            recipients,
            executed: false,
        };
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::SplitConfig(payment_id)),
            &config,
        );

        (PaymentCreated {
            payment_id,
            customer,
            merchant,
            amount,
        })
        .publish(&env);

        // Funds are now held: storage must outlive the payment's deadline.
        Self::keep_payment_alive(&env, payment_id);

        Ok(payment_id)
    }

    /// Executes the settlement of a split payment, distributing funds to recipients.
    ///
    /// Only callable by an admin. Each recipient receives their pro-rata share
    /// based on the `share_bps` values. The split config is marked as executed.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must authorize).
    /// * `payment_id` - The ID of the split payment to settle.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the split config is not found, already executed,
    /// or the payment is not found.
    pub fn execute_split_settlement(
        env: Env,
        admin: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();

        let mut config: PaymentSplitConfig = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SplitConfig(payment_id)))
            .ok_or(Error::Feature(FeatureError::SplitConfigNotFound))?;

        if config.executed {
            return Err(Error::Feature(FeatureError::SplitAlreadyExecuted));
        }

        let mut payment: Payment = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Data(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;

        // Prevent double-spending: ensure payment is still Pending
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let token_client = token::Client::new(&env, &payment.token);
        let contract_address = env.current_contract_address();

        for recipient in config.recipients.iter() {
            let share = (payment.amount * recipient.share_bps as i128) / 10000;
            token_client.transfer(&contract_address, &recipient.address, &share);
        }

        config.executed = true;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::SplitConfig(payment_id)),
            &config,
        );

        // Mark payment as Completed to prevent subsequent complete_payment calls
        payment.status = PaymentStatus::Completed;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        Ok(())
    }

    /// Returns the split configuration for a payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID.
    ///
    /// # Returns
    /// `Some(PaymentSplitConfig)` if a split was configured, `None` otherwise.
    pub fn get_split_config(env: Env, payment_id: u64) -> Option<PaymentSplitConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SplitConfig(payment_id)))
    }

    /// Sets the minimum amount per split recipient for split payments.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `min_amount` - Minimum amount each recipient must receive.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn set_min_split_amount(env: Env, admin: Address, min_amount: i128) -> Result<(), Error> {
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
            .set(&DataKey::Config(ConfigKey::MinSplitAmount), &min_amount);
        Ok(())
    }

    /// Returns the minimum amount configured for split payments.
    ///
    /// # Returns
    /// `Some(i128)` if configured, `None` if no minimum is set.
    pub fn get_min_split_amount(env: Env) -> Option<i128> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinSplitAmount))
    }

    // ── FEE SWEEP (#216) ─────────────────────────────────────────────────────

    /// Sets the recipient address for platform fee sweeps.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `recipient` - The address that will receive swept fees.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn set_sweep_recipient(env: Env, admin: Address, recipient: Address) -> Result<(), Error> {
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
            .set(&DataKey::Feature(FeatureKey::SweepRecipient), &recipient);
        Ok(())
    }

    /// Sweeps all accumulated platform fees to the configured recipient.
    ///
    /// Transfers the full accumulated fee balance, resets the counter,
    /// and records the sweep in history.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    ///
    /// # Returns
    /// The amount swept as `i128`.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin, the sweep recipient
    /// is not set, the fee config is missing, or there are no fees to sweep.
    pub fn sweep_platform_fees(env: Env, admin: Address) -> Result<i128, Error> {
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        let amount = if accumulated > 0 { accumulated } else { 0 };
        Self::sweep_fees(env, admin, amount)
    }

    /// Sweeps up to `sweep_amount` of accumulated platform fees to the configured recipient.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `sweep_amount` - The amount of accumulated fees to sweep.
    ///
    /// # Returns
    /// The amount swept as `i128`.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin, the sweep recipient
    /// is not set, accumulated fees are empty, `sweep_amount` exceeds accumulated fees,
    /// or multisig approval is required for amounts above threshold.
    pub fn sweep_fees(env: Env, admin: Address, sweep_amount: i128) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let recipient: Address = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SweepRecipient))
            .ok_or(Error::Feature(FeatureError::SweepRecipientNotSet))?;
        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0);
        if accumulated <= 0 {
            return Err(Error::Feature(FeatureError::NothingToSweep));
        }

        // Issue #111: the swept amount must be positive and never exceed the
        // accumulated fees, so a sweep can't dip into merchant settlements.
        if sweep_amount <= 0 || sweep_amount > accumulated {
            return Err(Error::Feature(FeatureError::InsufficientFees));
        }

        // Issue #111: sweeps above the large-payment threshold need multisig.
        let threshold = PaymentContract::get_large_payment_threshold(env.clone());
        let multisig_threshold = if threshold > 0 { threshold } else { 1_000_000 };
        if sweep_amount > multisig_threshold && config.required_signatures > 1 {
            return Err(Error::Proposal(ProposalError::RequiresMultiSig));
        }

        let fee_config: FeeConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig))
            .ok_or(Error::Feature(FeatureError::FeeConfigNotFound))?;

        // Security check: Ensure sweep won't encroach on merchant pending settlements or prepaid liabilities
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
        if sweep_amount > available {
            return Err(Error::Feature(FeatureError::InsufficientBalanceForSweep));
        }

        let token_client = token::Client::new(&env, &fee_config.fee_token);
        token_client.transfer(&env.current_contract_address(), &recipient, &sweep_amount);
        let remaining = accumulated - sweep_amount;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::AccumulatedFees), &remaining);
        let sweep_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SweepCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Feature(FeatureKey::SweepCounter), &sweep_id);
        let record = FeeSweepRecord {
            sweep_id,
            amount: sweep_amount,
            token: fee_config.fee_token,
            recipient,
            swept_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::SweepHistory(sweep_id)),
            &record,
        );
        Ok(sweep_amount)
    }

    /// Returns the most recent fee sweep records, up to the specified limit.
    ///
    /// # Arguments
    /// * `limit` - Maximum number of sweep records to return.
    ///
    /// # Returns
    /// A vector of `FeeSweepRecord`, ordered from oldest to newest within the limit.
    pub fn get_sweep_history(env: Env, limit: u32) -> Vec<FeeSweepRecord> {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SweepCounter))
            .unwrap_or(0);
        let mut result = Vec::new(&env);
        let start = if total > limit as u64 {
            total - limit as u64 + 1
        } else {
            1
        };
        for i in start..=total {
            if let Some(record) = env
                .storage()
                .instance()
                .get(&DataKey::Feature(FeatureKey::SweepHistory(i)))
            {
                result.push_back(record);
            }
        }
        result
    }

    /// Returns the total accumulated platform fees available for sweeping.
    ///
    /// # Returns
    /// Accumulated fees as `i128`.
    pub fn get_sweepable_balance(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
            .unwrap_or(0)
    }

    // ── CUSTOMER SPEND LIMITS (#217) ─────────────────────────────────────────

    /// Admin sets the maximum forward chain depth.
    ///
    /// # Arguments
    /// * `admin` - The admin address (must be in multisig config)
    /// * `max_depth` - Maximum allowed hops in a forward chain (default: 5)
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized or contract is paused.
    pub fn set_max_forward_depth(env: Env, admin: Address, max_depth: u32) -> Result<(), Error> {
        Self::require_not_paused(&env, "set_max_forward_depth")?;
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
            .set(&DataKey::Config(ConfigKey::MaxForwardDepth), &max_depth);
        Ok(())
    }

    /// Returns the maximum forward chain depth.
    pub fn get_max_forward_depth(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MaxForwardDepth))
            .unwrap_or(5)
    }
}
