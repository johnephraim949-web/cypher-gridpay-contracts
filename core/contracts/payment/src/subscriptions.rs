//! Recurring subscriptions, metered billing, time-of-use tariffs, trials
//! and dunning retry logic (issue #550).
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
    /// Returns active subscription IDs for a merchant (100 per page).
    pub fn get_merchant_subscriptions(env: Env, merchant: Address, page: u64) -> Vec<u64> {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(
                MerchantDataKey::MerchantActiveSubscriptions(merchant, page),
            ))
            .unwrap_or_else(|| Vec::new(&env))
    }

    /// Create a new subscription. The customer authorises the creation.
    /// `interval`             – seconds between each automatic payment
    /// `duration`             – total lifetime in seconds (0 = indefinite)
    /// `max_retries`          – how many times to retry a failed cycle (0 uses DEFAULT)
    /// `trial_period_seconds` – free trial duration in seconds (0 = no trial)
    pub fn create_subscription(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        interval: u64,
        duration: u64,
        max_retries: u64,
        metadata: String,
        trial_period_seconds: u64,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_subscription")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        customer.require_auth();

        if !PaymentContract::is_valid_currency(&currency) {
            return Err(Error::Basic(BasicError::InvalidCurrency));
        }
        if metadata.len() > MAX_METADATA_SIZE {
            return Err(Error::Basic(BasicError::MetadataTooLarge));
        }
        if interval == 0 {
            // return Err(Error::InvalidInterval);
            return Err(Error::Basic(BasicError::InvalidInterval));
        }
        if !Self::is_token_allowed(&env, &token) {
            return Err(Error::Payment(PaymentError::TokenNotAllowed));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Counter))
            .unwrap_or(0);
        let sub_id = counter + 1;

        let now = env.ledger().timestamp();
        let ends_at = if duration > 0 { now + duration } else { 0 };
        let retries = if max_retries == 0 {
            DEFAULT_MAX_RETRIES
        } else {
            max_retries
        };

        let trial_ends_at = if trial_period_seconds > 0 {
            now + trial_period_seconds
        } else {
            0
        };

        let sub = Subscription {
            id: sub_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token,
            currency,
            interval,
            duration,
            status: SubscriptionStatus::Active,
            created_at: now,
            next_payment_at: now + interval,
            ends_at,
            payment_count: 0,
            retry_count: 0,
            max_retries: retries,
            metadata,
            trial_data: SubscriptionTrialData {
                period_seconds: trial_period_seconds,
                ends_at: trial_ends_at,
                converted: false,
                locked_conversion_amount: amount,
                notice_emitted_at: None,
                min_notice_lead_secs: if trial_period_seconds == 0 {
                    0
                } else {
                    (trial_period_seconds / 2)
                        .max(1)
                        .min(DEFAULT_TRIAL_NOTICE_MIN_LEAD_SECS)
                },
                post_trial_cancel_grace_secs: if trial_period_seconds == 0 {
                    0
                } else {
                    POST_TRIAL_CANCEL_GRACE_SECS
                },
                conversion_charge_amount: None,
                conversion_charged_at: None,
                post_conversion_usage_units: 0,
                conversion_charge_reversed: false,
            },
            pause_data: SubscriptionPauseData {
                last_paused_at: 0,
                total_pause_duration: 0,
                proration_enabled: false,
            },
        };

        env.storage()
            .instance()
            .set(&DataKey::Subscription(SubscriptionKey::Data(sub_id)), &sub);
        env.storage()
            .instance()
            .set(&DataKey::Subscription(SubscriptionKey::Counter), &sub_id);

        // Index by customer
        let c_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::SubscriptionCount(
                customer.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Subscriptions(customer.clone(), c_count)),
            &sub_id,
        );
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::SubscriptionCount(customer)),
            &(c_count + 1),
        );

        // Index by merchant
        let m_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::SubscriptionCount(
                merchant.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Subscriptions(merchant.clone(), m_count)),
            &sub_id,
        );
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::SubscriptionCount(merchant.clone())),
            &(m_count + 1),
        );

        Self::add_to_merchant_active_subscriptions(&env, &merchant, sub_id);

        (SubscriptionCreated {
            subscription_id: sub_id,
            customer: sub.customer.clone(),
            merchant: sub.merchant.clone(),
            amount: sub.amount,
            interval: sub.interval,
        })
        .publish(&env);

        // Emit TrialStarted if trial is active
        if sub.trial_data.ends_at > 0 {
            (TrialStarted {
                subscription_id: sub_id,
                trial_ends_at: sub.trial_data.ends_at,
            })
            .publish(&env);
        }

        Ok(sub_id)
    }

    /// Extend the trial period for a subscription. Only callable by the merchant before the trial expires.
    /// The total trial duration cannot exceed `MAX_TRIAL_DURATION`.
    pub fn extend_trial(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        additional_seconds: u64,
    ) -> Result<(), Error> {
        merchant.require_auth();

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::NotFound))?;

        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if sub.trial_data.ends_at == 0 {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let now = env.ledger().timestamp();
        if now >= sub.trial_data.ends_at {
            return Err(Error::Subscription(SubscriptionError::TrialExpired));
        }

        let new_total = sub
            .trial_data
            .period_seconds
            .checked_add(additional_seconds)
            .ok_or(Error::Subscription(
                SubscriptionError::MaxTrialDurationExceeded,
            ))?;

        if new_total > MAX_TRIAL_DURATION {
            return Err(Error::Subscription(
                SubscriptionError::MaxTrialDurationExceeded,
            ));
        }

        sub.trial_data.ends_at = sub
            .trial_data
            .ends_at
            .checked_add(additional_seconds)
            .ok_or(Error::Subscription(
                SubscriptionError::MaxTrialDurationExceeded,
            ))?;
        sub.trial_data.period_seconds = new_total;
        sub.trial_data.notice_emitted_at = None;

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        Ok(())
    }

    /// Emit the required on-chain notice before a trial converts to a paid subscription.
    /// Only the subscription merchant may publish the notice.
    pub fn emit_trial_conversion_notice(env: Env, subscription_id: u64) -> Result<(), Error> {
        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::NotFound))?;
        sub.merchant.require_auth();

        if sub.trial_data.ends_at == 0 || sub.trial_data.converted {
            return Err(Error::Subscription(SubscriptionError::TrialExpired));
        }
        if sub.trial_data.notice_emitted_at.is_some() {
            return Err(Error::Subscription(
                SubscriptionError::TrialNoticeAlreadyEmitted,
            ));
        }

        let now = env.ledger().timestamp();
        let earliest_notice_at = sub
            .trial_data
            .ends_at
            .saturating_sub(MAX_TRIAL_NOTICE_LEAD_SECS);
        let latest_notice_at = sub
            .trial_data
            .ends_at
            .saturating_sub(sub.trial_data.min_notice_lead_secs);
        if now <= sub.created_at || now < earliest_notice_at || now > latest_notice_at {
            return Err(Error::Subscription(
                SubscriptionError::InvalidTrialNoticeWindow,
            ));
        }

        sub.trial_data.notice_emitted_at = Some(now);
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        (TrialConversionNoticeEmitted {
            subscription_id,
            conversion_amount: sub.trial_data.locked_conversion_amount,
            notice_emitted_at: now,
            trial_ends_at: sub.trial_data.ends_at,
        })
        .publish(&env);

        Ok(())
    }

    /// Record customer consent for a new trial conversion amount.
    /// Any previous conversion notice is invalidated and must be emitted again.
    pub fn authorize_trial_conversion(
        env: Env,
        customer: Address,
        subscription_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        customer.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::NotFound))?;
        if sub.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if sub.trial_data.ends_at == 0
            || sub.trial_data.converted
            || env.ledger().timestamp() >= sub.trial_data.ends_at
        {
            return Err(Error::Subscription(SubscriptionError::TrialExpired));
        }

        sub.amount = amount;
        sub.trial_data.locked_conversion_amount = amount;
        sub.trial_data.notice_emitted_at = None;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        Ok(())
    }

    /// Report usage during the post-conversion grace period.
    /// A customer cancellation is refundable only while no usage has been reported.
    pub fn report_trial_conversion_usage(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        units: u64,
    ) -> Result<(), Error> {
        merchant.require_auth();
        if units == 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::NotFound))?;
        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let charged_at = sub
            .trial_data
            .conversion_charged_at
            .ok_or(Error::Subscription(
                SubscriptionError::TrialUsageWindowClosed,
            ))?;
        if !sub.trial_data.converted
            || sub.status != SubscriptionStatus::Active
            || now > charged_at.saturating_add(sub.trial_data.post_trial_cancel_grace_secs)
        {
            return Err(Error::Subscription(
                SubscriptionError::TrialUsageWindowClosed,
            ));
        }
        sub.trial_data.post_conversion_usage_units = sub
            .trial_data
            .post_conversion_usage_units
            .checked_add(units)
            .ok_or(Error::Payment(PaymentError::BillingOverflow))?;
        let accumulated_units = sub.trial_data.post_conversion_usage_units;

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );
        (TrialConversionUsageReported {
            subscription_id,
            units,
            accumulated_units,
        })
        .publish(&env);
        Ok(())
    }

    /// Execute the next recurring payment for a subscription.
    /// Anyone (typically an off-chain keeper / cron) may call this once the
    /// payment is due. It handles retry logic internally.
    pub fn execute_recurring_payment(env: Env, subscription_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        let now = env.ledger().timestamp();

        // InDunning path: enforce on-chain backoff before retrying
        if sub.status == SubscriptionStatus::InDunning {
            let is_trial_conversion = Self::validate_trial_conversion(&sub)?;
            let mut dunning: DunningState = env
                .storage()
                .instance()
                .get(&DataKey::State(StateDataKey::DunningState(subscription_id)))
                .ok_or(Error::Subscription(SubscriptionError::DunningNotFound))?;

            if now < dunning.next_retry_at {
                return Err(Error::Subscription(SubscriptionError::RetryTooEarly));
            }

            // Check merchant account is not paused
            let merchant_paused: bool = env
                .storage()
                .instance()
                .get(&DataKey::Merchant(MerchantDataKey::MerchantPaused(
                    sub.merchant.clone(),
                )))
                .unwrap_or(false);
            if merchant_paused {
                return Err(Error::Subscription(SubscriptionError::MerchantPaused));
            }

            // Check customer spend limit (#282)
            let charge_amount = PaymentContract::get_discounted_subscription_amount(
                &env,
                subscription_id,
                sub.amount,
            );
            if let Err(_) =
                PaymentContract::check_and_update_spend_limit(&env, &sub.customer, charge_amount)
            {
                return Err(Error::Feature(FeatureError::SpendLimitExceeded));
            }

            let token_client = token::Client::new(&env, &sub.token);
            let contract_address = env.current_contract_address();
            let transfer_ok = token_client
                .try_transfer_from(
                    &contract_address,
                    &sub.customer,
                    &sub.merchant,
                    &charge_amount,
                )
                .is_ok();

            if transfer_ok {
                if is_trial_conversion {
                    sub.trial_data.converted = true;
                    sub.trial_data.conversion_charge_amount = Some(charge_amount);
                    sub.trial_data.conversion_charged_at = Some(now);
                    sub.trial_data.post_conversion_usage_units = 0;
                    sub.trial_data.conversion_charge_reversed = false;
                    (TrialConverted {
                        subscription_id,
                        converted_at: now,
                    })
                    .publish(&env);
                }
                sub.payment_count += 1;
                sub.retry_count = 0;
                sub.next_payment_at = sub.next_payment_at + sub.interval;
                sub.status = SubscriptionStatus::Active;

                if sub.ends_at > 0 && sub.next_payment_at >= sub.ends_at {
                    sub.status = SubscriptionStatus::Expired;
                }

                env.storage().instance().set(
                    &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                    &sub,
                );
                env.storage()
                    .instance()
                    .remove(&DataKey::State(StateDataKey::DunningState(subscription_id)));

                (DunningResolved {
                    subscription_id,
                    resolved_at: now,
                })
                .publish(&env);

                (RecurringPaymentExecuted {
                    subscription_id,
                    payment_count: sub.payment_count,
                    amount: charge_amount,
                    next_payment_at: sub.next_payment_at,
                })
                .publish(&env);
            } else {
                dunning.retry_count += 1;
                dunning.last_failed_at = now;

                if dunning.retry_count >= dunning.max_retries {
                    sub.status = SubscriptionStatus::Suspended;
                    env.storage().instance().set(
                        &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                        &sub,
                    );
                    env.storage().instance().set(
                        &DataKey::State(StateDataKey::DunningState(subscription_id)),
                        &dunning,
                    );

                    (SubscriptionSuspended {
                        subscription_id,
                        reason: String::from_str(&env, "Maximum retries exceeded"),
                    })
                    .publish(&env);

                    return Ok(());
                }

                // Exponential backoff: backoff_seconds * 2^retry_count
                dunning.next_retry_at = now + (dunning.backoff_seconds << dunning.retry_count);
                env.storage().instance().set(
                    &DataKey::State(StateDataKey::DunningState(subscription_id)),
                    &dunning,
                );

                (RecurringPaymentFailed {
                    subscription_id,
                    retry_count: dunning.retry_count as u64,
                })
                .publish(&env);

                return Ok(());
            }

            return Ok(());
        }

        // Must be Active for the normal payment path
        if sub.status != SubscriptionStatus::Active {
            return Err(Error::Subscription(SubscriptionError::NotActive));
        }

        // Check subscription has not ended
        if sub.ends_at > 0 && now >= sub.ends_at {
            sub.status = SubscriptionStatus::Expired;
            env.storage().instance().set(
                &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                &sub,
            );
            return Err(Error::Subscription(SubscriptionError::Ended));
        }

        // Check merchant account is not paused
        let merchant_paused: bool = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::MerchantPaused(
                sub.merchant.clone(),
            )))
            .unwrap_or(false);
        if merchant_paused {
            return Err(Error::Subscription(SubscriptionError::MerchantPaused));
        }

        // Check payment is due
        if now < sub.next_payment_at {
            return Err(Error::Subscription(SubscriptionError::PaymentNotDue));
        }

        // Skip charge if still within trial period
        if sub.trial_data.ends_at > 0 && now < sub.trial_data.ends_at {
            sub.next_payment_at = sub.next_payment_at + sub.interval;
            env.storage().instance().set(
                &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                &sub,
            );
            return Ok(());
        }

        let is_trial_conversion = Self::validate_trial_conversion(&sub)?;

        // Check customer spend limit (#282)
        let charge_amount =
            PaymentContract::get_discounted_subscription_amount(&env, subscription_id, sub.amount);
        if let Err(_) =
            PaymentContract::check_and_update_spend_limit(&env, &sub.customer, charge_amount)
        {
            return Err(Error::Feature(FeatureError::SpendLimitExceeded));
        }

        // Attempt token transfer
        let token_client = token::Client::new(&env, &sub.token);
        let contract_address = env.current_contract_address();

        let transfer_ok = token_client
            .try_transfer_from(
                &contract_address,
                &sub.customer,
                &sub.merchant,
                &charge_amount,
            )
            .is_ok();

        if transfer_ok {
            // Mark converted on first post-trial charge
            if is_trial_conversion {
                sub.trial_data.converted = true;
                sub.trial_data.conversion_charge_amount = Some(charge_amount);
                sub.trial_data.conversion_charged_at = Some(now);
                sub.trial_data.post_conversion_usage_units = 0;
                sub.trial_data.conversion_charge_reversed = false;
                (TrialConverted {
                    subscription_id,
                    converted_at: now,
                })
                .publish(&env);
            }

            sub.payment_count += 1;
            sub.retry_count = 0;
            sub.next_payment_at = sub.next_payment_at + sub.interval;

            // Auto-expire when duration is reached
            if sub.ends_at > 0 && sub.next_payment_at >= sub.ends_at {
                sub.status = SubscriptionStatus::Expired;
            }

            env.storage().instance().set(
                &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                &sub,
            );

            (RecurringPaymentExecuted {
                subscription_id,
                payment_count: sub.payment_count,
                amount: charge_amount,
                next_payment_at: sub.next_payment_at,
            })
            .publish(&env);
        } else {
            // Failed payment — enter dunning instead of immediate cancellation
            PaymentContract::enter_dunning(
                &env,
                subscription_id,
                String::from_str(&env, "Payment transfer failed"),
            );

            (RecurringPaymentFailed {
                subscription_id,
                retry_count: sub.retry_count + 1,
            })
            .publish(&env);

            return Ok(());
        }

        Ok(())
    }

    /// Creates a new metered (usage-based) subscription.
    ///
    /// The merchant authorises creation. Usage is reported separately via `report_usage`
    /// and billed via `execute_metered_billing`.
    ///
    /// # Arguments
    /// * `merchant` - The merchant creating the subscription.
    /// * `customer` - The customer being subscribed.
    /// * `price_per_unit` - The cost per usage unit in token base units.
    /// * `unit_name` - A human-readable name for the usage unit (e.g., "API calls").
    /// * `token` - The payment token address.
    /// * `billing_cap` - Optional maximum billable amount per billing cycle.
    /// * `max_units_per_period` - Optional maximum number of units that can be accumulated per period.
    ///
    /// # Returns
    /// The metered subscription ID on success.
    ///
    /// # Errors
    /// - `Unauthorized` if the caller is not the merchant.
    pub fn create_metered_subscription(
        env: Env,
        merchant: Address,
        customer: Address,
        price_per_unit: i128,
        unit_name: String,
        token: Address,
        billing_cap: Option<i128>,
        max_units_per_period: Option<u64>,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_metered_subscription")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        merchant.require_auth();

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::MeteredCounter))
            .unwrap_or(0);
        let sub_id = counter + 1;

        let now = env.ledger().timestamp();

        let sub = MeteredSubscription {
            subscription_id: sub_id,
            merchant,
            customer,
            token,
            price_per_unit,
            unit_name,
            accumulated_units: 0,
            billing_cap,
            last_reset_at: now,
            max_units_per_period,
            accumulated_cost: 0,
        };

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(sub_id)),
            &sub,
        );
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::MeteredCounter),
            &sub_id,
        );

        Ok(sub_id)
    }

    /// Reports usage units for a metered subscription.
    ///
    /// The reported units are accumulated until the next billing cycle.
    ///
    /// # Arguments
    /// * `merchant` - The merchant authorizing the usage report (must own the subscription).
    /// * `subscription_id` - The metered subscription to report usage for.
    /// * `units` - The number of usage units to add to the accumulator.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - `MeteredNotFound` if the subscription does not exist.
    /// - `Unauthorized` if the caller is not the subscription's merchant.
    /// - `UsageCapExceeded` if adding the units would exceed `max_units_per_period`.
    pub fn report_usage(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        units: u64,
    ) -> Result<(), Error> {
        merchant.require_auth();

        let mut sub: MeteredSubscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::MeteredNotFound))?;

        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if let Some(max_units) = sub.max_units_per_period {
            if sub.accumulated_units.saturating_add(units) > max_units {
                return Err(Error::Subscription(SubscriptionError::UsageCapExceeded));
            }
        }

        sub.accumulated_units = sub.accumulated_units.saturating_add(units);

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(subscription_id)),
            &sub,
        );

        (UsageReported {
            subscription_id,
            units,
            accumulated: sub.accumulated_units,
        })
        .publish(&env);

        Ok(())
    }

    /// Returns the current usage state of a metered subscription.
    ///
    /// # Arguments
    /// * `subscription_id` - The metered subscription to query.
    ///
    /// # Returns
    /// The `MeteredSubscription` containing accumulated units, billing cap, and other usage data.
    ///
    /// # Panics
    /// Panics if the metered subscription is not found.
    pub fn get_current_usage(env: Env, subscription_id: u64) -> MeteredSubscription {
        env.storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .expect("MeteredSubscription not found")
    }

    /// Sets or updates the billing cap for a metered subscription.
    ///
    /// The billing cap limits the maximum amount that can be charged per billing cycle.
    ///
    /// # Arguments
    /// * `merchant` - The merchant authorizing the update (must own the subscription).
    /// * `subscription_id` - The metered subscription to update.
    /// * `cap` - The new billing cap amount in token base units.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// - `MeteredNotFound` if the subscription does not exist.
    /// - `Unauthorized` if the caller is not the subscription's merchant.
    pub fn set_billing_cap(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        cap: i128,
    ) -> Result<(), Error> {
        merchant.require_auth();

        let mut sub: MeteredSubscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::MeteredNotFound))?;

        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        sub.billing_cap = Some(cap);

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(subscription_id)),
            &sub,
        );

        Ok(())
    }

    /// Executes a billing cycle for a metered subscription.
    ///
    /// Calculates the total charge from accumulated units × price per unit (capped by `billing_cap` if set),
    /// transfers the amount from the customer to the merchant, and resets the usage accumulator.
    ///
    /// # Arguments
    /// * `subscription_id` - The metered subscription to bill.
    ///
    /// # Returns
    /// The total amount charged on success, or `0` if no usage was accumulated.
    ///
    /// # Errors
    /// - `MeteredNotFound` if the subscription does not exist.
    /// - `BillingOverflow` if the multiplication of units × price overflows.
    pub fn execute_metered_billing(env: Env, subscription_id: u64) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        let mut sub: MeteredSubscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::MeteredNotFound))?;

        Self::require_merchant_not_paused(&env, &sub.merchant)?;

        let units_billed = sub.accumulated_units;
        if units_billed == 0 {
            return Ok(0);
        }

        // TOU subscriptions accrue cost per band at report time; flat-rate
        // subscriptions keep the previous units * price calculation.
        let has_tariff = env.storage().instance().has(&DataKey::Feature(
            FeatureKey::SubscriptionTariff(subscription_id),
        ));
        let mut amount = if has_tariff {
            sub.accumulated_cost
        } else {
            (units_billed as i128)
                .checked_mul(sub.price_per_unit)
                .ok_or(Error::Payment(PaymentError::BillingOverflow))?
        };

        let mut cap_hit = false;

        if let Some(cap) = sub.billing_cap {
            if amount > cap {
                amount = cap;
                cap_hit = true;
            }
        }

        let token_client = token::Client::new(&env, &sub.token);
        let contract_address = env.current_contract_address();
        token_client.transfer_from(&contract_address, &sub.customer, &sub.merchant, &amount);

        sub.accumulated_units = 0;
        sub.accumulated_cost = 0;
        sub.last_reset_at = env.ledger().timestamp();

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(subscription_id)),
            &sub,
        );

        if cap_hit {
            (BillingCapReached {
                subscription_id,
                cap: sub.billing_cap.unwrap_or(0),
            })
            .publish(&env);
        }

        (MeteredBillingExecuted {
            subscription_id,
            amount,
            units_billed,
        })
        .publish(&env);

        Ok(amount)
    }

    /// Cancel a subscription. Only the customer, merchant, or admin may call this.
    pub fn cancel_subscription(
        env: Env,
        caller: Address,
        subscription_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        let config: Option<MultiSigConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig));

        let is_authorized = sub.customer == caller
            || sub.merchant == caller
            || config.map_or(false, |c| c.admins.contains(&caller));

        if !is_authorized {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if sub.status == SubscriptionStatus::Cancelled || sub.status == SubscriptionStatus::Expired
        {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let now = env.ledger().timestamp();
        if caller == sub.customer
            && sub.trial_data.converted
            && sub.payment_count == 1
            && !sub.trial_data.conversion_charge_reversed
            && sub.trial_data.post_conversion_usage_units == 0
            && sub
                .trial_data
                .conversion_charged_at
                .map_or(false, |charged_at| {
                    now <= charged_at.saturating_add(sub.trial_data.post_trial_cancel_grace_secs)
                })
        {
            let amount = sub
                .trial_data
                .conversion_charge_amount
                .ok_or(Error::Payment(PaymentError::TransferFailed))?;
            let token_client = token::Client::new(&env, &sub.token);
            let contract_address = env.current_contract_address();
            if token_client
                .try_transfer_from(&contract_address, &sub.merchant, &sub.customer, &amount)
                .is_err()
            {
                return Err(Error::Payment(PaymentError::TransferFailed));
            }
            sub.trial_data.conversion_charge_reversed = true;
            (TrialConversionChargeReversed {
                subscription_id,
                amount,
                reversed_at: now,
            })
            .publish(&env);
        }

        sub.status = SubscriptionStatus::Cancelled;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        Self::remove_from_merchant_active_subscriptions(&env, &sub.merchant, subscription_id);

        // Emit TrialCancelled if cancelled during trial
        if sub.trial_data.ends_at > 0 && now < sub.trial_data.ends_at {
            (TrialCancelled {
                subscription_id,
                cancelled_at: now,
            })
            .publish(&env);
        }

        (SubscriptionCancelled {
            subscription_id,
            cancelled_by: caller,
        })
        .publish(&env);

        Ok(())
    }

    /// Pause an active subscription. Only the customer may pause.
    pub fn pause_subscription(
        env: Env,
        customer: Address,
        subscription_id: u64,
    ) -> Result<(), Error> {
        customer.require_auth();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        if sub.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if sub.status != SubscriptionStatus::Active {
            return Err(Error::Subscription(SubscriptionError::NotActive));
        }

        sub.status = SubscriptionStatus::Paused;
        sub.pause_data.last_paused_at = env.ledger().timestamp();
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        (SubscriptionPaused { subscription_id }).publish(&env);

        Ok(())
    }

    /// Resume a paused subscription. Resets `next_payment_at` from now.
    pub fn resume_subscription(
        env: Env,
        customer: Address,
        subscription_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        if sub.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if sub.status != SubscriptionStatus::Paused {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let now = env.ledger().timestamp();
        let pause_duration = now - sub.pause_data.last_paused_at;
        sub.pause_data.total_pause_duration += pause_duration;

        // Shift next billing date by pause duration
        sub.next_payment_at += pause_duration;

        // Shift ends_at if it's a fixed-duration subscription
        if sub.ends_at > 0 {
            sub.ends_at += pause_duration;
        }

        if sub.pause_data.proration_enabled {
            // Proration formula: (Full Amount * Remaining Time in Cycle) / Cycle Duration
            let remaining_time = sub.next_payment_at - now;
            let prorated_amount = (sub.amount * remaining_time as i128) / sub.interval as i128;

            if prorated_amount > 0 {
                let merchant_paused: bool = env
                    .storage()
                    .instance()
                    .get(&DataKey::Merchant(MerchantDataKey::MerchantPaused(
                        sub.merchant.clone(),
                    )))
                    .unwrap_or(false);
                if merchant_paused {
                    return Err(Error::Subscription(SubscriptionError::MerchantPaused));
                }

                if let Err(_) = PaymentContract::check_and_update_spend_limit(
                    &env,
                    &sub.customer,
                    prorated_amount,
                ) {
                    return Err(Error::Feature(FeatureError::SpendLimitExceeded));
                }

                let token_client = token::Client::new(&env, &sub.token);
                let contract_address = env.current_contract_address();
                let transfer_ok = token_client
                    .try_transfer_from(
                        &contract_address,
                        &sub.customer,
                        &sub.merchant,
                        &prorated_amount,
                    )
                    .is_ok();
                if !transfer_ok {
                    return Err(Error::Payment(PaymentError::TransferFailed));
                }

                sub.payment_count += 1;
            }

            (SubscriptionResumedProrated {
                subscription_id,
                pause_duration,
                new_next_billing_date: sub.next_payment_at,
                prorated_amount,
            })
            .publish(&env);
        } else {
            (SubscriptionResumed {
                subscription_id,
                next_payment_at: sub.next_payment_at,
            })
            .publish(&env);
        }

        sub.status = SubscriptionStatus::Active;

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        Ok(())
    }

    /// Read a single subscription.
    pub fn get_subscription(env: Env, subscription_id: u64) -> Subscription {
        env.storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .expect("Subscription not found")
    }

    /// Paginated list of subscriptions for a customer.
    pub fn get_subscriptions_by_customer(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Subscription> {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::SubscriptionCount(
                customer.clone(),
            )))
            .unwrap_or(0);

        let mut result = Vec::new(&env);
        let end = (offset + limit).min(total);

        for i in offset..end {
            if let Some(sub_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Customer(CustomerDataKey::Subscriptions(
                    customer.clone(),
                    i,
                )))
            {
                if let Some(sub) =
                    env.storage()
                        .instance()
                        .get::<DataKey, Subscription>(&DataKey::Subscription(
                            SubscriptionKey::Data(sub_id),
                        ))
                {
                    result.push_back(sub);
                }
            }
        }

        result
    }

    /// Paginated list of subscriptions for a merchant.
    pub fn get_subscriptions_by_merchant(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Subscription> {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::SubscriptionCount(
                merchant.clone(),
            )))
            .unwrap_or(0);

        let mut result = Vec::new(&env);
        let end = (offset + limit).min(total);

        for i in offset..end {
            if let Some(sub_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Merchant(MerchantDataKey::Subscriptions(
                    merchant.clone(),
                    i,
                )))
            {
                if let Some(sub) =
                    env.storage()
                        .instance()
                        .get::<DataKey, Subscription>(&DataKey::Subscription(
                            SubscriptionKey::Data(sub_id),
                        ))
                {
                    result.push_back(sub);
                }
            }
        }

        result
    }

    // ── DUNNING MANAGEMENT METHODS ─────────────────────────────────────

    /// Admin sets the dunning configuration for the contract.
    pub fn set_dunning_config(
        env: Env,
        admin: Address,
        config: DunningConfig,
    ) -> Result<(), Error> {
        admin.require_auth();

        let ms_config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !ms_config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::DunningConfig), &config);

        Ok(())
    }

    /// Returns the current dunning configuration.
    /// Returns default config if not yet set.
    pub fn get_dunning_config(env: Env) -> DunningConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DunningConfig))
            .unwrap_or(DunningConfig {
                initial_backoff_seconds: 3600, // 1 hour
                max_retries: 5,
            })
    }

    /// Returns the dunning state for a subscription, if any.
    pub fn get_dunning_state(env: Env, subscription_id: u64) -> Option<DunningState> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::DunningState(subscription_id)))
    }

    /// Retry a failed payment for a subscription in dunning.
    /// Validates that the retry is due before attempting.
    pub fn retry_failed_payment(env: Env, subscription_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        if sub.status != SubscriptionStatus::InDunning {
            return Err(Error::Subscription(SubscriptionError::NotInDunning));
        }

        let mut dunning: DunningState = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::DunningState(subscription_id)))
            .ok_or(Error::Subscription(SubscriptionError::DunningNotFound))?;

        let now = env.ledger().timestamp();
        let is_trial_conversion = Self::validate_trial_conversion(&sub)?;

        // Enforce backoff window
        if now < dunning.next_retry_at {
            return Err(Error::Subscription(SubscriptionError::RetryTooEarly));
        }

        // Attempt the payment
        let charge_amount =
            PaymentContract::get_discounted_subscription_amount(&env, subscription_id, sub.amount);
        let token_client = token::Client::new(&env, &sub.token);
        let contract_address = env.current_contract_address();

        let transfer_ok = token_client
            .try_transfer_from(
                &contract_address,
                &sub.customer,
                &sub.merchant,
                &charge_amount,
            )
            .is_ok();

        if transfer_ok {
            if is_trial_conversion {
                sub.trial_data.converted = true;
                sub.trial_data.conversion_charge_amount = Some(charge_amount);
                sub.trial_data.conversion_charged_at = Some(now);
                sub.trial_data.post_conversion_usage_units = 0;
                sub.trial_data.conversion_charge_reversed = false;
                (TrialConverted {
                    subscription_id,
                    converted_at: now,
                })
                .publish(&env);
            }
            sub.payment_count += 1;
            sub.retry_count = 0;
            sub.next_payment_at = now + sub.interval;
            sub.status = SubscriptionStatus::Active;

            if sub.ends_at > 0 && sub.next_payment_at >= sub.ends_at {
                sub.status = SubscriptionStatus::Expired;
            }

            env.storage().instance().set(
                &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                &sub,
            );
            env.storage()
                .instance()
                .remove(&DataKey::State(StateDataKey::DunningState(subscription_id)));

            (DunningResolved {
                subscription_id,
                resolved_at: now,
            })
            .publish(&env);

            (RecurringPaymentExecuted {
                subscription_id,
                payment_count: sub.payment_count,
                amount: charge_amount,
                next_payment_at: sub.next_payment_at,
            })
            .publish(&env);

            Ok(())
        } else {
            dunning.retry_count += 1;
            dunning.last_failed_at = now;

            if dunning.retry_count >= dunning.max_retries {
                sub.status = SubscriptionStatus::Suspended;
                env.storage().instance().set(
                    &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                    &sub,
                );
                env.storage().instance().set(
                    &DataKey::State(StateDataKey::DunningState(subscription_id)),
                    &dunning,
                );

                (SubscriptionSuspended {
                    subscription_id,
                    reason: String::from_str(&env, "Maximum retries exceeded"),
                })
                .publish(&env);

                return Ok(());
            }

            // Exponential backoff: backoff_seconds * 2^retry_count
            dunning.next_retry_at = now + (dunning.backoff_seconds << dunning.retry_count);
            env.storage().instance().set(
                &DataKey::State(StateDataKey::DunningState(subscription_id)),
                &dunning,
            );

            (DunningRetryScheduled {
                subscription_id,
                retry_at: dunning.next_retry_at,
            })
            .publish(&env);

            (RecurringPaymentFailed {
                subscription_id,
                retry_count: dunning.retry_count as u64,
            })
            .publish(&env);

            Ok(())
        }
    }

    /// Admin resolves dunning for a subscription, returning it to active state.
    pub fn resolve_dunning(env: Env, admin: Address, subscription_id: u64) -> Result<(), Error> {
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

        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        if sub.status != SubscriptionStatus::InDunning
            && sub.status != SubscriptionStatus::Suspended
        {
            return Err(Error::Subscription(SubscriptionError::NotInDunning));
        }

        // Reset to active state
        sub.status = SubscriptionStatus::Active;
        sub.retry_count = 0;
        sub.next_payment_at = env.ledger().timestamp() + sub.interval;

        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        // Remove dunning state
        env.storage()
            .instance()
            .remove(&DataKey::State(StateDataKey::DunningState(subscription_id)));

        (DunningResolved {
            subscription_id,
            resolved_at: env.ledger().timestamp(),
        })
        .publish(&env);

        Ok(())
    }

    /// Toggle proration for a subscription. Only the customer can change this.
    pub fn set_subscription_proration(
        env: Env,
        customer: Address,
        subscription_id: u64,
        enabled: bool,
    ) -> Result<(), Error> {
        customer.require_auth();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
        {
            return Err(Error::Subscription(SubscriptionError::NotFound));
        }

        let mut sub: Subscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Data(
                subscription_id,
            )))
            .unwrap();

        if sub.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        sub.pause_data.proration_enabled = enabled;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
            &sub,
        );

        Ok(())
    }

    // ── PAYMENT CHANNEL METHODS (#125) ──────────────────────────────────────

    /// Creates a new subscription group with a discount.
    ///
    /// # Arguments
    /// * `owner` - The owner of the group (must authorize).
    /// * `discount_bps` - Discount applied to group subscriptions, in basis points.
    ///
    /// # Returns
    /// The group ID on success.
    pub fn create_subscription_group(
        env: Env,
        owner: Address,
        discount_bps: u32,
    ) -> Result<u64, Error> {
        owner.require_auth();
        let group_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::GroupCounter))
            .unwrap_or(0)
            + 1;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::GroupCounter),
            &group_id,
        );
        let group = SubscriptionGroup {
            group_id,
            owner,
            subscription_ids: Vec::new(&env),
            discount_bps,
            active: true,
        };
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Group(group_id)),
            &group,
        );
        Ok(group_id)
    }

    /// Adds a subscription to a group.
    ///
    /// Maximum 20 subscriptions per group. A subscription cannot belong
    /// to multiple groups simultaneously.
    ///
    /// # Arguments
    /// * `owner` - The group owner (must authorize).
    /// * `group_id` - The group to add the subscription to.
    /// * `subscription_id` - The subscription to add.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the group is not found, caller is not the owner,
    /// the group is full, or the subscription is already in a group.
    pub fn add_to_group(
        env: Env,
        owner: Address,
        group_id: u64,
        subscription_id: u64,
    ) -> Result<(), Error> {
        owner.require_auth();
        let mut group: SubscriptionGroup = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Group(group_id)))
            .ok_or(Error::Subscription(SubscriptionError::GroupNotFound))?;
        if group.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if group.subscription_ids.len() >= 20 {
            return Err(Error::Subscription(
                SubscriptionError::GroupSizeLimitExceeded,
            ));
        }
        if env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Subscription(SubscriptionKey::GroupMembership(
                subscription_id,
            )))
            .is_some()
        {
            return Err(Error::Subscription(SubscriptionError::AlreadyInGroup));
        }
        group.subscription_ids.push_back(subscription_id);
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Group(group_id)),
            &group,
        );
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::GroupMembership(subscription_id)),
            &group_id,
        );
        Ok(())
    }

    /// Removes a subscription from a group.
    ///
    /// # Arguments
    /// * `owner` - The group owner (must authorize).
    /// * `group_id` - The group to remove the subscription from.
    /// * `subscription_id` - The subscription to remove.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the group is not found or the caller is not the owner.
    pub fn remove_from_group(
        env: Env,
        owner: Address,
        group_id: u64,
        subscription_id: u64,
    ) -> Result<(), Error> {
        owner.require_auth();
        let mut group: SubscriptionGroup = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Group(group_id)))
            .ok_or(Error::Subscription(SubscriptionError::GroupNotFound))?;
        if group.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let mut new_ids = Vec::new(&env);
        for id in group.subscription_ids.iter() {
            if id != subscription_id {
                new_ids.push_back(id);
            }
        }
        group.subscription_ids = new_ids;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Group(group_id)),
            &group,
        );
        env.storage()
            .instance()
            .remove(&DataKey::Subscription(SubscriptionKey::GroupMembership(
                subscription_id,
            )));
        Ok(())
    }

    /// Returns the subscription group record for a given group ID.
    ///
    /// # Arguments
    /// * `group_id` - The group ID.
    ///
    /// # Returns
    /// `Some(SubscriptionGroup)` if the group exists, `None` otherwise.
    pub fn get_subscription_group(env: Env, group_id: u64) -> Option<SubscriptionGroup> {
        env.storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Group(group_id)))
    }

    /// Returns the earliest next billing timestamp across all subscriptions in a group.
    ///
    /// # Arguments
    /// * `group_id` - The group ID.
    ///
    /// # Returns
    /// The earliest `next_payment_at` timestamp, or 0 if the group has no subscriptions.
    pub fn get_group_next_billing(env: Env, group_id: u64) -> u64 {
        let group: Option<SubscriptionGroup> = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Group(group_id)));
        let group = match group {
            None => return 0,
            Some(g) => g,
        };
        let mut earliest: u64 = u64::MAX;
        for sub_id in group.subscription_ids.iter() {
            if let Some(sub) = env
                .storage()
                .instance()
                .get::<DataKey, Subscription>(&DataKey::Subscription(SubscriptionKey::Data(sub_id)))
            {
                if sub.next_payment_at < earliest {
                    earliest = sub.next_payment_at;
                }
            }
        }
        if earliest == u64::MAX {
            0
        } else {
            earliest
        }
    }

    // ── FINALITY DELAY (#219) ─────────────────────────────────────────────────

    /// Alias for resolve_dunning — resets retry count and transitions back to Active.
    pub fn manually_resolve_dunning(
        env: Env,
        admin: Address,
        subscription_id: u64,
    ) -> Result<(), Error> {
        PaymentContract::resolve_dunning(env, admin, subscription_id)
    }

    /// Alias for set_dunning_config — updates the global DunningConfig.
    pub fn update_dunning_config(
        env: Env,
        admin: Address,
        config: DunningConfig,
    ) -> Result<(), Error> {
        PaymentContract::set_dunning_config(env, admin, config)
    }

    // ── Issue #118: Payment routing optimization ──────────────────────────

    /// Creates an immutable tariff schedule. Updates are represented by new
    /// schedule IDs, never by editing a schedule with reported usage.
    pub fn create_tariff_schedule(
        env: Env,
        merchant: Address,
        bands: Vec<TariffBand>,
        effective_from: u64,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_tariff_schedule")?;
        merchant.require_auth();
        Self::validate_tariff_bands(&bands)?;

        let counter_key = DataKey::Feature(FeatureKey::TariffScheduleCounter);
        let schedule_id: u64 = env.storage().instance().get(&counter_key).unwrap_or(0) + 1;
        let schedule = TariffSchedule {
            schedule_id,
            bands,
            effective_from,
            active: true,
        };
        storage::set_tariff_schedule(
            &env,
            &DataKey::Feature(FeatureKey::TariffSchedule(schedule_id)),
            &schedule,
        );
        env.storage().instance().set(&counter_key, &schedule_id);
        (TariffScheduleCreated {
            schedule_id,
            merchant,
        })
        .publish(&env);
        Ok(schedule_id)
    }

    pub fn get_tariff_schedule(env: Env, schedule_id: u64) -> Option<TariffSchedule> {
        storage::get_tariff_schedule(
            &env,
            &DataKey::Feature(FeatureKey::TariffSchedule(schedule_id)),
        )
    }

    pub fn get_subscription_tariff(env: Env, subscription_id: u64) -> Option<u64> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::SubscriptionTariff(
                subscription_id,
            )))
    }

    /// Attaches a schedule to a metered subscription. Only allowed before any
    /// usage is reported in the current cycle, so tariffs never reprice the past.
    pub fn attach_tariff_to_subscription(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        schedule_id: u64,
    ) -> Result<(), Error> {
        merchant.require_auth();
        let mut sub: MeteredSubscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::MeteredNotFound))?;
        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let schedule = storage::get_tariff_schedule(
            &env,
            &DataKey::Feature(FeatureKey::TariffSchedule(schedule_id)),
        )
        .ok_or(Error::Tariff(TariffError::ScheduleNotFound))?;
        if !schedule.active || sub.accumulated_units > 0 {
            return Err(Error::Tariff(TariffError::NotAttachable));
        }
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::SubscriptionTariff(subscription_id)),
            &schedule_id,
        );
        sub.accumulated_cost = 0;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(subscription_id)),
            &sub,
        );
        (TariffAttached {
            subscription_id,
            schedule_id,
        })
        .publish(&env);
        Ok(())
    }

    /// Reports kWh deltas with the meter timestamp window used for band lookup.
    /// Hard billing caps are enforced at report time and again at billing time.
    pub fn report_tou_usage(
        env: Env,
        merchant: Address,
        subscription_id: u64,
        units: u64,
        consumed_at: u64,
    ) -> Result<i128, Error> {
        merchant.require_auth();
        if units == 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut sub: MeteredSubscription = env
            .storage()
            .instance()
            .get(&DataKey::Subscription(SubscriptionKey::Metered(
                subscription_id,
            )))
            .ok_or(Error::Subscription(SubscriptionError::MeteredNotFound))?;
        if sub.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let schedule_id = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Feature(FeatureKey::SubscriptionTariff(
                subscription_id,
            )))
            .ok_or(Error::Tariff(TariffError::ScheduleNotFound))?;
        let schedule = storage::get_tariff_schedule(
            &env,
            &DataKey::Feature(FeatureKey::TariffSchedule(schedule_id)),
        )
        .ok_or(Error::Tariff(TariffError::ScheduleNotFound))?;
        if !schedule.active || schedule.effective_from > env.ledger().timestamp() {
            return Err(Error::Payment(PaymentError::NotYetDue));
        }

        if let Some(max_units) = sub.max_units_per_period {
            if sub.accumulated_units.saturating_add(units) > max_units {
                return Err(Error::Subscription(SubscriptionError::UsageCapExceeded));
            }
        }

        // Validation guarantees exactly one band covers every minute of the day.
        let minute = ((consumed_at % SECONDS_PER_DAY) / 60) as u32;
        let mut band: Option<TariffBand> = None;
        for i in 0..schedule.bands.len() {
            let candidate = schedule.bands.get_unchecked(i);
            if minute >= candidate.start_minute_utc && minute < candidate.end_minute_utc {
                band = Some(candidate);
                break;
            }
        }
        let band = band.ok_or(Error::Tariff(TariffError::InvalidSchedule))?;
        let cost = Self::tou_cost(&env, &band, units, consumed_at)?;
        let new_cost = sub
            .accumulated_cost
            .checked_add(cost)
            .ok_or(Error::Payment(PaymentError::BillingOverflow))?;
        if let Some(cap) = sub.billing_cap {
            if new_cost > cap {
                return Err(Error::Subscription(SubscriptionError::BillingCapExceeded));
            }
        }

        sub.accumulated_units = sub.accumulated_units.saturating_add(units);
        sub.accumulated_cost = new_cost;
        env.storage().instance().set(
            &DataKey::Subscription(SubscriptionKey::Metered(subscription_id)),
            &sub,
        );
        (UsageReported {
            subscription_id,
            units,
            accumulated: sub.accumulated_units,
        })
        .publish(&env);
        (TouUsageReported {
            subscription_id,
            units,
            cost,
            band_start_minute_utc: band.start_minute_utc,
        })
        .publish(&env);
        Ok(cost)
    }

    pub(crate) fn validate_trial_conversion(sub: &Subscription) -> Result<bool, Error> {
        let is_trial_conversion = sub.trial_data.ends_at > 0 && !sub.trial_data.converted;
        if is_trial_conversion {
            if sub.trial_data.notice_emitted_at.is_none() {
                return Err(Error::Subscription(SubscriptionError::TrialNoticeMissing));
            }
            if sub.amount > sub.trial_data.locked_conversion_amount {
                return Err(Error::Subscription(
                    SubscriptionError::TrialPriceConsentRequired,
                ));
            }
        }
        Ok(is_trial_conversion)
    }

    /// A schedule is valid iff its bands are non-empty, bounded, disjoint, and
    /// collectively cover exactly [0, 1440) minutes of UTC time.
    pub(crate) fn validate_tariff_bands(bands: &Vec<TariffBand>) -> Result<(), Error> {
        let len = bands.len();
        if len == 0 || len > MAX_TARIFF_BANDS {
            return Err(Error::Tariff(TariffError::InvalidSchedule));
        }
        let mut covered: u32 = 0;
        for i in 0..len {
            let band = bands.get_unchecked(i);
            if band.start_minute_utc >= band.end_minute_utc
                || band.end_minute_utc > MINUTES_PER_DAY
                || band.rate_per_unit < 0
                || band.weekend_discount_bps > 10_000
            {
                return Err(Error::Tariff(TariffError::InvalidSchedule));
            }
            covered += (band.end_minute_utc - band.start_minute_utc) as u32;
            for j in (i + 1)..len {
                let other = bands.get_unchecked(j);
                if band.start_minute_utc < other.end_minute_utc
                    && other.start_minute_utc < band.end_minute_utc
                {
                    return Err(Error::Tariff(TariffError::InvalidSchedule));
                }
            }
        }
        if covered != MINUTES_PER_DAY as u32 {
            return Err(Error::Tariff(TariffError::InvalidSchedule));
        }
        Ok(())
    }

    /// Prices `units` consumed at `consumed_at` (UTC unix seconds) against the
    /// matching ToU band, using U256 intermediates for the discount math.
    pub(crate) fn tou_cost(
        env: &Env,
        band: &TariffBand,
        units: u64,
        consumed_at: u64,
    ) -> Result<i128, Error> {
        let day_of_week = (consumed_at / SECONDS_PER_DAY + 4) % 7; // 0 = Sunday
        let is_weekend = day_of_week == 0 || day_of_week == 6;
        let bps = if is_weekend {
            10_000u32 - band.weekend_discount_bps
        } else {
            10_000u32
        };
        let product = U256::from_u128(env, units as u128)
            .mul(&U256::from_u128(env, band.rate_per_unit as u128))
            .mul(&U256::from_u32(env, bps));
        let scaled = product
            .div(&U256::from_u32(env, 10_000))
            .to_u128()
            .ok_or(Error::Payment(PaymentError::BillingOverflow))?;
        i128::try_from(scaled).map_err(|_| Error::Payment(PaymentError::BillingOverflow))
    }
}
