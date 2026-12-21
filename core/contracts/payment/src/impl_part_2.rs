//! PaymentContract entry points and helpers, part 2 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    /// Used by the refund contract for cross-contract ownership verification (#143).
    /// Returns true if the payment exists, belongs to `customer`, and is Completed.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to verify.
    /// * `customer` - The customer address to verify ownership for.
    ///
    /// # Returns
    /// `true` only when this contract is available (not paused), the payment
    /// exists, is `Completed`, and belongs to `customer`.
    ///
    /// # Panics
    /// Never panics. Issue #70: a paused payment contract must make the refund
    /// contract fail safely rather than let a refund through against state the
    /// payment contract can no longer vouch for.
    pub fn check_payment_customer(env: Env, payment_id: u64, customer: Address) -> bool {
        let verification = Self::get_payment_verification(env, payment_id, customer);
        verification.payment_contract_available
            && verification.exists
            && verification.is_completed
            && verification.owned_by_customer
    }

    /// Cross-contract state verification for the refund contract (issue #70).
    ///
    /// Every field is a primitive so the caller never has to decode an enum or
    /// struct it might not know: if the payment contract's schema ever drifts,
    /// the call still decodes and the caller can fail safely on
    /// `payment_contract_available == false` instead of hitting an opaque host
    /// error.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to verify.
    /// * `customer` - The customer address the refund would be paid to.
    ///
    /// # Returns
    /// A `PaymentVerification` with:
    /// - `payment_contract_available`: `false` when this contract is globally
    ///   paused or when `get_payment_verification` itself is paused, so callers
    ///   can distinguish "the payment contract cannot answer" from "the answer is
    ///   no".
    /// - `exists`: the payment ID resolves to a stored payment.
    /// - `is_completed`: the payment status is `Completed`.
    /// - `owned_by_customer`: the stored payment's customer matches.
    pub fn get_payment_verification(
        env: Env,
        payment_id: u64,
        customer: Address,
    ) -> PaymentVerification {
        // A paused payment contract must not vouch for anything: the refund
        // contract has to fail safely rather than trust state the payment
        // contract can no longer service.
        if Self::is_function_paused(
            env.clone(),
            String::from_str(&env, "get_payment_verification"),
        ) {
            return PaymentVerification {
                payment_contract_available: false,
                exists: false,
                is_completed: false,
                owned_by_customer: false,
            };
        }

        match env
            .storage()
            .instance()
            .get::<DataKey, Payment>(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            Some(p) => PaymentVerification {
                payment_contract_available: true,
                exists: true,
                is_completed: p.status == PaymentStatus::Completed,
                owned_by_customer: p.customer == customer,
            },
            None => PaymentVerification {
                payment_contract_available: true,
                exists: false,
                is_completed: false,
                owned_by_customer: false,
            },
        }
    }

    /// Creates a payment backed by an escrow contract for dispute protection.
    ///
    /// # Arguments
    /// * `customer` - The customer making the payment
    /// * `merchant` - The merchant receiving the payment
    /// * `amount` - The payment amount in base token units
    /// * `token` - The SPL token address for the payment
    /// * `currency` - The fiat currency associated with the payment
    /// * `escrow_contract` - The address of the escrow contract to hold funds
    /// * `release_timestamp` - The timestamp when funds can be released from escrow
    /// * `min_hold_period` - Minimum time funds must remain in escrow
    /// * `metadata` - Arbitrary metadata string for the payment
    /// * `auto_release_on_complete` - Whether to auto-release escrow when payment completes
    ///
    /// # Returns
    /// `Ok((payment_id, escrow_id))` on success, or an error if the underlying payment
    /// creation fails, the escrow contract invocation fails, or the token transfer fails.
    pub fn create_escrowed_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        escrow_contract: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        metadata: String,
        auto_release_on_complete: bool,
    ) -> Result<(u64, u64), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "create_escrowed_payment")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        let payment_id = PaymentContract::create_payment(
            env.clone(),
            customer.clone(),
            merchant.clone(),
            amount,
            token.clone(),
            currency,
            0,
            metadata,
        )?;

        let escrow_id = PaymentContract::invoke_escrow_create(
            &env,
            &escrow_contract,
            &customer,
            &merchant,
            amount,
            &token,
            release_timestamp,
            min_hold_period,
        )?;

        let bridge = EscrowedPayment {
            payment_id,
            escrow_id,
            escrow_contract: escrow_contract.clone(),
            auto_release_on_complete,
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::EscrowedPayment(payment_id)),
            &bridge,
        );

        // Custody is already shifted to the escrow contract by `invoke_escrow_create`
        // above, which transfers `amount` from `customer` as part of creating the escrow.

        (EscrowedPaymentCreated {
            payment_id,
            escrow_id,
            escrow_contract,
        })
        .publish(&env);

        // Funds are now held: storage must outlive the payment's deadline.
        Self::keep_payment_alive(&env, payment_id);

        Ok((payment_id, escrow_id))
    }

    /// Completes an escrowed payment by releasing funds from the escrow contract.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the completion (must be in the multisig admin list)
    /// * `payment_id` - The ID of the escrowed payment to complete
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the payment is not
    /// found, is not in Pending status, has an unresolved dispute, or the escrow release fails.
    pub fn complete_escrowed_payment(
        env: Env,
        admin: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "complete_escrowed_payment")?;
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

        let bridge = PaymentContract::get_escrowed_payment(env.clone(), payment_id)?;
        let mut payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        Self::require_merchant_not_paused(&env, &payment.merchant)?;
        PaymentContract::require_no_unresolved_escrowed_payment_dispute(&env, payment_id)?;

        // Released as this contract's own identity (not the human `admin`),
        // so the escrow contract can recognize it as a registered trusted
        // bridge and allow an immediate release. See
        // EscrowContract::add_trusted_bridge / is_trusted_bridge.
        let escrow_client = EscrowContractClient::new(&env, &bridge.escrow_contract);
        // Only the registered escrow sibling may call back while it runs.
        reentrancy::expect_callback(
            &env,
            reentrancy::CallContextState::AwaitingEscrowCallback(bridge.escrow_contract.clone()),
        );
        let released = escrow_client.try_release_escrow(
            &env.current_contract_address(),
            &bridge.escrow_id,
            &bridge.auto_release_on_complete,
        );
        reentrancy::end_callback(&env);
        if released.is_err() {
            return Err(Error::Feature(FeatureError::EscrowBridgeFailed));
        }

        payment.status = PaymentStatus::Completed;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        (EscrowedPaymentCompleted {
            payment_id,
            escrow_id: bridge.escrow_id,
        })
        .publish(&env);
        Ok(())
    }

    /// Cancels an escrowed payment and refunds the escrowed funds to the customer.
    ///
    /// # Arguments
    /// * `caller` - The customer or merchant who authorized this payment (must authorize)
    /// * `payment_id` - The ID of the escrowed payment to cancel
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, is not in Pending
    /// status, the caller is not the customer or merchant, has an unresolved dispute,
    /// or the escrow refund fails.
    pub fn cancel_escrowed_payment(
        env: Env,
        caller: Address,
        payment_id: u64,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "cancel_escrowed_payment")?;
        caller.require_auth();
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let bridge = PaymentContract::get_escrowed_payment(env.clone(), payment_id)?;
        let mut payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        if payment.customer != caller && payment.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        PaymentContract::require_no_unresolved_escrowed_payment_dispute(&env, payment_id)?;

        let escrow_client = EscrowContractClient::new(&env, &bridge.escrow_contract);
        if escrow_client
            .try_refund_escrow(&caller, &bridge.escrow_id)
            .is_err()
        {
            return Err(Error::Feature(FeatureError::EscrowBridgeFailed));
        }

        payment.status = PaymentStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        (EscrowedPaymentCancelled {
            payment_id,
            escrow_id: bridge.escrow_id,
        })
        .publish(&env);
        Ok(())
    }

    /// Raises a dispute on an escrowed payment, freezing the escrow funds.
    ///
    /// # Arguments
    /// * `caller` - The customer or merchant raising the dispute (must authorize)
    /// * `payment_id` - The ID of the escrowed payment to dispute
    /// * `reason` - A text description of the dispute reason
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, is not in Pending
    /// status, the caller is not the customer or merchant, there is already an unresolved
    /// dispute, or the escrow dispute invocation fails.
    pub fn dispute_escrowed_payment(
        env: Env,
        caller: Address,
        payment_id: u64,
        reason: String,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "dispute_escrowed_payment")?;
        caller.require_auth();
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let bridge = PaymentContract::get_escrowed_payment(env.clone(), payment_id)?;
        let payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        if payment.customer != caller && payment.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(dispute) =
            PaymentContract::get_escrowed_payment_dispute(env.clone(), payment_id)
        {
            if !dispute.resolved {
                return Err(Error::Payment(PaymentError::AlreadyProcessed));
            }
        }

        let escrow_client = EscrowContractClient::new(&env, &bridge.escrow_contract);
        if escrow_client
            .try_dispute_escrow(&caller, &bridge.escrow_id)
            .is_err()
        {
            return Err(Error::Feature(FeatureError::EscrowBridgeFailed));
        }

        let dispute = EscrowedPaymentDispute {
            payment_id,
            raised_by: caller.clone(),
            reason,
            raised_at: env.ledger().timestamp(),
            resolved: false,
            resolved_at: None,
            favor_customer: None,
        };
        env.storage().instance().set(
            &DataKey::State(StateDataKey::EscrowedPaymentDispute(payment_id)),
            &dispute,
        );

        (EscrowedPaymentDisputed {
            payment_id,
            raised_by: caller,
        })
        .publish(&env);
        Ok(())
    }

    /// Resolves an escrowed payment dispute by ruling in favor of the customer or merchant.
    ///
    /// # Arguments
    /// * `admin` - The admin resolving the dispute (must be in the multisig admin list)
    /// * `payment_id` - The ID of the escrowed payment with the dispute
    /// * `favor_customer` - If true, funds are returned to the customer; otherwise, released to merchant
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the payment is not
    /// found, the dispute is already resolved, the payment is not in Pending status,
    /// or the escrow resolution fails.
    pub fn resolve_escrowed_payment_dispute(
        env: Env,
        admin: Address,
        payment_id: u64,
        favor_customer: bool,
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

        let bridge = PaymentContract::get_escrowed_payment(env.clone(), payment_id)?;
        let mut dispute = PaymentContract::get_escrowed_payment_dispute(env.clone(), payment_id)
            .ok_or(Error::Payment(PaymentError::InvalidStatus))?;
        if dispute.resolved {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        let mut payment = PaymentContract::get_payment(&env, payment_id);
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        Self::require_merchant_not_paused(&env, &payment.merchant)?;

        let release_to_merchant = !favor_customer;
        let escrow_client = EscrowContractClient::new(&env, &bridge.escrow_contract);
        if escrow_client
            .try_resolve_dispute(&admin, &bridge.escrow_id, &release_to_merchant)
            .is_err()
        {
            return Err(Error::Feature(FeatureError::EscrowBridgeFailed));
        }

        if favor_customer {
            payment.status = PaymentStatus::Refunded;
            payment.refunded_amount = payment.amount;
        } else {
            payment.status = PaymentStatus::Completed;
        }
        dispute.resolved = true;
        dispute.resolved_at = Some(env.ledger().timestamp());
        dispute.favor_customer = Some(favor_customer);

        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
        env.storage().instance().set(
            &DataKey::State(StateDataKey::EscrowedPaymentDispute(payment_id)),
            &dispute,
        );

        if favor_customer {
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

            let now = env.ledger().timestamp();
            PaymentContract::update_merchant_bucket(
                &env,
                payment.merchant.clone(),
                now,
                0,
                0,
                payment.amount,
                0,
            );
            PaymentContract::update_platform_daily_bucket(&env, now, 0, payment.amount, 0);
        }

        (PaymentDisputeResolved {
            payment_id,
            favor_customer,
        })
        .publish(&env);
        Ok(())
    }

    /// Permissionless: reconciles a payment with its escrow's terminal state (#198).
    /// Applies `Released -> Completed`, `ExpiredRefunded -> Refunded`,
    /// `Cancelled -> Cancelled` once; `Disputed` mirrors an unresolved dispute.
    /// Returns the payment's status after reconciliation.
    pub fn sync_escrowed_payment_state(env: Env, payment_id: u64) -> Result<PaymentStatus, Error> {
        reconciliation::sync_escrowed_payment_state(&env, payment_id)
    }

    /// Returns true once a payment's escrow outcome has been reconciled by sync (#198).
    pub fn is_escrow_reconciled(env: Env, payment_id: u64) -> bool {
        reconciliation::is_reconciled(&env, payment_id)
    }

    /// Retrieves the escrowed payment bridge record for a given payment.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to look up
    ///
    /// # Returns
    /// `Ok(EscrowedPayment)` on success, or an error if the escrow mapping is not found.
    pub fn get_escrowed_payment(env: Env, payment_id: u64) -> Result<EscrowedPayment, Error> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::EscrowedPayment(payment_id)))
            .ok_or(Error::Feature(FeatureError::EscrowMappingNotFound))
    }

    /// Retrieves the dispute record for an escrowed payment, if one exists.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to check for disputes
    ///
    /// # Returns
    /// `Some(EscrowedPaymentDispute)` if a dispute record exists, or `None` otherwise.
    pub fn get_escrowed_payment_dispute(
        env: Env,
        payment_id: u64,
    ) -> Option<EscrowedPaymentDispute> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::EscrowedPaymentDispute(
                payment_id,
            )))
    }

    pub(crate) fn require_no_unresolved_escrowed_payment_dispute(
        env: &Env,
        payment_id: u64,
    ) -> Result<(), Error> {
        if let Some(dispute) = env
            .storage()
            .instance()
            .get::<DataKey, EscrowedPaymentDispute>(&DataKey::State(
                StateDataKey::EscrowedPaymentDispute(payment_id),
            ))
        {
            if !dispute.resolved {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }
        Ok(())
    }

    /// Updates the notes field on a payment.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment (must authorize)
    /// * `payment_id` - The ID of the payment to update
    /// * `notes` - The new notes text to set on the payment
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the notes are too large, the payment is not
    /// found, or the caller is not the payment's merchant.
    pub fn update_payment_notes(
        env: Env,
        merchant: Address,
        payment_id: u64,
        notes: String,
    ) -> Result<(), Error> {
        merchant.require_auth();

        // Validate notes size
        if notes.len() > MAX_NOTES_SIZE {
            return Err(Error::Basic(BasicError::NotesTooLarge));
        }

        // Check if payment exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        let mut payment = PaymentContract::get_payment(&env, payment_id);

        // Verify caller is the merchant
        if payment.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Update notes
        payment.notes = notes;

        // Save updated payment
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        Ok(())
    }

    /// Checks whether a payment has expired based on its expiration timestamp.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to check
    ///
    /// # Returns
    /// `true` if the payment exists, has a non-zero expiration, and the current time
    /// exceeds the expiration; `false` otherwise.
    pub fn is_payment_expired(env: &Env, payment_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return false;
        }
        let payment = PaymentContract::get_payment(env, payment_id);
        payment.expires_at > 0 && env.ledger().timestamp() > payment.expires_at
    }

    /// Expires a payment that has passed its expiration time, refunding the customer.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to expire
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not found, is not in Pending
    /// status, has no expiration set, or has not yet expired.
    pub fn expire_payment(env: Env, payment_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        // Retrieve payment from storage
        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }
        let mut payment = PaymentContract::get_payment(&env, payment_id);

        // Check payment status allows expiry (only allow Pending)
        match payment.status {
            PaymentStatus::Pending => {
                // Allow expiry
            }
            PaymentStatus::Refunded | PaymentStatus::PartialRefunded | PaymentStatus::Cancelled => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
            PaymentStatus::Completed => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }

        // Check payment has expiration set
        if payment.expires_at == 0 {
            return Err(Error::Payment(PaymentError::NoExpiration));
        }

        // Check current time is past expires_at
        if env.ledger().timestamp() <= payment.expires_at {
            return Err(Error::Payment(PaymentError::NotExpired));
        }

        // Refund only what was actually deposited for this payment (installments),
        // not the contract's shared pooled balance.
        let deposited = PaymentContract::get_payment_deposited_amount(&env, payment_id);
        let token_client = token::Client::new(&env, &payment.token);
        let contract_address = env.current_contract_address();
        let contract_balance = token_client.balance(&contract_address);
        let refund_amount = if deposited <= contract_balance {
            deposited
        } else {
            contract_balance
        };

        if refund_amount > 0 {
            token_client.transfer(&contract_address, &payment.customer, &refund_amount);
        }

        // Update payment status to Cancelled
        payment.status = PaymentStatus::Cancelled;
        Self::decrease_token_liability(&env, &payment.token, payment.amount);

        // Store updated payment back to storage
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        // Emit PaymentExpired event with refund info
        (PaymentExpired {
            payment_id,
            customer: payment.customer,
            refunded_amount: refund_amount,
            expired_at: env.ledger().timestamp(),
        })
        .publish(&env);

        Ok(())
    }

    /// Completes a pending payment, transferring funds from the customer to the merchant.
    ///
    /// If the payment exceeds the large payment threshold, a multisig proposal is
    /// automatically created instead of completing immediately.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the completion (must be in the multisig admin list)
    /// * `payment_id` - The ID of the payment to complete
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the payment is not
    /// found, is not in Pending status, is expired, or the multisig threshold is not met.
    /// Returns `ProposalError::RequiresMultiSig` if a multisig proposal was auto-created.
    pub fn complete_payment(env: Env, admin: Address, payment_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "complete_payment")?;
        admin.require_auth();

        // Verify caller is in the multisig admin list
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::PrivatePaymentCommitment(
                payment_id,
            )))
        {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        // Check if payment requires multi-sig approval
        let payment = PaymentContract::get_payment(&env, payment_id);
        let threshold = PaymentContract::get_large_payment_threshold(env.clone());

        if threshold > 0 && payment.amount > threshold {
            // Check if there's already a proposal for this payment
            if env
                .storage()
                .instance()
                .get::<DataKey, LargePaymentProposal>(&DataKey::State(
                    StateDataKey::LargePaymentProposal(payment_id),
                ))
                .is_some()
            {
                return Err(Error::Proposal(ProposalError::RequiresMultiSig));
            }

            // Auto-create proposal for large payment
            let now = env.ledger().timestamp();
            let expires_at = now + config.proposal_ttl;

            let mut approvals = Vec::new(&env);
            approvals.push_back(admin.clone());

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
                proposer: admin,
                required_approvals: config.required_signatures,
                expires_at,
            })
            .publish(&env);

            return Err(Error::Proposal(ProposalError::RequiresMultiSig));
        }

        PaymentContract::do_complete_payment(&env, payment_id)?;
        Self::accrue_relayer_stipend(&env, &admin, payment_id)?;
        Ok(())
    }

    pub(crate) fn addon_config(env: &Env, merchant: &Address) -> Option<RoundingAddonConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::RoundingAddonConfig(
                merchant.clone(),
            )))
    }

    pub(crate) fn is_addon_beneficiary_allowed(env: &Env, beneficiary: &Address) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AddonBeneficiaryAllowed(
                beneficiary.clone(),
            )))
            .unwrap_or(false)
    }

    pub(crate) fn compute_addon_amount(
        base_amount: i128,
        mode: &RoundingMode,
        max_addon_amount: i128,
    ) -> Result<i128, Error> {
        let mut addon = match mode {
            RoundingMode::RoundUpToUnit(unit) => {
                if *unit <= 0 {
                    return Err(Error::Basic(BasicError::InvalidAmount));
                }
                let rem = base_amount % *unit;
                if rem == 0 {
                    0
                } else {
                    *unit - rem
                }
            }
            RoundingMode::FixedBps(bps) => {
                if *bps > 10_000 {
                    return Err(Error::Basic(BasicError::InvalidAmount));
                }
                base_amount.saturating_mul(*bps as i128) / 10_000
            }
        };
        if addon < 0 {
            addon = 0;
        }
        if max_addon_amount < 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        if addon > max_addon_amount {
            addon = max_addon_amount;
        }
        Ok(addon)
    }

    pub fn set_addon_beneficiary_allowed(
        env: Env,
        admin: Address,
        beneficiary: Address,
        allowed: bool,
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
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AddonBeneficiaryAllowed(beneficiary)),
            &allowed,
        );
        Ok(())
    }

    pub fn set_rounding_addon_config(
        env: Env,
        merchant: Address,
        config: RoundingAddonConfig,
    ) -> Result<(), Error> {
        merchant.require_auth();
        Self::require_merchant_not_paused(&env, &merchant)?;
        if config.max_addon_amount < 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        match config.mode {
            RoundingMode::RoundUpToUnit(u) => {
                if u <= 0 {
                    return Err(Error::Basic(BasicError::InvalidAmount));
                }
            }
            RoundingMode::FixedBps(bps) => {
                if bps > 10_000 {
                    return Err(Error::Basic(BasicError::InvalidAmount));
                }
            }
        }
        if config.enabled && !Self::is_addon_beneficiary_allowed(&env, &config.beneficiary) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::RoundingAddonConfig(merchant)),
            &config,
        );
        Ok(())
    }

    pub fn pay_with_addon(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
        addon_amount: i128,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "pay_with_addon")?;
        customer.require_auth();
        if addon_amount < 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        let cfg =
            Self::addon_config(&env, &merchant).ok_or(Error::Basic(BasicError::InvalidAmount))?;
        if !cfg.enabled {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        if !Self::is_addon_beneficiary_allowed(&env, &cfg.beneficiary) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let expected = Self::compute_addon_amount(amount, &cfg.mode, cfg.max_addon_amount)?;
        if addon_amount != expected {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let payment_id = Self::do_create_payment(
            &env,
            customer.clone(),
            merchant.clone(),
            amount,
            token.clone(),
            currency,
            expiration_duration,
            metadata,
        )?;
        if addon_amount > 0 {
            let token_client = token::Client::new(&env, &token);
            token_client.transfer(&customer, &cfg.beneficiary, &addon_amount);
            PaymentAddonRouted {
                payment_id,
                beneficiary: cfg.beneficiary,
                token,
                addon_amount,
            }
            .publish(&env);
        }
        Ok(payment_id)
    }

    pub(crate) fn do_complete_payment(env: &Env, payment_id: u64) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::PrivatePaymentCommitment(
                payment_id,
            )))
        {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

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
                payment.status = PaymentStatus::Completed;
            }
            PaymentStatus::Completed => {
                return Err(Error::Payment(PaymentError::AlreadyProcessed));
            }
            PaymentStatus::Refunded | PaymentStatus::PartialRefunded => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
            PaymentStatus::Cancelled => {
                return Err(Error::Payment(PaymentError::InvalidStatus));
            }
        }

        // Subtract any loyalty-point discount redeemed against this payment (#490)
        let discount: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Discount(payment_id)))
            .unwrap_or(0);
        let charge_amount = if discount > 0 {
            env.storage()
                .instance()
                .remove(&DataKey::Payment(PaymentKey::Discount(payment_id)));
            let capped_discount = if discount > payment.amount {
                payment.amount
            } else {
                discount
            };
            payment.amount - capped_discount
        } else {
            payment.amount
        };

        Self::decrease_token_liability(env, &payment.token, payment.amount);

        // Deduct platform fee (if configured) and get net amount for merchant
        let (net_amount, fee_amount) = PaymentContract::deduct_fee(
            env,
            payment_id,
            charge_amount,
            payment.merchant.clone(),
            &payment.token,
            &payment.customer,
            payment.currency.clone(),
        );

        // Storefront settlements are held in their own sub-ledger until the
        // parent merchant sweeps them, so the immediate-payout finality hold
        // does not apply (issue #428).
        let storefront_route: Option<StorefrontPaymentRoute> = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::StorefrontPayment(
                payment_id,
            )));

        // Check finality delay config (#219)
        let finality: Option<FinalityConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FinalityConfig));
        if let Some(ref fc) = finality {
            if storefront_route.is_none()
                && fc.active
                && payment.amount >= fc.min_amount_threshold
            {
                // Hold funds — create PendingSettlement instead of transferring
                let release_at = env.ledger().timestamp()
                    + finality::compute_required_finality_delay(env, &payment, fc.delay_seconds);
                let settlement = PendingSettlement {
                    payment_id,
                    merchant: payment.merchant.clone(),
                    amount: net_amount,
                    token: payment.token.clone(),
                    release_at,
                };
                env.storage().instance().set(
                    &DataKey::Payment(PaymentKey::PendingSettlement(payment_id)),
                    &settlement,
                );

                // Track total pending settlement amount per token for sweep validation
                let total_pending: i128 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Payment(PaymentKey::TotalPendingSettlement(
                        payment.token.clone(),
                    )))
                    .unwrap_or(0);
                env.storage().instance().set(
                    &DataKey::Payment(PaymentKey::TotalPendingSettlement(payment.token.clone())),
                    &(total_pending + net_amount),
                );

                let idx: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Merchant(MerchantDataKey::PendingSettlementCount(
                        payment.merchant.clone(),
                    )))
                    .unwrap_or(0);
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::PendingSettlementIndex(
                        payment.merchant.clone(),
                        idx,
                    )),
                    &payment_id,
                );
                env.storage().instance().set(
                    &DataKey::Merchant(MerchantDataKey::PendingSettlementCount(
                        payment.merchant.clone(),
                    )),
                    &(idx + 1),
                );
                env.storage()
                    .instance()
                    .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
                PaymentContract::update_merchant_fee_record_post_completion(
                    env,
                    payment.merchant.clone(),
                    payment.amount,
                    fee_amount,
                );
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
                (PaymentCompleted {
                    payment_id,
                    merchant: payment.merchant.clone(),
                    amount: payment.amount,
                })
                .publish(env);
                return Ok(());
            }
        }

        // Carve out the portion (if any) that an active auto-escrow rule will route
        // to the escrow contract, so the merchant is only paid what remains. The
        // carved-out amount is transferred to escrow later by `trigger_auto_escrow`.
        let escrow_carveout = PaymentContract::get_auto_escrow_carveout(env, &payment);
        let merchant_amount = net_amount - escrow_carveout;

        // Issue #109: Checks-Effects-Interactions (CEI) pattern
        // Effect: Persist payment completion status and fee records before executing external token transfers
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);
        PaymentContract::update_merchant_fee_record_post_completion(
            env,
            payment.merchant.clone(),
            payment.amount,
            fee_amount,
        );

        // Pull merchant proceeds into the contract, then honor payout schedule.
        let token_client = token::Client::new(env, &payment.token);
        let contract_address = env.current_contract_address();

        token_client.transfer_from(
            &contract_address,
            &payment.customer,
            &contract_address,
            &merchant_amount,
        );

        if let Some(ref route) = storefront_route {
            // Credit the isolated (merchant, storefront, token) sub-ledger
            // instead of the parent's flat payout schedule (issue #428).
            let balance_key = DataKey::StorefrontBalance(
                route.parent_merchant.clone(),
                route.storefront_id.clone(),
                payment.token.clone(),
            );
            let balance: i128 = storage::get_storefront_balance(env, &balance_key);
            storage::set_storefront_balance(
                env,
                &balance_key,
                balance.saturating_add(merchant_amount),
            );
            Self::increase_token_liability(env, &payment.token, merchant_amount);
        } else {
            PaymentContract::settle_or_accumulate(
                env,
                payment.merchant.clone(),
                payment.token.clone(),
                merchant_amount,
            )?;
        }

        // Forwarding only applies when funds were paid out immediately.
        let payout_deferred = storefront_route.is_some() || env
            .storage()
            .instance()
            .get::<DataKey, PayoutSchedule>(&DataKey::Merchant(MerchantDataKey::PayoutSchedule(
                payment.merchant.clone(),
            )))
            .map(|schedule: PayoutSchedule| {
                schedule.token == payment.token && schedule.frequency != PayoutFrequency::Immediate
            })
            .unwrap_or(false);

        // Check if merchant has an active payment forward config
        if !payout_deferred {
            if let Ok(forward_config) =
                PaymentContract::get_forward_config(env.clone(), payment.merchant.clone())
            {
                if forward_config.active {
                    // Calculate the forward amount based on forward_bps
                    let forward_amount = fixed_math::mul_div_floor_or_panic(
                        env,
                        merchant_amount,
                        forward_config.forward_bps as i128,
                        10000,
                    );

                    // Transfer the forward amount from merchant to forward_to address
                    if forward_amount > 0 {
                        token_client.transfer(
                            &payment.merchant,
                            &forward_config.forward_to,
                            &forward_amount,
                        );

                        (PaymentForwarded {
                            payment_id,
                            merchant: payment.merchant.clone(),
                            forward_to: forward_config.forward_to,
                            forward_amount,
                        })
                        .publish(env);
                    }
                }
            }
        }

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
        m_analytics.total_completed += 1;
        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::Analytics(payment.merchant.clone())),
            &m_analytics,
        );
        (PaymentCompleted {
            payment_id,
            merchant: payment.merchant.clone(),
            amount: payment.amount,
        })
        .publish(env);

        // Accrue loyalty points for completed payments if loyalty is configured.
        PaymentContract::maybe_accrue_loyalty_points(
            &env,
            payment.customer.clone(),
            payment.amount,
        );

        // Accrue fee rebate for merchant if rebate programme is active
        PaymentContract::maybe_accrue_fee_rebate(
            env,
            payment.merchant.clone(),
            payment.amount,
            fee_amount,
        );

        // Attempt to trigger auto-escrow if a rule exists
        // Ignore errors - if there's no rule, payment is below minimum, or already triggered,
        // we just skip the auto-escrow (the payment completion still succeeds)
        let _ = PaymentContract::trigger_auto_escrow(env, payment_id);
        let now = env.ledger().timestamp();
        PaymentContract::update_merchant_bucket(env, payment.merchant.clone(), now, 0, 0, 0, 0);
        PaymentContract::update_platform_daily_bucket(env, now, 0, 0, 0);

        Ok(())
    }

    /// Configures the loyalty points program settings.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing this change (must be in the multisig admin list)
    /// * `config` - The loyalty configuration including points per unit, redemption rate,
    ///   and expiry duration
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the config values
    /// are invalid (zero points_per_unit or zero expiry_seconds), or the contract is paused.
    pub fn configure_loyalty(env: Env, admin: Address, config: LoyaltyConfig) -> Result<(), Error> {
        Self::require_not_paused(&env, "configure_loyalty")?;
        admin.require_auth();

        let multisig_config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !multisig_config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if config.points_per_unit == 0 || config.expiry_seconds == 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::LoyaltyConfig), &config);
        Ok(())
    }

    /// Returns the loyalty points balance for a customer.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query
    ///
    /// # Returns
    /// `Some(CustomerLoyaltyBalance)` if the customer has a loyalty balance, or `None` otherwise.
    pub fn get_loyalty_balance(env: Env, customer: Address) -> Option<CustomerLoyaltyBalance> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::CustomerLoyaltyBalance(
                customer,
            )))
    }

    /// Redeems loyalty points as a discount on a specific payment.
    ///
    /// # Arguments
    /// * `customer` - The customer redeeming points (must authorize)
    /// * `points` - The number of loyalty points to redeem
    /// * `payment_id` - The payment to apply the discount to
    ///
    /// # Returns
    /// `Ok(discount_amount)` on success, where `discount_amount` is the token amount
    /// to deduct from the payment (capped at 50% of the payment amount), or an error
    /// if loyalty is not configured, points are insufficient or expired, the payment is
    /// not found, or the caller is not the payment's customer.
    pub fn redeem_points(
        env: Env,
        customer: Address,
        points: u64,
        payment_id: u64,
    ) -> Result<i128, Error> {
        Self::require_not_paused(&env, "redeem_points")?;
        customer.require_auth();

        let config: LoyaltyConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::LoyaltyConfig))
            .ok_or(Error::Feature(FeatureError::LoyaltyNotConfigured))?;
        if !config.active {
            return Err(Error::Feature(FeatureError::LoyaltyNotConfigured));
        }

        let mut balance: CustomerLoyaltyBalance = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::CustomerLoyaltyBalance(
                customer.clone(),
            )))
            .ok_or(Error::Feature(FeatureError::InsufficientPoints))?;

        let now = env.ledger().timestamp();
        if balance.expires_at != 0 && now > balance.expires_at {
            return Err(Error::Feature(FeatureError::PointsExpired));
        }

        if balance.points < points {
            return Err(Error::Feature(FeatureError::InsufficientPoints));
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Payment(PaymentKey::Data(payment_id)))
        {
            return Err(Error::Payment(PaymentError::NotFound));
        }
        let payment = PaymentContract::get_payment(&env, payment_id);
        if payment.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let existing_discount: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::Discount(payment_id)))
            .unwrap_or(0);

        let max_discount = payment.amount / 2;
        if existing_discount >= max_discount {
            return Err(Error::Feature(FeatureError::InsufficientPoints));
        }

        let mut discount = (points as i128) * (config.redemption_rate as i128);
        let remaining_capacity = max_discount - existing_discount;
        if discount > remaining_capacity {
            discount = remaining_capacity;
        }
        if discount <= 0 {
            return Err(Error::Feature(FeatureError::InsufficientPoints));
        }

        balance.points -= points;
        balance.last_updated = now;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::CustomerLoyaltyBalance(customer.clone())),
            &balance,
        );

        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::Discount(payment_id)),
            &(existing_discount + discount),
        );

        Ok(discount)
    }

    pub(crate) fn get_loyalty_config(env: &Env) -> Option<LoyaltyConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::LoyaltyConfig))
    }

    pub(crate) fn maybe_accrue_loyalty_points(env: &Env, customer: Address, amount: i128) {
        if amount <= 0 {
            return;
        }
        let config = match PaymentContract::get_loyalty_config(env) {
            Some(c) if c.active && c.points_per_unit > 0 => c,
            _ => return,
        };

        let points = (amount / i128::from(config.points_per_unit)) as u64;
        if points == 0 {
            return;
        }

        let now = env.ledger().timestamp();
        let mut balance: CustomerLoyaltyBalance = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::CustomerLoyaltyBalance(
                customer.clone(),
            )))
            .unwrap_or(CustomerLoyaltyBalance {
                customer: customer.clone(),
                points: 0,
                last_updated: 0,
                expires_at: 0,
            });

        if balance.expires_at != 0 && now > balance.expires_at {
            balance.points = points;
        } else {
            balance.points = balance.points.saturating_add(points);
        }
        balance.last_updated = now;
        balance.expires_at = now + config.expiry_seconds;

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::CustomerLoyaltyBalance(customer)),
            &balance,
        );
    }

    /// Pays an installment toward a pending payment.
    ///
    /// # Arguments
    /// * `customer` - The customer making the installment payment (must authorize)
    /// * `payment_id` - The ID of the payment to pay toward
    /// * `amount` - The installment amount in base token units
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the amount is non-positive, the payment is expired
    /// or not in Pending status, the installment exceeds the outstanding balance, or the
    /// contract is paused. Automatically finalizes the payment if fully paid.
    pub fn pay_installment(
        env: Env,
        customer: Address,
        payment_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "pay_installment")?;
        customer.require_auth();

        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut payment = PaymentContract::get_payment(&env, payment_id);

        // Check if payment is expired
        if PaymentContract::is_payment_expired(&env, payment_id) {
            return Err(Error::Payment(PaymentError::Expired));
        }

        // Only allow installments on Pending payments
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        // Get current outstanding balance
        let outstanding_balance = PaymentContract::get_outstanding_balance(env.clone(), payment_id);

        if outstanding_balance <= 0 {
            return Err(Error::Payment(PaymentError::AlreadyFullyPaid));
        }

        if amount > outstanding_balance {
            return Err(Error::Payment(PaymentError::InstallmentExceedsRemaining));
        }

        // Get current installment counter
        let installment_counter: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0);
        let new_installment_number = installment_counter + 1;

        // Transfer tokens from customer to contract
        let token_client = token::Client::new(&env, &payment.token);
        token_client.transfer(&customer, &env.current_contract_address(), &amount);

        // Create partial payment record
        let remaining = outstanding_balance - amount;
        let partial_payment = PartialPaymentRecord {
            payment_id,
            installment_number: new_installment_number,
            amount_paid: amount,
            total_amount: payment.amount,
            remaining,
            paid_at: env.ledger().timestamp(),
            payer: customer.clone(),
        };

        // Store partial payment record
        env.storage().instance().set(
            &DataKey::State(StateDataKey::PartialPaymentRecord(
                payment_id,
                new_installment_number,
            )),
            &partial_payment,
        );

        // Update installment counter
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::PartialPaymentCounter(payment_id)),
            &new_installment_number,
        );

        // Update outstanding balance
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::OutstandingBalance(payment_id)),
            &remaining,
        );

        // Emit installment paid event
        (InstallmentPaid {
            payment_id,
            installment_number: new_installment_number,
            amount,
            remaining,
            payer: customer,
            paid_at: partial_payment.paid_at,
        })
        .publish(&env);

        // Check if payment is now fully paid
        if remaining == 0 {
            PaymentContract::finalize_installment_payment(env.clone(), payment_id)?;
        }

        Ok(())
    }

    /// Returns a paginated list of the full installment payment history for a
    /// given payment.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to retrieve installment history for
    /// * `limit` - Maximum number of installments to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`)
    /// * `offset` - Number of installments to skip for pagination
    ///
    /// # Returns
    /// A `Vec<PartialPaymentRecord>` with at most `limit` installment records.
    pub fn get_installment_history(
        env: Env,
        payment_id: u64,
        limit: u64,
        offset: u64,
    ) -> Vec<PartialPaymentRecord> {
        let installment_counter: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0);

        let mut history = Vec::new(&env);
        if limit == 0 {
            return history;
        }

        let total: u64 = installment_counter as u64;
        let mut collected = 0u64;
        let mut skipped = 0u64;
        let mut index = total;
        // Newest-first, mirroring the other history queries.
        while index > 0 && collected < Self::clamp_page_size(limit) {
            index -= 1;
            if skipped < offset {
                skipped += 1;
                continue;
            }
            if let Some(record) =
                env.storage()
                    .instance()
                    .get(&DataKey::State(StateDataKey::PartialPaymentRecord(
                        payment_id,
                        (index + 1) as u32,
                    )))
            {
                history.push_back(record);
                collected += 1;
            }
        }
        history
    }

    /// Returns the number of installments recorded for a payment.
    ///
    /// Use this with [`Self::get_installment_history`] to page through the full
    /// list.
    pub fn get_installment_count(env: Env, payment_id: u64) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0)
    }

    /// Returns the outstanding balance remaining on a payment.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to check
    ///
    /// # Returns
    /// The remaining amount in base token units. Returns the full payment amount if no
    /// partial payments have been made.
    pub fn get_outstanding_balance(env: Env, payment_id: u64) -> i128 {
        // First check if we have an outstanding balance stored
        if let Some(balance) =
            env.storage()
                .instance()
                .get(&DataKey::Payment(PaymentKey::OutstandingBalance(
                    payment_id,
                )))
        {
            return balance;
        }

        // If not, calculate from payment amount and partial payments
        let payment = PaymentContract::get_payment(&env, payment_id);
        let installment_counter: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0);

        let mut total_paid = 0i128;
        for i in 1..=installment_counter {
            if let Some(record) = env
                .storage()
                .instance()
                .get::<DataKey, PartialPaymentRecord>(&DataKey::State(
                    StateDataKey::PartialPaymentRecord(payment_id, i),
                ))
            {
                total_paid += record.amount_paid;
            }
        }

        let outstanding = payment.amount - total_paid;

        // Cache the calculated balance
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::OutstandingBalance(payment_id)),
            &outstanding,
        );

        outstanding
    }

    /// Finalizes a payment that has been fully paid through installments.
    ///
    /// # Arguments
    /// * `payment_id` - The ID of the payment to finalize
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the payment is not in Pending status or
    /// the outstanding balance is not zero.
    pub fn finalize_installment_payment(env: Env, payment_id: u64) -> Result<(), Error> {
        let mut payment = PaymentContract::get_payment(&env, payment_id);

        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let outstanding_balance = PaymentContract::get_outstanding_balance(env.clone(), payment_id);
        if outstanding_balance != 0 {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        // Get installment counter for event
        let installment_counter: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PartialPaymentCounter(
                payment_id,
            )))
            .unwrap_or(0);

        // Update payment status to Completed
        payment.status = PaymentStatus::Completed;
        env.storage()
            .instance()
            .set(&DataKey::Payment(PaymentKey::Data(payment_id)), &payment);

        // Transfer or accumulate all collected funds to merchant
        Self::settle_or_accumulate(
            &env,
            payment.merchant.clone(),
            payment.token.clone(),
            payment.amount,
        )?;

        // Emit payment fully paid event
        (PaymentFullyPaid {
            payment_id,
            total_installments: installment_counter,
            completed_at: env.ledger().timestamp(),
        })
        .publish(&env);

        // Also emit standard payment completed event for compatibility
        (PaymentCompleted {
            payment_id,
            merchant: payment.merchant,
            amount: payment.amount,
        })
        .publish(&env);

        Ok(())
    }

    /// Refunds a pending payment in full, returning funds to the customer.
    ///
    /// # Arguments
    /// * `admin` - The admin authorizing the refund (must be in the multisig admin list)
    /// * `payment_id` - The ID of the payment to refund
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the admin is unauthorized, the payment is not
    /// found, is expired, is not in Pending status, or the contract is paused.
    pub fn refund_payment(env: Env, admin: Address, payment_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "refund_payment")?;
        admin.require_auth();

        // Verify caller is in the multisig admin list
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MultiSigConfig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        PaymentContract::do_refund_payment(&env, payment_id)
    }
}
