//! PaymentContract entry points and helpers, part 3 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    pub(crate) fn do_refund_payment(env: &Env, payment_id: u64) -> Result<(), Error> {
        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let mut payment = PaymentContract::get_payment(env, payment_id);

        // Before updating status, check if payment is expired
        if PaymentContract::is_payment_expired(env, payment_id) {
            return Err(Error::Payment(PaymentError::Expired));
        }

        match payment.status {
            PaymentStatus::Pending => {
                payment.status = PaymentStatus::Refunded;
            }
            PaymentStatus::Completed | PaymentStatus::PartialRefunded => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
            PaymentStatus::Refunded => {
                return Err(Error::Payment(PaymentError::AlreadyProcessed));
            }
            PaymentStatus::Cancelled => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }

        // Issue #109: Checks-Effects-Interactions (CEI) pattern
        // Effect: Mark status as Refunded and update storage before any outgoing installment transfers
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
        Self::decrease_token_liability(env, &payment.token, payment.amount);

        // #557: return any installments the customer already paid toward this
        // still-Pending payment before it becomes Refunded. A payment with no
        // installment history transfers nothing.
        PaymentContract::return_collected_installments(env, &payment, payment_id);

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
        analytics.total_payments_refunded += 1;
        analytics.total_refunded_volume += payment.amount;
        env.storage()
            .instance()
            .set(&DataKey::Feature(FeatureKey::PaymentAnalytics), &analytics);
        let mut m_analytics: MerchantAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::Analytics(
                payment.merchant.clone(),
            )))
            .unwrap_or(MerchantAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_completed: 0,
                total_cancelled: 0,
                total_refunded: 0,
                total_refunded_volume: 0,
            });
        m_analytics.total_refunded += 1;
        m_analytics.total_refunded_volume += payment.amount;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Analytics(payment.merchant.clone())),
            &m_analytics,
        );
        let mut c_analytics: CustomerAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::Analytics(
                payment.customer.clone(),
            )))
            .unwrap_or(PaymentContract::default_customer_analytics());
        c_analytics.total_refunds += payment.amount;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::Analytics(payment.customer.clone())),
            &c_analytics,
        );

        (PaymentRefunded {
            payment_id,
            customer: payment.customer,
            amount: payment.amount,
        })
        .publish(env);

        let now = env.ledger().timestamp();
        PaymentContract::update_merchant_bucket(
            env,
            payment.merchant.clone(),
            now,
            0,
            0,
            payment.amount,
            0,
        );
        PaymentContract::update_platform_daily_bucket(env, now, 0, payment.amount, 0);

        Ok(())
    }

    /// Refunds a partial amount of a pending or partially-refunded payment.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the refund (must be in the multisig admin list)
    /// * `payment_id` - The ID of the payment to partially refund
    /// * `refund_amount` - The amount to refund in base token units
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the payment is not
    /// found, is expired, is not in a refundable status, or the refund exceeds the payment amount.
    pub fn partial_refund(
        env: Env,
        admin: Address,
        payment_id: u64,
        refund_amount: i128,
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

        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let mut payment = PaymentContract::get_payment(&env, payment_id);

        if PaymentContract::is_payment_expired(&env, payment_id) {
            return Err(Error::Payment(PaymentError::Expired));
        }

        match payment.status {
            PaymentStatus::Pending | PaymentStatus::PartialRefunded => {
                let new_refunded = payment.refunded_amount + refund_amount;
                if new_refunded > payment.amount {
                    return Err(Error::Payment(PaymentError::RefundExceedsPayment));
                }
                payment.refunded_amount = new_refunded;
                payment.status = if new_refunded == payment.amount {
                    PaymentStatus::Refunded
                } else {
                    PaymentStatus::PartialRefunded
                };
            }
            _ => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }

        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        (PaymentRefunded {
            payment_id,
            customer: payment.customer,
            amount: refund_amount,
        })
        .publish(&env);

        Ok(())
    }

    /// Cancels a pending payment.
    ///
    /// # Arguments
    /// * `caller` - The customer or merchant who authorized the payment (must authorize)
    /// * `payment_id` - The ID of the payment to cancel
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, is not in Pending
    /// status, or the caller is not the customer or merchant.
    pub fn cancel_payment(env: Env, caller: Address, payment_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "cancel_payment")?;
        caller.require_auth();
        PaymentContract::do_cancel_payment(&env, caller, payment_id)
    }

    pub(crate) fn do_cancel_payment(env: &Env, caller: Address, payment_id: u64) -> Result<(), Error> {
        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let mut payment = PaymentContract::get_payment(env, payment_id);

        // Check authorization: caller must be customer, merchant, or admin
        let is_authorized = payment.customer == caller || payment.merchant == caller;
        if !is_authorized {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check payment status is Pending
        match payment.status {
            PaymentStatus::Pending => {
                payment.status = PaymentStatus::Cancelled;
            }
            PaymentStatus::Completed
            | PaymentStatus::Refunded
            | PaymentStatus::PartialRefunded
            | PaymentStatus::Cancelled => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }

        // #557: return any installments the customer already paid toward this
        // still-Pending payment before it becomes Cancelled. A payment with no
        // installment history transfers nothing.
        PaymentContract::return_collected_installments(env, &payment, payment_id);

        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
        Self::decrease_token_liability(env, &payment.token, payment.amount);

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
        analytics.total_payments_cancelled += 1;
        env.storage()
            .instance()
            .set(&DataKey::Feature(FeatureKey::PaymentAnalytics), &analytics);
        let mut m_analytics: MerchantAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::Analytics(
                payment.merchant.clone(),
            )))
            .unwrap_or(MerchantAnalytics {
                total_payments: 0,
                total_volume: 0,
                total_completed: 0,
                total_cancelled: 0,
                total_refunded: 0,
                total_refunded_volume: 0,
            });
        m_analytics.total_cancelled += 1;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Analytics(payment.merchant.clone())),
            &m_analytics,
        );
        let timestamp = env.ledger().timestamp();
        (PaymentCancelled {
            payment_id,
            cancelled_by: caller,
            timestamp,
        })
        .publish(env);

        PaymentContract::update_merchant_bucket(
            env,
            payment.merchant.clone(),
            timestamp,
            0,
            0,
            0,
            1,
        );
        PaymentContract::update_platform_daily_bucket(env, timestamp, 0, 0, 1);

        Ok(())
    }

    /// Returns a paginated list of payments made by a customer.
    ///
    /// Payment ids are stored individually under
    /// `Customer(Payments(customer, index))`, and the page size is capped at
    /// `MAX_QUERY_PAGE_SIZE` (Issue #87) so a customer with a long payment
    /// history can never produce a result set larger than a single ledger entry.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query
    /// * `limit` - Maximum number of payments to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`)
    /// * `offset` - The number of payments to skip (for pagination)
    ///
    /// # Returns
    /// A `Vec<Payment>` containing the requested page of payments.
    pub fn get_payments_by_customer(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Payment> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(
                customer.clone(),
            )))
            .unwrap_or(0);

        let mut payments = Vec::new(&env);
        // Issue #87: never build a result set larger than a single page.
        let start = offset;
        let end = offset
            .saturating_add(PaymentContract::clamp_page_size(limit))
            .min(total_count);

        for i in start..end {
            if let Some(payment_id) =
                env.storage()
                    .instance()
                    .get::<DataKey, u64>(&DataKey::Customer(CustomerDataKey::Payments(
                        customer.clone(),
                        i,
                    )))
            {
                if let Some(payment) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Payment>(&DataKey::Payment(PaymentKey::Data(payment_id)))
                {
                    payments.push_back(payment);
                }
            }
        }

        payments
    }

    /// Returns the total number of payments made by a customer.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query
    ///
    /// # Returns
    /// The total payment count for the customer, or 0 if none.
    pub fn get_payment_count_by_customer(env: Env, customer: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::PaymentCount(customer)))
            .unwrap_or(0)
    }

    /// Returns a paginated list of payments received by a merchant.
    ///
    /// Payment ids are stored individually under
    /// `Merchant(Payments(merchant, index))`, and the page size is capped at
    /// `MAX_QUERY_PAGE_SIZE` (Issue #87) so a merchant with a long payment
    /// history can never produce a result set larger than a single ledger entry.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    /// * `limit` - Maximum number of payments to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`)
    /// * `offset` - The number of payments to skip (for pagination)
    ///
    /// # Returns
    /// A `Vec<Payment>` containing the requested page of payments.
    pub fn get_payments_by_merchant(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Payment> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(
                merchant.clone(),
            )))
            .unwrap_or(0);

        let mut payments = Vec::new(&env);
        // Issue #87: never build a result set larger than a single page.
        let start = offset;
        let end = offset
            .saturating_add(PaymentContract::clamp_page_size(limit))
            .min(total_count);

        for i in start..end {
            if let Some(payment_id) =
                env.storage()
                    .instance()
                    .get::<DataKey, u64>(&DataKey::Merchant(MerchantDataKey::Payments(
                        merchant.clone(),
                        i,
                    )))
            {
                if let Some(payment) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Payment>(&DataKey::Payment(PaymentKey::Data(payment_id)))
                {
                    payments.push_back(payment);
                }
            }
        }

        payments
    }

    /// Returns the total number of payments received by a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address to query
    ///
    /// # Returns
    /// The total payment count for the merchant, or 0 if none.
    pub fn get_payment_count_by_merchant(env: Env, merchant: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PaymentCount(merchant)))
            .unwrap_or(0)
    }

    /// Returns the payment IDs for the given merchant on the requested page (100 per page).
    pub fn get_merchant_payments(env: Env, merchant: Address, page: u64) -> Vec<u64> {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::MerchantPaymentsPage(
                merchant, page,
            )))
            .unwrap_or_else(|| Vec::new(&env))
    }

    pub fn add_allowed_token(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_token_admin(&env, &admin)?;

        if Self::token_status(&env, &token) == TokenLifecycleStatus::Removed {
            return Err(Error::Feature(FeatureError::InvalidTokenLifecycleTransition));
        }

        let mut tokens = Self::load_allowed_tokens(&env);
        if !tokens.contains(&token) {
            tokens.push_back(token);
            Self::store_allowed_tokens(&env, &tokens);
        }
        Ok(())
    }

    pub fn deprecate_allowed_token(
        env: Env,
        admin: Address,
        token: Address,
        reason: String,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_token_admin(&env, &admin)?;

        if Self::token_status(&env, &token) != TokenLifecycleStatus::Active {
            return Err(Error::Feature(
                FeatureError::InvalidTokenLifecycleTransition,
            ));
        }

        Self::set_token_status(&env, &token, TokenLifecycleStatus::DrainOnly);
        TokenDeprecated { token, reason }.publish(&env);
        Ok(())
    }

    pub fn remove_allowed_token(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_token_admin(&env, &admin)?;

        let status = Self::token_status(&env, &token);
        if status == TokenLifecycleStatus::Removed {
            return Err(Error::Feature(
                FeatureError::InvalidTokenLifecycleTransition,
            ));
        }
        if Self::token_liability(&env, &token) > 0 {
            return Err(Error::Feature(FeatureError::TokenStillHasLiabilities));
        }

        Self::set_token_status(&env, &token, TokenLifecycleStatus::Removed);
        Self::remove_token_from_whitelist(&env, &token);
        TokenRemoved {
            token,
            forced: false,
        }
        .publish(&env);
        Ok(())
    }

    pub fn force_remove_allowed_token(
        env: Env,
        admin: Address,
        token: Address,
        approvers: Vec<Address>,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_lifecycle_approvals(&env, &admin, &approvers)?;

        Self::set_token_status(&env, &token, TokenLifecycleStatus::Removed);
        Self::remove_token_from_whitelist(&env, &token);
        TokenRemoved {
            token,
            forced: true,
        }
        .publish(&env);
        Ok(())
    }

    pub fn reactivate_removed_token(
        env: Env,
        admin: Address,
        token: Address,
        approvers: Vec<Address>,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_lifecycle_approvals(&env, &admin, &approvers)?;

        if Self::token_status(&env, &token) != TokenLifecycleStatus::Removed {
            return Err(Error::Feature(
                FeatureError::InvalidTokenLifecycleTransition,
            ));
        }

        Self::set_token_status(&env, &token, TokenLifecycleStatus::Active);
        let mut tokens = Self::load_allowed_tokens(&env);
        if !tokens.contains(&token) {
            tokens.push_back(token.clone());
            Self::store_allowed_tokens(&env, &tokens);
        }
        TokenReactivated { token }.publish(&env);
        Ok(())
    }

    pub fn get_token_status(env: Env, token: Address) -> TokenLifecycleStatus {
        Self::token_status(&env, &token)
    }

    pub(crate) fn token_status(env: &Env, token: &Address) -> TokenLifecycleStatus {
        Self::stored_token_status(env, token).unwrap_or_else(|| {
            let tokens = Self::load_allowed_tokens(env);
            if tokens.is_empty() || tokens.contains(token) {
                TokenLifecycleStatus::Active
            } else {
                TokenLifecycleStatus::Removed
            }
        })
    }

    pub fn get_allowed_tokens(env: Env) -> Vec<Address> {
        let tokens = Self::load_allowed_tokens(&env);
        let mut active = Vec::new(&env);
        for token in tokens.iter() {
            if Self::stored_token_status(&env, &token).unwrap_or(TokenLifecycleStatus::Active)
                == TokenLifecycleStatus::Active
            {
                active.push_back(token);
            }
        }
        active
    }

    pub(crate) fn require_token_admin(env: &Env, admin: &Address) -> Result<MultiSigConfig, Error> {
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        Ok(config)
    }

    pub(crate) fn require_lifecycle_approvals(
        env: &Env,
        admin: &Address,
        approvers: &Vec<Address>,
    ) -> Result<(), Error> {
        let config = Self::require_token_admin(env, admin)?;
        let mut unique: Vec<Address> = Vec::new(env);
        for approver in approvers.iter() {
            if !config.admins.contains(&approver) {
                return Err(Error::Feature(FeatureError::InvalidTokenLifecycleApprovals));
            }
            approver.require_auth();
            if !unique.contains(&approver) {
                unique.push_back(approver);
            }
        }
        if unique.len() < config.required_signatures as u32 {
            return Err(Error::Feature(FeatureError::InvalidTokenLifecycleApprovals));
        }
        Ok(())
    }

    pub(crate) fn remove_token_from_whitelist(env: &Env, token: &Address) {
        let tokens = Self::load_allowed_tokens(env);
        let mut updated = Vec::new(env);
        for entry in tokens.iter() {
            if entry != *token {
                updated.push_back(entry);
            }
        }
        Self::store_allowed_tokens(env, &updated);
    }

    pub(crate) fn stored_token_status(env: &Env, token: &Address) -> Option<TokenLifecycleStatus> {
        storage::get_persistent(
            env,
            &DataKey::Config(ConfigKey::TokenLifecycle(token.clone())),
        )
    }

    pub(crate) fn set_token_status(env: &Env, token: &Address, status: TokenLifecycleStatus) {
        storage::set_persistent(
            env,
            &DataKey::Config(ConfigKey::TokenLifecycle(token.clone())),
            &status,
        );
    }

    pub(crate) fn token_liability(env: &Env, token: &Address) -> i128 {
        storage::get_persistent(
            env,
            &DataKey::Config(ConfigKey::TokenLiability(token.clone())),
        )
        .unwrap_or(0)
    }

    pub(crate) fn increase_token_liability(env: &Env, token: &Address, amount: i128) {
        if amount <= 0 {
            return;
        }
        let updated = Self::token_liability(env, token).saturating_add(amount);
        storage::set_persistent(
            env,
            &DataKey::Config(ConfigKey::TokenLiability(token.clone())),
            &updated,
        );
    }

    pub(crate) fn decrease_token_liability(env: &Env, token: &Address, amount: i128) {
        if amount <= 0 {
            return;
        }
        let updated = Self::token_liability(env, token).saturating_sub(amount);
        storage::set_persistent(
            env,
            &DataKey::Config(ConfigKey::TokenLiability(token.clone())),
            &updated,
        );
    }

    pub(crate) fn load_allowed_tokens(env: &Env) -> Vec<Address> {
        storage::read_sharded(
            env,
            &DataKey::Config(ConfigKey::TokenWhitelistCount),
            |shard| DataKey::Config(ConfigKey::TokenWhitelistShard(shard)),
        )
        .or_else(|| {
            env.storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::AllowedTokens))
        })
        .unwrap_or_else(|| Vec::new(env))
    }

    pub(crate) fn store_allowed_tokens(env: &Env, tokens: &Vec<Address>) {
        storage::write_sharded(
            env,
            &DataKey::Config(ConfigKey::TokenWhitelistCount),
            |shard| DataKey::Config(ConfigKey::TokenWhitelistShard(shard)),
            tokens,
        );
        env.storage()
            .instance()
            .remove(&DataKey::Config(ConfigKey::AllowedTokens));
    }

    pub(crate) fn is_token_allowed(env: &Env, token: &Address) -> bool {
        Self::token_status(env, token) == TokenLifecycleStatus::Active
    }

    pub(crate) const ACTIVE_SUBSCRIPTION_PAGE_SIZE: u64 = 100;

    pub(crate) fn merchant_active_subscription_count(env: &Env, merchant: &Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(
                MerchantDataKey::MerchantActiveSubscriptionCount(merchant.clone()),
            ))
            .unwrap_or(0)
    }

    pub(crate) fn set_active_subscription_at(
        env: &Env,
        merchant: &Address,
        flat_index: u64,
        subscription_id: u64,
    ) {
        let page_num = flat_index / Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let page_offset = flat_index % Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let mut page: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(
                MerchantDataKey::MerchantActiveSubscriptions(merchant.clone(), page_num),
            ))
            .unwrap_or_else(|| Vec::new(env));

        let page_offset_u32 = page_offset as u32;
        while page.len() <= page_offset_u32 {
            page.push_back(0);
        }
        page.set(page_offset_u32, subscription_id);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::MerchantActiveSubscriptions(
                merchant.clone(),
                page_num,
            )),
            &page,
        );
    }

    pub(crate) fn active_subscription_at(env: &Env, merchant: &Address, flat_index: u64) -> Option<u64> {
        let page_num = flat_index / Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let page_offset = flat_index % Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let page: Vec<u64> = env.storage().instance().get(&DataKey::Merchant(
            MerchantDataKey::MerchantActiveSubscriptions(merchant.clone(), page_num),
        ))?;
        let page_offset_u32 = page_offset as u32;
        if page_offset_u32 < page.len() {
            Some(page.get(page_offset_u32).unwrap())
        } else {
            None
        }
    }

    pub(crate) fn remove_active_subscription_page_entry(env: &Env, merchant: &Address, flat_index: u64) {
        let page_num = flat_index / Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let page_offset = flat_index % Self::ACTIVE_SUBSCRIPTION_PAGE_SIZE;
        let page_offset_u32 = page_offset as u32;
        let mut page: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(
                MerchantDataKey::MerchantActiveSubscriptions(merchant.clone(), page_num),
            ))
            .unwrap_or_else(|| Vec::new(env));

        if page_offset_u32 < page.len() {
            let mut rebuilt = Vec::new(env);
            for i in 0..page.len() {
                if i != page_offset_u32 {
                    rebuilt.push_back(page.get(i).unwrap());
                }
            }
            if rebuilt.is_empty() {
                env.storage().instance().remove(&DataKey::Merchant(
                    MerchantDataKey::MerchantActiveSubscriptions(merchant.clone(), page_num),
                ));
            } else {
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::MerchantActiveSubscriptions(
                        merchant.clone(),
                        page_num,
                    )),
                    &rebuilt,
                );
            }
        }
    }

    pub(crate) fn add_to_merchant_active_subscriptions(env: &Env, merchant: &Address, subscription_id: u64) {
        let count = Self::merchant_active_subscription_count(env, merchant);
        Self::set_active_subscription_at(env, merchant, count, subscription_id);
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::ActiveSubscriptionIndex(subscription_id)),
            &count,
        );
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::MerchantActiveSubscriptionCount(
                merchant.clone(),
            )),
            &(count + 1),
        );
    }

    pub(crate) fn remove_from_merchant_active_subscriptions(
        env: &Env,
        merchant: &Address,
        subscription_id: u64,
    ) {
        let count = Self::merchant_active_subscription_count(env, merchant);
        if count == 0 {
            return;
        }

        let index: u64 = match env.storage().instance().get(&DataKey::Merchant(
            MerchantDataKey::ActiveSubscriptionIndex(subscription_id),
        )) {
            Some(i) => i,
            None => return,
        };
        let last_index = count - 1;

        if index != last_index {
            if let Some(last_id) = Self::active_subscription_at(env, merchant, last_index) {
                Self::set_active_subscription_at(env, merchant, index, last_id);
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::ActiveSubscriptionIndex(last_id)),
                    &index,
                );
            }
        }

        Self::remove_active_subscription_page_entry(env, merchant, last_index);
        env.storage().instance().remove(&DataKey::Merchant(
            MerchantDataKey::ActiveSubscriptionIndex(subscription_id),
        ));
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::MerchantActiveSubscriptionCount(
                merchant.clone(),
            )),
            &last_index,
        );
    }

    pub(crate) fn is_valid_currency(currency: &Currency) -> bool {
        matches!(
            currency,
            Currency::XLM | Currency::USDC | Currency::USDT | Currency::BTC | Currency::ETH
        )
    }

    /// Sets the manual conversion rate for a given currency.
    ///
    /// This rate is used when oracle-based rate fetching is disabled or unavailable.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `currency` - The fiat currency to set a conversion rate for.
    /// * `rate` - The conversion rate in base units (e.g., 1_0000000 = 1:1).
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized or the currency is invalid.
    pub fn set_conversion_rate(
        env: Env,
        admin: Address,
        currency: Currency,
        rate: i128,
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

        if !PaymentContract::is_valid_currency(&currency) {
            return Err(Error::Basic(BasicError::InvalidCurrency));
        }

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::ConversionRate(currency)),
            &rate,
        );

        Ok(())
    }

    /// Returns the stored conversion rate for a given currency.
    ///
    /// Defaults to `1_0000000` (1:1) if no rate has been set.
    ///
    /// # Arguments
    /// * `currency` - The fiat currency to query the conversion rate for.
    ///
    /// # Returns
    /// The conversion rate in base units.
    pub fn get_conversion_rate(env: Env, currency: Currency) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::ConversionRate(currency)))
            .unwrap_or(1_0000000)
    }

    /// Configures the oracle-based price feed for a given currency.
    ///
    /// When enabled, the contract will fetch live conversion rates from the oracle
    /// contract instead of using the manual conversion rate.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `config` - The oracle rate configuration including oracle address, price feed ID,
    ///   staleness threshold, and currency.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn set_oracle_rate_config(
        env: Env,
        admin: Address,
        config: OracleRateConfig,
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
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::OracleRateConfig(config.currency.clone())),
            &config,
        );
        Ok(())
    }

    /// Returns the oracle rate configuration for a given currency.
    ///
    /// # Arguments
    /// * `currency` - The fiat currency to query the oracle config for.
    ///
    /// # Returns
    /// `Some(OracleRateConfig)` if configured, `None` otherwise.
    pub fn get_oracle_rate_config(env: Env, currency: Currency) -> Option<OracleRateConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::OracleRateConfig(currency)))
    }

    /// Fetches a fresh conversion rate from the oracle and stores it.
    ///
    /// If the oracle is disabled for this currency, returns the stored manual rate.
    /// If the oracle feed data is stale (older than `max_staleness_seconds`), returns an error.
    ///
    /// # Arguments
    /// * `currency` - The fiat currency to refresh the conversion rate for.
    ///
    /// # Returns
    /// The updated conversion rate on success.
    ///
    /// # Errors
    /// - `OracleNotConfigured` if no oracle config exists for the currency.
    /// - `OracleCallFailed` if the oracle contract call fails.
    /// - `OracleFeedStale` if the fetched data exceeds the staleness threshold.
    pub fn refresh_conversion_rate(env: Env, currency: Currency) -> Result<i128, Error> {
        let cfg: OracleRateConfig = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::OracleRateConfig(
                currency.clone(),
            )))
            .ok_or(Error::Basic(BasicError::OracleNotConfigured))?;

        if !cfg.enabled {
            return Ok(PaymentContract::get_conversion_rate(env, currency));
        }

        let args = soroban_sdk::vec![&env, cfg.price_feed_id.to_val()];
        let fetched = env
            .try_invoke_contract::<(i128, u64), Error>(
                &cfg.oracle_address,
                &Symbol::new(&env, "get_price"),
                args,
            )
            .map_err(|_| Error::Basic(BasicError::OracleCallFailed))?
            .map_err(|_| Error::Basic(BasicError::OracleCallFailed))?;

        let now = env.ledger().timestamp();
        if now.saturating_sub(fetched.1) > cfg.max_staleness_seconds {
            return Err(Error::Basic(BasicError::OracleFeedStale));
        }

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::ConversionRate(currency)),
            &fetched.0,
        );
        Ok(fetched.0)
    }

    // ── RECURRING / SUBSCRIPTION METHODS ────────────────────────────────────

    /// Returns any installment deposits already collected for a still-`Pending`
    /// payment back to the customer, and returns the amount actually transferred.
    ///
    /// `pay_installment` moves real tokens into the contract while the payment
    /// stays `Pending`. The refund and cancel paths call this helper first so a
    /// partially-paid payment does not strand the customer's funds in the
    /// contract when it is marked `Refunded` / `Cancelled` (#557).
    pub(crate) fn return_collected_installments(env: &Env, payment: &Payment, payment_id: u64) -> i128 {
        let deposited = PaymentContract::get_payment_deposited_amount(env, payment_id);
        if deposited <= 0 {
            return 0;
        }

        let token_client = token::Client::new(env, &payment.token);
        let contract_address = env.current_contract_address();
        let contract_balance = token_client.balance(&contract_address);
        let refund_amount = if deposited <= contract_balance {
            deposited
        } else {
            contract_balance
        };

        if refund_amount > 0 {
            // Issue #109: Checks-Effects-Interactions (CEI) pattern
            // Effect: Clear cached outstanding balance before external transfer
            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::OutstandingBalance(payment_id)),
                &payment.amount,
            );

            // Interaction: External token transfer
            token_client.transfer(&contract_address, &payment.customer, &refund_amount);
        }

        refund_amount
    }

    /// Sum of installment deposits actually received for a pending payment.
    pub(crate) fn get_payment_deposited_amount(env: &Env, payment_id: u64) -> i128 {
        let installment_counter: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0);

        let mut total_deposited = 0i128;
        for i in 1..=installment_counter {
            if let Some(record) = env
                .storage()
                .instance()
                .get::<DataKey, PartialPaymentRecord>(&DataKey::State(
                    StateDataKey::PartialPaymentRecord(payment_id, i),
                ))
            {
                total_deposited += record.amount_paid;
            }
        }
        total_deposited
    }

    /// Apply an active subscription group's discount_bps to a billing amount.
    pub(crate) fn get_discounted_subscription_amount(env: &Env, subscription_id: u64, amount: i128) -> i128 {
        if let Some(group_id) =
            env.storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Subscription(SubscriptionKey::GroupMembership(
                    subscription_id,
                )))
        {
            if let Some(group) =
                env.storage()
                    .instance()
                    .get::<DataKey, SubscriptionGroup>(&DataKey::Subscription(
                        SubscriptionKey::Group(group_id),
                    ))
            {
                if group.active && group.discount_bps > 0 {
                    let bps = group.discount_bps.min(10_000) as i128;
                    return amount * (10_000 - bps) / 10_000;
                }
            }
        }
        amount
    }

    /// Internal function to enter dunning for a subscription.
    pub(crate) fn enter_dunning(env: &Env, subscription_id: u64, _reason: String) {
        let config = PaymentContract::get_dunning_config(env.clone());
        let now = env.ledger().timestamp();

        // retry_count = 0: first retry uses backoff * 2^0 = backoff (1x)
        // each subsequent failure increments retry_count, giving backoff * 2^retry_count
        let dunning_state = DunningState {
            subscription_id,
            retry_count: 0,
            next_retry_at: now + config.initial_backoff_seconds,
            backoff_seconds: config.initial_backoff_seconds,
            max_retries: config.max_retries,
            last_failed_at: now,
        };

        env.storage().instance().set(
            &DataKey::State(StateDataKey::DunningState(subscription_id)),
            &dunning_state,
        );

        // Update subscription status
        if let Some(mut sub) =
            env.storage()
                .instance()
                .get::<DataKey, Subscription>(&DataKey::Subscription(SubscriptionKey::Data(
                    subscription_id,
                )))
        {
            sub.status = SubscriptionStatus::InDunning;
            env.storage().instance().set(
                &DataKey::Subscription(SubscriptionKey::Data(subscription_id)),
                &sub,
            );
        }

        (SubscriptionEnteredDunning {
            subscription_id,
            attempt: 1,
            next_retry_at: dunning_state.next_retry_at,
        })
        .publish(env);
    }

    // ── RATE LIMITING / ANTI-FRAUD METHODS ──────────────────────────────────

    /// Admin sets the global rate limit configuration.
    pub fn set_rate_limit_config(
        env: Env,
        admin: Address,
        config: RateLimitConfig,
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
            .set(&DataKey::Config(ConfigKey::RateLimitConfig), &config);
        Ok(())
    }

    /// Returns the current rate limit configuration.
    /// Defaults to unlimited if not yet configured.
    pub fn get_rate_limit_config(env: Env) -> RateLimitConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RateLimitConfig))
            .unwrap_or(RateLimitConfig {
                max_payments_per_window: 0,
                window_duration: 0,
                max_payment_amount: 0,
                max_daily_volume: 0,
            })
    }

    /// Returns the per-address rate limit state (or a zeroed default).
    pub fn get_address_rate_limit(env: Env, address: Address) -> AddressRateLimit {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::RateLimit(
                address.clone(),
            )))
            .unwrap_or(AddressRateLimit {
                address: address.clone(),
                payment_count: 0,
                window_start: 0,
                daily_volume: 0,
                last_payment_at: 0,
                flagged: false,
            })
    }

    /// Admin flags a suspicious address, blocking it from creating payments.
    pub fn flag_address(
        env: Env,
        admin: Address,
        address: Address,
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
        let mut rate_limit: AddressRateLimit = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::RateLimit(
                address.clone(),
            )))
            .unwrap_or(AddressRateLimit {
                address: address.clone(),
                payment_count: 0,
                window_start: 0,
                daily_volume: 0,
                last_payment_at: 0,
                flagged: false,
            });
        if rate_limit.flagged {
            return Err(Error::Basic(BasicError::AddressAlreadyFlagged));
        }
        rate_limit.flagged = true;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::RateLimit(address.clone())),
            &rate_limit,
        );
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::FlagReason(address.clone())),
            &reason,
        );
        (AddressFlagged { address, reason }).publish(&env);
        Ok(())
    }

    /// Admin removes the flag from an address, allowing it to create payments again.
    pub fn unflag_address(env: Env, admin: Address, address: Address) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let mut rate_limit: AddressRateLimit = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::RateLimit(
                address.clone(),
            )))
            .unwrap_or(AddressRateLimit {
                address: address.clone(),
                payment_count: 0,
                window_start: 0,
                daily_volume: 0,
                last_payment_at: 0,
                flagged: false,
            });
        if !rate_limit.flagged {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        rate_limit.flagged = false;
        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::RateLimit(address.clone())),
            &rate_limit,
        );
        env.storage()
            .instance()
            .remove(&DataKey::Customer(CustomerDataKey::FlagReason(
                address.clone(),
            )));
        (AddressUnflagged { address }).publish(&env);
        Ok(())
    }

    /// Checks whether an address has been flagged by an admin.
    ///
    /// Flagged addresses are blocked from creating payments unless explicitly allowlisted.
    ///
    /// # Arguments
    /// * `address` - The address to check.
    ///
    /// # Returns
    /// `true` if the address is flagged, `false` otherwise.
    pub fn is_address_flagged(env: Env, address: Address) -> bool {
        let rate_limit: AddressRateLimit = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::RateLimit(
                address.clone(),
            )))
            .unwrap_or(AddressRateLimit {
                address,
                payment_count: 0,
                window_start: 0,
                daily_volume: 0,
                last_payment_at: 0,
                flagged: false,
            });
        rate_limit.flagged
    }

    /// Returns the reason an address was flagged, if any.
    ///
    /// # Arguments
    /// * `address` - The address to query.
    ///
    /// # Returns
    /// `Some(reason)` if the address is flagged and a reason was recorded, `None` otherwise.
    pub fn get_flag_reason(env: Env, address: Address) -> Option<String> {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::FlagReason(address)))
    }

    /// Adds an address to the allowlist, bypassing the flagged-address block.
    ///
    /// Allowlisted addresses can create payments even if they have been flagged.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `address` - The address to allowlist.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn add_to_allowlist(env: Env, admin: Address, address: Address) -> Result<(), Error> {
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
            &DataKey::Customer(CustomerDataKey::Allowlist(address)),
            &true,
        );
        Ok(())
    }

    /// Removes an address from the allowlist.
    ///
    /// Once removed, a flagged address will again be blocked from creating payments.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `address` - The address to remove from the allowlist.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn remove_from_allowlist(env: Env, admin: Address, address: Address) -> Result<(), Error> {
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
            .remove(&DataKey::Customer(CustomerDataKey::Allowlist(address)));
        Ok(())
    }

    /// Internal check called by create_payment. Validates the address against
    /// the configured rate limits and updates per-address counters.
    pub(crate) fn check_rate_limit_internal(env: &Env, address: &Address, amount: i128) -> Result<(), Error> {
        // If no config is set, rate limiting is disabled.
        let config: Option<RateLimitConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RateLimitConfig));
        let config = match config {
            None => {
                return Ok(());
            }
            Some(c) => c,
        };

        let mut rate_limit: AddressRateLimit = env
            .storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::RateLimit(
                address.clone(),
            )))
            .unwrap_or(AddressRateLimit {
                address: address.clone(),
                payment_count: 0,
                window_start: 0,
                daily_volume: 0,
                last_payment_at: 0,
                flagged: false,
            });

        // Block flagged addresses unless explicitly allowlisted.
        if rate_limit.flagged && !PaymentContract::is_allowlisted(env, address) {
            return Err(Error::Basic(BasicError::AddressFlagged));
        }

        // Reject payment if it exceeds the single-transaction amount cap.
        if config.max_payment_amount > 0 && amount > config.max_payment_amount {
            return Err(Error::Basic(BasicError::AmountExceedsLimit));
        }

        let now = env.ledger().timestamp();

        // Reset daily volume counter when a calendar-day boundary is crossed.
        if rate_limit.window_start > 0
            && now / SECONDS_PER_DAY > rate_limit.window_start / SECONDS_PER_DAY
        {
            rate_limit.daily_volume = 0;
        }

        // Reset window payment counter when the window duration has elapsed.
        if config.window_duration > 0
            && rate_limit.window_start > 0
            && now >= rate_limit.window_start + config.window_duration
        {
            rate_limit.payment_count = 0;
            rate_limit.window_start = now;
        } else if rate_limit.window_start == 0 {
            // First payment — initialise the window.
            rate_limit.window_start = now;
        }

        // Enforce per-window payment count limit.
        if config.max_payments_per_window > 0
            && rate_limit.payment_count >= config.max_payments_per_window
        {
            (RateLimitBreached {
                address: address.clone(),
                payment_count: rate_limit.payment_count,
            })
            .publish(env);
            return Err(Error::Basic(BasicError::RateLimitExceeded));
        }

        // Enforce daily volume limit.
        if config.max_daily_volume > 0 {
            let new_volume = rate_limit.daily_volume.saturating_add(amount);
            if new_volume > config.max_daily_volume {
                return Err(Error::Basic(BasicError::DailyVolumeExceeded));
            }
            rate_limit.daily_volume = new_volume;
        }

        // Record successful check: increment counters and persist.
        rate_limit.payment_count += 1;
        rate_limit.last_payment_at = now;

        env.storage().instance().set(
            &DataKey::Customer(CustomerDataKey::RateLimit(address.clone())),
            &rate_limit,
        );

        Ok(())
    }

    pub(crate) fn is_allowlisted(env: &Env, address: &Address) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::Customer(CustomerDataKey::Allowlist(
                address.clone(),
            )))
            .unwrap_or(false)
    }

    /// Sets a custom rate limit configuration for a specific merchant.
    ///
    /// Overrides the global rate limit for this merchant. Use `reset_merchant_rate_limit`
    /// to revert to global defaults.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `merchant` - The merchant to configure the rate limit for.
    /// * `config` - The merchant-specific rate limit configuration.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn set_merchant_rate_limit(
        env: Env,
        admin: Address,
        merchant: Address,
        config: MerchantRateLimit,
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
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::MerchantRateLimit(merchant)),
            &config,
        );
        Ok(())
    }

    /// Returns the custom rate limit configuration for a merchant, if set.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    ///
    /// # Returns
    /// `Some(MerchantRateLimit)` if a custom config exists, `None` if the merchant uses global defaults.
    pub fn get_merchant_rate_limit(env: Env, merchant: Address) -> Option<MerchantRateLimit> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::MerchantRateLimit(merchant)))
    }

    /// Removes the custom rate limit for a merchant, reverting to global defaults.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this operation (must be a multisig admin).
    /// * `merchant` - The merchant whose rate limit config should be removed.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if unauthorized.
    pub fn reset_merchant_rate_limit(
        env: Env,
        admin: Address,
        merchant: Address,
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
            .remove(&DataKey::Feature(FeatureKey::MerchantRateLimit(merchant)));
        Ok(())
    }

    /// Checks whether a payment of the given amount would pass the merchant's rate limit.
    ///
    /// Considers the merchant's verification tier limits, custom merchant limits,
    /// and the global rate limit config. Does **not** update any counters — use
    /// this as a read-only pre-check.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to check rate limits for.
    /// * `amount` - The proposed payment amount.
    ///
    /// # Returns
    /// `true` if the payment is allowed, `false` if it would exceed a rate limit.
    pub fn check_rate_limit(env: Env, merchant: Address, amount: i128) -> bool {
        let level = Self::get_merchant_verification_level(env.clone(), merchant.clone());
        let tier_limits_opt = Self::get_tier_limits(env.clone(), level);

        let (max_tx, max_amt) = if let Some(tier_limits) = tier_limits_opt {
            (tier_limits.tx_per_period, tier_limits.volume_limit)
        } else if let Some(custom_limit) =
            env.storage()
                .instance()
                .get::<_, MerchantRateLimit>(&DataKey::Feature(FeatureKey::MerchantRateLimit(
                    merchant.clone(),
                )))
        {
            (
                custom_limit.max_transactions_per_hour,
                custom_limit.max_amount_per_hour,
            )
        } else {
            // Fallback to global config
            let config: Option<RateLimitConfig> = env
                .storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::RateLimitConfig));
            if let Some(config) = config {
                if config.max_payment_amount > 0 && amount > config.max_payment_amount {
                    return false;
                }
            }
            return true;
        };

        if let Some(l) = env
            .storage()
            .instance()
            .get::<_, MerchantRateLimit>(&DataKey::Feature(FeatureKey::MerchantRateLimit(
                merchant.clone(),
            )))
        {
            let now = env.ledger().timestamp();
            let reset_needed = l.window_start > 0 && now >= l.window_start + 3600;
            let current_transactions = if reset_needed {
                0
            } else {
                l.current_transactions
            };
            let current_amount = if reset_needed { 0 } else { l.current_amount };

            if max_tx > 0 && current_transactions >= max_tx {
                return false;
            }
            if max_amt > 0 && current_amount + amount > max_amt {
                return false;
            }
            return true;
        } else {
            if max_amt > 0 && amount > max_amt {
                return false;
            }
            return true;
        }
    }

    pub(crate) fn check_merchant_rate_limit(env: &Env, merchant: &Address, amount: i128) -> Result<(), Error> {
        let level = Self::get_merchant_verification_level(env.clone(), merchant.clone());
        let tier_limits_opt = Self::get_tier_limits(env.clone(), level);

        let (max_tx, max_amt) = if let Some(tier_limits) = tier_limits_opt {
            (tier_limits.tx_per_period, tier_limits.volume_limit)
        } else if let Some(custom_limit) =
            env.storage()
                .instance()
                .get::<_, MerchantRateLimit>(&DataKey::Feature(FeatureKey::MerchantRateLimit(
                    merchant.clone(),
                )))
        {
            (
                custom_limit.max_transactions_per_hour,
                custom_limit.max_amount_per_hour,
            )
        } else {
            let config: Option<RateLimitConfig> = env
                .storage()
                .instance()
                .get(&DataKey::Config(ConfigKey::RateLimitConfig));
            if let Some(config) = config {
                if config.max_payment_amount > 0 && amount > config.max_payment_amount {
                    return Err(Error::Basic(BasicError::AmountExceedsLimit));
                }
            }
            return Ok(());
        };

        let mut limit = env
            .storage()
            .instance()
            .get::<_, MerchantRateLimit>(&DataKey::Feature(FeatureKey::MerchantRateLimit(
                merchant.clone(),
            )))
            .unwrap_or(MerchantRateLimit {
                merchant: merchant.clone(),
                max_transactions_per_hour: max_tx,
                max_amount_per_hour: max_amt,
                current_transactions: 0,
                current_amount: 0,
                window_start: 0,
            });

        limit.max_transactions_per_hour = max_tx;
        limit.max_amount_per_hour = max_amt;

        let now = env.ledger().timestamp();

        if limit.window_start > 0 && now >= limit.window_start + 3600 {
            limit.current_transactions = 0;
            limit.current_amount = 0;
            limit.window_start = now;
        } else if limit.window_start == 0 {
            limit.window_start = now;
        }

        if limit.max_transactions_per_hour > 0
            && limit.current_transactions >= limit.max_transactions_per_hour
        {
            return Err(Error::Payment(PaymentError::MerchantRateLimitExceeded));
        }
        if limit.max_amount_per_hour > 0
            && limit.current_amount + amount > limit.max_amount_per_hour
        {
            return Err(Error::Payment(PaymentError::AmountRateLimitExceeded));
        }

        limit.current_transactions += 1;
        limit.current_amount += amount;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::MerchantRateLimit(merchant.clone())),
            &limit,
        );

        Ok(())
    }

    /// Issue #23: Tracks a merchant's 24-hour aggregate transaction volume, bucketed
    /// by calendar day, and rejects the payment if it would push that aggregate past
    /// the merchant's verification tier's `volume_limit`. Merchants with no configured
    /// tier limits are unaffected.
    pub(crate) fn check_and_update_daily_tier_volume(
        env: &Env,
        merchant: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        let level = Self::get_merchant_verification_level(env.clone(), merchant.clone());
        let tier_limits = match Self::get_tier_limits(env.clone(), level) {
            Some(l) if l.volume_limit > 0 => l,
            _ => return Ok(()),
        };

        let now = env.ledger().timestamp();
        let day_bucket = now / SECONDS_PER_DAY;
        let key = DataKey::Merchant(MerchantDataKey::DailyVolume(merchant.clone(), day_bucket));

        let current_volume: i128 = env.storage().instance().get(&key).unwrap_or(0);
        let new_volume = current_volume.saturating_add(amount);

        if new_volume > tier_limits.volume_limit {
            return Err(Error::Basic(BasicError::DailyTierLimitExceeded));
        }

        env.storage().instance().set(&key, &new_volume);
        Ok(())
    }

    pub(crate) fn invoke_escrow_create(
        env: &Env,
        escrow_contract: &Address,
        customer: &Address,
        merchant: &Address,
        amount: i128,
        token: &Address,
        release_timestamp: u64,
        min_hold_period: u64,
    ) -> Result<u64, Error> {
        let client = EscrowContractClient::new(env, escrow_contract);
        let expiry = release_timestamp + 86400 * 7;
        let call = client.try_create_escrow(
            customer,
            merchant,
            &amount,
            token,
            &release_timestamp,
            &min_hold_period,
            &expiry,
            &false,
        );
        match call {
            Ok(Ok(escrow_id)) => Ok(escrow_id),
            _ => Err(Error::Feature(FeatureError::EscrowBridgeFailed)),
        }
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

    pub(crate) fn dispatch_action(env: &Env, proposal: &AdminProposal) -> Result<(), Error> {
        match proposal.action_type {
            ActionType::CompletePayment => {
                let payment_id = PaymentContract::read_u64_from_bytes(&proposal.data, 0);
                PaymentContract::do_complete_payment(env, payment_id)?;
            }
            ActionType::RefundPayment => {
                let payment_id = PaymentContract::read_u64_from_bytes(&proposal.data, 0);
                PaymentContract::do_refund_payment(env, payment_id)?;
            }
            ActionType::AddAdmin => {
                let new_admin = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::MultiSigConfig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if !config.admins.contains(&new_admin) {
                    config.admins.push_back(new_admin.clone());
                    config.total_admins += 1;
                    env.storage()
                        .instance()
                        .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
                    (AdminAdded { admin: new_admin }).publish(env);
                }
            }
            ActionType::RemoveAdmin => {
                let admin_to_remove = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::MultiSigConfig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if config.total_admins <= config.required_signatures {
                    return Err(Error::Basic(BasicError::InsufficientAdmins));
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
                    .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
                (AdminRemoved {
                    admin: admin_to_remove,
                })
                .publish(env);
            }
            ActionType::UpdateRequiredSignatures => {
                let required = PaymentContract::read_u64_from_bytes(&proposal.data, 0) as u32;
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::MultiSigConfig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if required == 0 || required > config.total_admins {
                    return Err(Error::Basic(BasicError::InsufficientAdmins));
                }
                config.required_signatures = required;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::MultiSigConfig), &config);
            }
            _ => {}
        }
        Ok(())
    }

    // ── FEE MANAGEMENT ───────────────────────────────────────────────────────

    /// Admin sets the platform fee configuration.
    pub fn set_fee_config(env: Env, admin: Address, fee_config: FeeConfig) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        (FeeConfigUpdated {
            fee_bps: fee_config.fee_bps,
            treasury: fee_config.treasury.clone(),
        })
        .publish(&env);
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::FeeConfig), &fee_config);
        Ok(())
    }

    /// Returns the current fee configuration.
    pub fn get_fee_config(env: Env) -> Result<FeeConfig, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig))
            .ok_or(Error::Feature(FeatureError::FeeConfigNotFound))
    }
}
