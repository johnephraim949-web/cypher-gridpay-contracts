//! RefundContract entry points and helpers, part 4 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    pub(crate) fn validate_against_policy(
        env: &Env,
        merchant: &Address,
        customer: &Address,
        amount: i128,
        original_amount: i128,
        payment_created_at: u64,
        payment_id: u64,
    ) -> Result<(), Error> {
        let policy: RefundPolicy = Self::get_effective_refund_policy(env.clone(), merchant.clone())
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        if !policy.active {
            return Err(Error::Core(CoreError::PolicyInactive));
        }

        let current_time = env.ledger().timestamp();
        let elapsed_seconds = current_time.saturating_sub(payment_created_at);
        let days_since_purchase = elapsed_seconds / (24 * 60 * 60);
        let elapsed_seconds_total = elapsed_seconds;

        // Enforce the category-specific (or policy-default) refund window first.
        // get_effective_window returns seconds; if elapsed time exceeds it the
        // refund is outside the allowed window regardless of tier settings.
        // Statutory jurisdiction floor (#552): the enforceable window and
        // percentage are max(merchant_policy, jurisdiction_floor).
        let jurisdiction_floor = cooldown_registry::floor_for_merchant(env, merchant);
        if payment_id > 0 {
            let effective_window_seconds =
                Self::get_effective_window(env.clone(), merchant.clone(), payment_id);
            let floor_window = jurisdiction_floor
                .as_ref()
                .map(|floor| floor.min_refund_window_seconds)
                .unwrap_or(0);
            if elapsed_seconds_total > effective_window_seconds.max(floor_window) {
                return Err(Error::Core(CoreError::RefundWindowExpired));
            }
        }

        let mut allowed_bps = 0;
        let mut found_tier = false;
        for tier in policy.tiers.iter() {
            if days_since_purchase <= tier.days_from_purchase {
                allowed_bps = tier.max_refund_bps;
                found_tier = true;
                break;
            }
        }

        if !found_tier {
            // Inside the statutory window the floor itself supplies the
            // allowed percentage even if every merchant tier has lapsed.
            match &jurisdiction_floor {
                Some(floor) if elapsed_seconds_total <= floor.min_refund_window_seconds => {
                    allowed_bps = floor.min_refund_percentage_bps;
                }
                _ => return Err(Error::Core(CoreError::RefundWindowExpired)),
            }
        }

        // Issue #370: Override allowed_bps with customer tier policy if set
        let tier_id_opt: Option<u32> = env
            .storage()
            .instance()
            .get(&DataKey::CustomerTier(customer.clone()));

        if let Some(tier_id) = tier_id_opt {
            let tier_cap_opt: Option<RefundCap> = env
                .storage()
                .instance()
                .get(&DataKey::CustomerTierPolicy(merchant.clone(), tier_id));
            match tier_cap_opt {
                Some(cap) => {
                    allowed_bps = cap.max_refund_bps;
                }
                None => {
                    let strict: bool = env
                        .storage()
                        .instance()
                        .get(&DataKey::StrictTierPolicy(merchant.clone()))
                        .unwrap_or(false);
                    if strict {
                        return Err(Error::Ext(ExtError::TierPolicyNotFound));
                    }
                }
            }
        }

        // The statutory percentage is a floor, not a cap: customer-tier caps
        // and merchant tiers cannot push the allowed percentage below it
        // inside the statutory window.
        if let Some(floor) = &jurisdiction_floor {
            if elapsed_seconds_total <= floor.min_refund_window_seconds {
                allowed_bps = allowed_bps.max(floor.min_refund_percentage_bps);
            }
        }

        // Check refund percentage using overflow-safe math
        let refund_percentage_bps = amount
            .checked_mul(10000)
            .unwrap_or(i128::MAX)
            .checked_div(original_amount)
            .unwrap_or(u32::MAX as i128) as u32;

        if refund_percentage_bps > allowed_bps {
            return Err(Error::Core(CoreError::RefundExceedsPolicy));
        }

        Ok(())
    }

    pub(crate) fn add_to_status_index(env: &Env, status: RefundStatus, refund_id: u64) {
        // Issue #243: every finalized refund is committed to the archived-record
        // Merkle accumulator as the SHA-256 of its XDR.
        if matches!(
            status,
            RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee | RefundStatus::Rejected | RefundStatus::PermanentlyDenied
        ) {
            if let Some(refund) = env
                .storage()
                .instance()
                .get::<_, Refund>(&DataKey::Refund(refund_id))
            {
                storage::append_archived_leaf(env, storage::archived_record_leaf(env, &refund));
            }
        }

        let count = Self::get_refund_count_by_status(env, status.clone());
        env.storage()
            .instance()
            .set(&DataKey::RefundsByStatus(status.clone(), count), &refund_id);
        env.storage()
            .instance()
            .set(&DataKey::RefundStatusCount(status.clone()), &(count + 1));
        env.storage()
            .instance()
            .set(&DataKey::RefundStatusIndex(refund_id), &count);
    }

    pub(crate) fn remove_from_status_index(
        env: &Env,
        status: RefundStatus,
        refund_id: u64,
    ) -> Result<(), Error> {
        let count = Self::get_refund_count_by_status(env, status.clone());
        if count == 0 {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        let index: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundStatusIndex(refund_id))
            .ok_or(Error::Core(CoreError::InvalidStatus))?;
        let last_index = count - 1;

        if index != last_index {
            let last_refund_id: u64 = env
                .storage()
                .instance()
                .get(&DataKey::RefundsByStatus(status.clone(), last_index))
                .ok_or(Error::Core(CoreError::InvalidStatus))?;
            env.storage().instance().set(
                &DataKey::RefundsByStatus(status.clone(), index),
                &last_refund_id,
            );
            env.storage()
                .instance()
                .set(&DataKey::RefundStatusIndex(last_refund_id), &index);
        }

        env.storage()
            .instance()
            .remove(&DataKey::RefundsByStatus(status.clone(), last_index));
        env.storage()
            .instance()
            .remove(&DataKey::RefundStatusIndex(refund_id));
        env.storage()
            .instance()
            .set(&DataKey::RefundStatusCount(status), &last_index);

        Ok(())
    }

    // ── Issue #135: Batch refund processing ──────────────────────────────────

    pub(crate) const DEFAULT_BATCH_LIMIT: u32 = 20;

    /// Get the maximum number of refunds that can be processed in a single batch operation.
    ///
    /// # Returns
    /// The batch refund limit. Defaults to 20 if not configured.
    pub fn get_batch_refund_limit(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::BatchRefundLimit)
            .unwrap_or(Self::DEFAULT_BATCH_LIMIT)
    }

    /// Set the maximum number of refunds allowed per batch operation.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the limit.
    /// * `limit` - The maximum batch size.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_batch_refund_limit(env: Env, admin: Address, limit: u32) -> Result<(), Error> {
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
            .set(&DataKey::BatchRefundLimit, &limit);
        Ok(())
    }

    /// Approve multiple refunds in a single batch operation.
    ///
    /// Per-item failures are isolated; valid items are processed and invalid items
    /// return an error entry in the results vector without blocking other items.
    /// The entire batch is rejected if the count exceeds the configured batch limit.
    ///
    /// # Arguments
    /// * `admin` - The contract admin approving the refunds.
    /// * `refund_ids` - A vector of refund IDs to approve.
    ///
    /// # Returns
    /// A vector of `BatchRefundResult` entries indicating success or failure for each refund.
    pub fn approve_refund_batch(
        env: Env,
        admin: Address,
        refund_ids: Vec<u64>,
    ) -> Vec<BatchRefundResult> {
        admin.require_auth();
        let limit = Self::get_batch_refund_limit(env.clone());
        if refund_ids.len() > limit {
            // Batch-level validation failure: reject the entire batch without processing.
            let mut results = Vec::new(&env);
            results.push_back(BatchRefundResult {
                refund_id: 0,
                success: false,
                error_code: Error::Core(CoreError::BatchRefundTooLarge).to_u32(),
                amount_refunded: 0,
            });
            return results;
        }

        // Per-item failures are isolated; valid items are processed and invalid items
        // return an error entry in the results vector without blocking other items.
        let mut results = Vec::new(&env);
        for refund_id in refund_ids.iter() {
            let result = Self::approve_refund_internal(&env, admin.clone(), refund_id);
            match result {
                Ok(()) => {
                    let amount = env
                        .storage()
                        .instance()
                        .get::<DataKey, Refund>(&DataKey::Refund(refund_id))
                        .map(|r| r.amount)
                        .unwrap_or(0);
                    results.push_back(BatchRefundResult {
                        refund_id,
                        success: true,
                        error_code: 0,
                        amount_refunded: amount,
                    });
                }
                Err(e) => {
                    results.push_back(BatchRefundResult {
                        refund_id,
                        success: false,
                        error_code: e.to_u32(),
                        amount_refunded: 0,
                    });
                }
            }
        }
        results
    }

    /// Process (finalize) multiple approved refunds in a single batch operation.
    ///
    /// Per-item failures are isolated; valid items are processed and invalid items
    /// return an error entry in the results vector without blocking other items.
    /// The entire batch is rejected if the count exceeds the configured batch limit.
    ///
    /// # Arguments
    /// * `admin` - The contract admin processing the refunds.
    /// * `refund_ids` - A vector of refund IDs to process.
    ///
    /// # Returns
    /// A vector of `BatchRefundResult` entries indicating success or failure for each refund.
    pub fn process_refund_batch(
        env: Env,
        admin: Address,
        refund_ids: Vec<u64>,
    ) -> Vec<BatchRefundResult> {
        admin.require_auth();
        let limit = Self::get_batch_refund_limit(env.clone());
        if refund_ids.len() > limit {
            // Batch-level validation failure: reject the entire batch without processing.
            let mut results = Vec::new(&env);
            results.push_back(BatchRefundResult {
                refund_id: 0,
                success: false,
                error_code: Error::Core(CoreError::BatchRefundTooLarge).to_u32(),
                amount_refunded: 0,
            });
            return results;
        }

        // Per-item failures are isolated; valid items are processed and invalid items
        // return an error entry in the results vector without blocking other items.
        let mut results = Vec::new(&env);
        for refund_id in refund_ids.iter() {
            let amount = env
                .storage()
                .instance()
                .get::<DataKey, Refund>(&DataKey::Refund(refund_id))
                .map(|r| r.amount)
                .unwrap_or(0);
            let result = Self::process_refund_internal(&env, admin.clone(), refund_id);
            match result {
                Ok(()) => {
                    results.push_back(BatchRefundResult {
                        refund_id,
                        success: true,
                        error_code: 0,
                        amount_refunded: amount,
                    });
                }
                Err(e) => {
                    results.push_back(BatchRefundResult {
                        refund_id,
                        success: false,
                        error_code: e.to_u32(),
                        amount_refunded: 0,
                    });
                }
            }
        }
        results
    }

    /// Process up to `MAX_BATCH_PROCESS_REFUNDS` approved refunds, grouped by
    /// (merchant, token), with a liquidity check before any transfer.
    ///
    /// Refunds pay out of this contract's balance of each token. Before
    /// anything moves, the amounts are summed per token and compared with
    /// that balance (the gross amount, so fees only add headroom).
    ///
    /// * `atomic == true`: all or nothing. Any invalid item or a shortfall in
    ///   any token returns an error, and the whole call is rolled back.
    /// * `atomic == false`: items are paid in priority order. `Unauthorized`
    ///   and `DuplicateCharge` go first, then `ProductDefect`, `NonDelivery`
    ///   and `Other`, then `CustomerRequest`; ties keep input order. An item
    ///   that no longer fits the remaining balance of its token fails with
    ///   `InsufficientBatchLiquidity` while later, smaller ones may still fit.
    ///
    /// The payment contract (if configured) gets one coalesced
    /// `record_refund_batch(Vec<RefundSyncEntry>)` call for the whole batch
    /// instead of one per refund. The call is best effort: its outcome is
    /// reported in the `RefundBatchProcessed` event and never undoes payouts.
    ///
    /// Results come back in input order.
    ///
    /// # Errors
    /// `Unauthorized` (not the admin), `BatchRefundTooLarge`,
    /// `DuplicateBatchEntry`; in atomic mode also the first item's error or
    /// `InsufficientBatchLiquidity`.
    pub fn batch_process_refunds(
        env: Env,
        admin: Address,
        refund_ids: Vec<u64>,
        atomic: bool,
    ) -> Result<Vec<BatchRefundResult>, Error> {
        Self::require_not_paused(&env, "batch_process_refunds")?;
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let len = refund_ids.len();
        if len > MAX_BATCH_PROCESS_REFUNDS {
            return Err(Error::Core(CoreError::BatchRefundTooLarge));
        }
        for i in 1..len {
            let id = refund_ids.get_unchecked(i);
            for j in 0..i {
                if refund_ids.get_unchecked(j) == id {
                    return Err(Error::Ext(ExtError::DuplicateBatchEntry));
                }
            }
        }

        let failure = |refund_id: u64, e: Error| BatchRefundResult {
            refund_id,
            success: false,
            error_code: e.to_u32(),
            amount_refunded: 0,
        };

        // Load and pre-validate; results start as failures and are
        // overwritten on success.
        let mut results: Vec<BatchRefundResult> = Vec::new(&env);
        let mut eligible: Vec<(u32, u32)> = Vec::new(&env); // (priority, position)
        let mut required: Map<Address, i128> = Map::new(&env);
        let mut refunds: Map<u32, Refund> = Map::new(&env);
        for pos in 0..len {
            let refund_id = refund_ids.get_unchecked(pos);
            let loaded = env
                .storage()
                .instance()
                .get::<_, Refund>(&DataKey::Refund(refund_id))
                .ok_or(Error::Core(CoreError::RefundNotFound))
                .and_then(|r| {
                    if r.status == RefundStatus::Approved {
                        Ok(r)
                    } else {
                        Err(Error::Core(CoreError::InvalidStatus))
                    }
                });
            match loaded {
                Ok(refund) => {
                    let total = required.get(refund.token.clone()).unwrap_or(0);
                    required.set(refund.token.clone(), total.saturating_add(refund.amount));
                    eligible.push_back((Self::batch_priority(&refund.reason_code), pos));
                    refunds.set(pos, refund);
                    results.push_back(failure(refund_id, Error::Core(CoreError::InvalidStatus)));
                }
                Err(e) if atomic => return Err(e),
                Err(e) => results.push_back(failure(refund_id, e)),
            }
        }

        // Liquidity available per token, read once.
        let this = env.current_contract_address();
        let mut available: Map<Address, i128> = Map::new(&env);
        for (token_addr, needed) in required.iter() {
            let balance = token::Client::new(&env, &token_addr).balance(&this);
            if atomic && balance < needed {
                return Err(Error::Ext(ExtError::InsufficientBatchLiquidity));
            }
            available.set(token_addr, balance);
        }

        // Atomic: input order. Otherwise by priority, then input order
        // (insertion sort, n <= 25).
        if !atomic {
            for i in 1..eligible.len() {
                let mut j = i;
                while j > 0 && eligible.get_unchecked(j - 1) > eligible.get_unchecked(j) {
                    let a = eligible.get_unchecked(j - 1);
                    eligible.set(j - 1, eligible.get_unchecked(j));
                    eligible.set(j, a);
                    j -= 1;
                }
            }
        }

        let mut groups: Map<(Address, Address), (u32, i128)> = Map::new(&env);
        let mut sync: Vec<RefundSyncEntry> = Vec::new(&env);
        let (mut processed_count, mut failed_count) = (0u32, len - eligible.len());
        for (_, pos) in eligible.iter() {
            let refund = refunds.get_unchecked(pos);
            let refund_id = refund_ids.get_unchecked(pos);
            let remaining = available.get(refund.token.clone()).unwrap_or(0);
            let outcome = if refund.amount > remaining {
                Err(Error::Ext(ExtError::InsufficientBatchLiquidity))
            } else {
                Self::process_refund_internal(&env, admin.clone(), refund_id)
            };
            match outcome {
                Ok(()) => {
                    available.set(refund.token.clone(), remaining - refund.amount);
                    let key = (refund.merchant.clone(), refund.token.clone());
                    let (count, total) = groups.get(key.clone()).unwrap_or((0, 0));
                    groups.set(key, (count + 1, total.saturating_add(refund.amount)));
                    sync.push_back(RefundSyncEntry {
                        payment_id: refund.payment_id,
                        refund_id,
                        amount: refund.amount,
                    });
                    results.set(
                        pos,
                        BatchRefundResult {
                            refund_id,
                            success: true,
                            error_code: 0,
                            amount_refunded: refund.amount,
                        },
                    );
                    processed_count += 1;
                }
                Err(e) if atomic => return Err(e),
                Err(e) => {
                    results.set(pos, failure(refund_id, e));
                    failed_count += 1;
                }
            }
        }

        // One coalesced accounting update for the whole batch.
        let payment_contract: Option<Address> =
            env.storage().instance().get(&DataKey::PaymentContractAddress);
        let payment_synced = match payment_contract {
            Some(payment_contract) if !sync.is_empty() => matches!(
                env.try_invoke_contract::<(), soroban_sdk::InvokeError>(
                    &payment_contract,
                    &Symbol::new(&env, "record_refund_batch"),
                    (sync,).into_val(&env),
                ),
                Ok(Ok(()))
            ),
            _ => false,
        };

        let mut group_totals = Vec::new(&env);
        for ((merchant, token_addr), (count, total)) in groups.iter() {
            group_totals.push_back(BatchGroupTotal {
                merchant,
                token: token_addr,
                processed_count: count,
                total_amount: total,
            });
        }
        RefundBatchProcessed {
            atomic,
            processed_count,
            failed_count,
            groups: group_totals,
            payment_synced,
        }
        .publish(&env);

        Ok(results)
    }

    /// Payout priority under partial liquidity (lower goes first).
    pub(crate) fn batch_priority(reason: &RefundReasonCode) -> u32 {
        match reason {
            RefundReasonCode::Unauthorized | RefundReasonCode::DuplicateCharge => 0,
            RefundReasonCode::CustomerRequest => 2,
            _ => 1,
        }
    }

    // ── Issue #143: Cross-contract payment verification ───────────────────────

    /// Set the address of the payment contract used for cross-contract ownership verification.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the address.
    /// * `payment_contract` - The address of the payment contract.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_payment_contract_address(
        env: Env,
        admin: Address,
        payment_contract: Address,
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
            .set(&DataKey::PaymentContractAddress, &payment_contract);
        Ok(())
    }

    /// Get the address of the payment contract used for cross-contract verification.
    ///
    /// # Returns
    /// The payment contract address if configured, `None` otherwise.
    pub fn get_payment_contract_address(env: Env) -> Option<Address> {
        env.storage()
            .instance()
            .get(&DataKey::PaymentContractAddress)
    }

    /// Verify that a customer owns a given payment via a cross-contract call.
    ///
    /// Retained as a boolean convenience wrapper over
    /// [`verify_payment_state`](Self::verify_payment_state) for existing
    /// integrations. Any failure - the payment contract being unset, unreachable,
    /// paused, or reporting a non-`Completed` payment - is reported as `false`,
    /// which is fail-closed. Callers that need to distinguish *why* should use
    /// `verify_payment_state`.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to verify.
    /// * `customer` - The customer address to verify ownership for.
    ///
    /// # Returns
    /// `true` only when the payment contract confirms the payment exists, is
    /// `Completed`, and belongs to `customer`.
    pub fn verify_payment_ownership(env: Env, payment_id: u64, customer: Address) -> bool {
        Self::verify_payment_state(env, payment_id, customer)
            .map(|v| v.refundable)
            .unwrap_or(false)
    }

    /// Verifies payment-contract state before a cross-contract refund (#70).
    ///
    /// Calls `get_payment_verification` on the configured payment contract and
    /// reports each precondition separately, so a caller can tell "the payment
    /// contract could not be reached" apart from "the payment is not complete".
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to verify.
    /// * `customer` - The customer the refund would be paid to.
    ///
    /// # Returns
    /// `Ok(PaymentStateVerification)` when the payment contract answered (or is
    /// simply not configured, in which case `payment_contract_configured` is
    /// `false` and verification is skipped for backward compatibility).
    ///
    /// # Errors
    /// Returns `PaymentContractCallFailed` when the cross-contract invocation
    /// itself failed - the address is not a contract, the function is missing, or
    /// the call reverted. This is distinct from a successful `false` answer: a
    /// failed call means the refund contract could not establish payment state,
    /// and it must fail safely rather than assume the worst.
    pub fn verify_payment_state(
        env: Env,
        payment_id: u64,
        customer: Address,
    ) -> Result<PaymentStateVerification, Error> {
        let payment_contract: Option<Address> = env
            .storage()
            .instance()
            .get(&DataKey::PaymentContractAddress);

        let payment_contract = match payment_contract {
            // Backward compatible: with no payment contract configured there is
            // nothing to verify against.
            None => {
                return Ok(PaymentStateVerification {
                    payment_contract_configured: false,
                    payment_contract_reachable: false,
                    payment_contract_available: false,
                    payment_exists: false,
                    payment_completed: false,
                    owned_by_customer: false,
                    refundable: false,
                });
            }
            Some(addr) => addr,
        };

        let func = Symbol::new(&env, "get_payment_verification");
        let args = (payment_id, customer).into_val(&env);
        let raw = env
            .try_invoke_contract::<PaymentContractVerification, soroban_sdk::InvokeError>(
                &payment_contract,
                &func,
                args,
            )
            .map_err(|_| Error::Ext(ExtError::PaymentContractCallFailed))?;

        let verification: PaymentContractVerification =
            raw.map_err(|_| Error::Ext(ExtError::PaymentContractCallFailed))?;

        let refundable = verification.payment_contract_available
            && verification.exists
            && verification.is_completed
            && verification.owned_by_customer;

        Ok(PaymentStateVerification {
            payment_contract_configured: true,
            payment_contract_reachable: true,
            payment_contract_available: verification.payment_contract_available,
            payment_exists: verification.exists,
            payment_completed: verification.is_completed,
            owned_by_customer: verification.owned_by_customer,
            refundable,
        })
    }

    /// Internal gate used before a refund is recorded or paid out (#70).
    ///
    /// Fails with a specific error for each broken precondition so merchants get
    /// an actionable code instead of a generic mismatch:
    /// - the payment contract could not be reached -> `PaymentContractCallFailed`
    /// - the payment contract is paused -> `PaymentContractUnavailable`
    /// - no such payment -> `InvalidPaymentId`
    /// - status is not `Completed` (or already refunded) -> `PaymentNotCompleted`
    /// - the payment belongs to someone else -> `PaymentOwnershipMismatch`
    ///
    /// `allow_refunded` is `true` on the payout path: once a payment has been
    /// (partially) refunded its status legitimately leaves `Completed`, and
    /// `can_refund_payment` already bounds the remaining amount.
    pub(crate) fn require_payment_state(
        env: &Env,
        payment_id: u64,
        customer: &Address,
        allow_refunded: bool,
    ) -> Result<(), Error> {
        let verification = Self::verify_payment_state(env.clone(), payment_id, customer.clone())?;
        if !verification.payment_contract_configured {
            return Ok(());
        }
        if !verification.payment_contract_reachable {
            return Err(Error::Ext(ExtError::PaymentContractCallFailed));
        }
        if !verification.payment_contract_available {
            return Err(Error::Ext(ExtError::PaymentContractUnavailable));
        }
        if !verification.payment_exists {
            return Err(Error::Core(CoreError::InvalidPaymentId));
        }
        if !verification.owned_by_customer {
            return Err(Error::Core(CoreError::PaymentOwnershipMismatch));
        }
        // Issue #70: a refund may only be recorded against a settled payment. On
        // the payout path an already-refunded payment is acceptable, because
        // issuing the refund is what moved it out of `Completed`.
        if !verification.payment_completed && !allow_refunded {
            return Err(Error::Ext(ExtError::PaymentNotCompleted));
        }
        Ok(())
    }

    /// Reject a new refund request if the payment already has an active one.
    ///
    /// Active means still unresolved: `Requested` (and not TTL-expired),
    /// `Approved` (awaiting payout), or `PendingAppeal`. Sequential partial
    /// refunds remain possible once earlier ones are processed or rejected.
    pub(crate) fn ensure_no_active_refund_for_payment(env: &Env, payment_id: u64) -> Result<(), Error> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundCount(payment_id))
            .unwrap_or(0);
        let now = env.ledger().timestamp();
        for i in 0..count {
            let refund_id: u64 = match env
                .storage()
                .instance()
                .get(&DataKey::PaymentRefunds(payment_id, i))
            {
                Some(id) => id,
                None => continue,
            };
            let refund: Refund = match env.storage().instance().get(&DataKey::Refund(refund_id)) {
                Some(r) => r,
                None => continue,
            };
            let active = match refund.status {
                RefundStatus::Requested => refund.expires_at.is_none_or(|exp| now < exp),
                RefundStatus::Approved
                | RefundStatus::PendingAppeal
                | RefundStatus::EscalatedToSupremeCouncil => true,
                RefundStatus::Rejected
                | RefundStatus::PermanentlyDenied
                | RefundStatus::Processed | RefundStatus::ProcessedViaGuarantee => false,
            };
            if active {
                return Err(Error::Ext(ExtError::ActiveRefundExists));
            }
        }
        Ok(())
    }

    pub(crate) fn create_refund(
        env: Env,
        merchant: Address,
        payment_id: u64,
        customer: Address,
        amount: i128,
        original_payment_amount: i128,
        token: Address,
        reason: String,
        reason_code: RefundReasonCode,
        payment_created_at: u64,
        force_approved: bool,
    ) -> Result<u64, Error> {
        if amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        if amount > original_payment_amount {
            return Err(Error::Core(CoreError::RefundExceedsPayment));
        }

        // Suspended or sanctioned merchants may not issue refunds.
        Self::require_merchant_not_suspended(&env, &merchant)?;

        Self::check_customer_refund_cooldown(&env, &customer)?;

        if payment_id == 0 {
            return Err(Error::Core(CoreError::InvalidPaymentId));
        }

        // Issue #70: verify payment-contract state before recording a refund.
        // Replaces the previous boolean `check_payment_customer` call, which
        // collapsed "contract unreachable", "payment not found", "payment not
        // completed" and "wrong customer" into one indistinguishable `false`.
        // Skipped entirely when no payment contract is configured, preserving
        // the original backward-compatible behaviour.
        Self::require_payment_state(&env, payment_id, &customer, false)?;

        // Bind rate limiting to the payment as well as the customer address:
        // fresh throwaway customer addresses can't open parallel refunds
        // against the same payment.
        Self::ensure_no_active_refund_for_payment(&env, payment_id)?;
        // A recently denied payment can't be re-requested until its cooldown
        // elapses, so a denial can't be answered with immediate re-spam.
        Self::check_payment_rejection_cooldown(&env, payment_id)?;

        // sum(refunds) <= payment amount, counting pending, approved and
        // processed refunds (not just processed ones).
        Self::check_accumulated_refunds(&env, payment_id, amount, original_payment_amount)?;
        Self::check_and_update_circuit_breaker(&env, amount, original_payment_amount)?;
        Self::check_and_update_customer_refund_rate_limit(&env, customer.clone())?;

        // Check payment refund cap
        Self::check_payment_refund_cap(&env, payment_id, amount)?;

        // Check for fraud signals (#137)
        if let Some(fraud_signal) = Self::check_fraud_signals(env.clone(), customer.clone()) {
            if !fraud_signal.reviewed {
                return Err(Error::Ext(ExtError::AddressFlaggedForFraud));
            }
        }

        // Issue #148: Check merchant-level customer eligibility
        let eligibility_rule = Self::check_refund_eligibility_internal(&env, &merchant, &customer);
        if eligibility_rule == EligibilityRule::Block {
            return Err(Error::Ext(ExtError::CustomerBlockedFromRefund));
        }
        // Issue #234: categories such as consumed digital credits only allow
        // refunding the full payment.
        if amount < original_payment_amount {
            if let Some(terms) =
                Self::matching_eligibility_terms(&env, &merchant, &customer, payment_id)
            {
                if !terms.allow_partial_consumption {
                    return Err(Error::Ext(ExtError::PartialRefundNotAllowed));
                }
            }
        }

        if env.storage().instance().has(&DataKey::Admin) {
            Self::validate_against_policy(
                &env,
                &merchant,
                &customer,
                amount,
                original_payment_amount,
                payment_created_at,
                payment_id,
            )?;
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);
        let refund_id = counter + 1;

        // Issue #61: VIP tier customers with a verified, admin-assigned tier that the
        // merchant has flagged as VIP are routed straight to `Approved` for instant
        // refunds, since `validate_against_policy` above already enforced their
        // tier-specific refund cap.
        let is_vip_tier_customer = Self::is_vip_tier_customer(&env, &merchant, &customer);

        // Issue #230: quarantined customers lose every automated path
        // (auto-refund triggers, VIP fast-track, auto-approve threshold) but can
        // still file the request for manual, evidence-backed review.
        let mut profile = Self::get_customer_refund_profile(env.clone(), customer.clone());
        let initial_status = if Self::is_auto_refund_disqualified(&env, &profile) {
            RefundStatus::Requested
        } else if force_approved || is_vip_tier_customer {
            RefundStatus::Approved
        } else {
            let effective_merchant = if let Some(policy) =
                Self::get_effective_refund_policy(env.clone(), merchant.clone())
            {
                policy.merchant
            } else {
                merchant.clone()
            };
            let requires_approval =
                Self::get_requires_admin_approval_inner(&env, &effective_merchant);
            let auto_below = {
                let merchant_threshold =
                    Self::get_auto_approve_below_inner(&env, &effective_merchant);
                let platform_ceiling = Self::get_auto_approve_below_ceiling_inner(&env);
                core::cmp::min(merchant_threshold, platform_ceiling)
            };
            if !requires_approval && amount <= auto_below {
                RefundStatus::Approved
            } else {
                RefundStatus::Requested
            }
        };

        // Refunds that skip the approval step must still consume merchant quota.
        if initial_status == RefundStatus::Approved {
            Self::reserve_merchant_quota(&env, &merchant, amount)?;
        }

        profile.total_refunds_requested += 1;
        if initial_status == RefundStatus::Approved {
            profile.approved_refunds_count += 1;
        }
        let merchant_key = CustomerAbuseKey::RefundedMerchant(customer.clone(), merchant.clone());
        if !env.storage().instance().has(&merchant_key) {
            env.storage().instance().set(&merchant_key, &true);
            profile.distinct_merchants_refunded += 1;
        }
        profile.consecutive_clean_payments = 0;
        Self::save_customer_refund_profile(&env, &customer, profile);

        let ttl_expires_at: Option<u64> = env
            .storage()
            .instance()
            .get::<RefundExtKey, RefundTTLConfig>(&RefundExtKey::RefundTTLConfig)
            .filter(|cfg| cfg.active)
            .map(|cfg| {
                env.ledger()
                    .timestamp()
                    .saturating_add(cfg.default_ttl_seconds)
            });

        let refund = Refund {
            id: refund_id,
            payment_id,
            merchant: merchant.clone(),
            customer: customer.clone(),
            amount,
            original_payment_amount,
            token: token.clone(),
            // Issue #191: record original payment token
            original_token: token.clone(),
            status: initial_status.clone(),
            requested_at: env.ledger().timestamp(),
            reason,
            reason_code: reason_code.clone(),
            // Issue #147: Initialize lifecycle timestamps
            approved_at: if initial_status == RefundStatus::Approved {
                Some(env.ledger().timestamp())
            } else {
                None
            },
            rejected_at: None,
            processed_at: None,
            rejected_by: None,
            appeal_deadline: None,
            // Issue #199: TTL expiry
            expires_at: ttl_expires_at,
            // Issue #3: new refunds start with no escrow lock; set via
            // set_payment_escrow_lock() if upstream funds are still locked.
            escrow_lock_ref: None,
        };

        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        env.storage()
            .instance()
            .set(&DataKey::RefundCounter, &refund_id);
        Self::add_to_status_index(&env, initial_status.clone(), refund_id);
        storage::record_epoch_reason_stats(
            &env,
            &merchant,
            storage::reason_epoch(refund.requested_at),
            &reason_code,
            None,
        );

        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::MerchantRefundCount(merchant.clone()))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::MerchantRefunds(merchant.clone(), merchant_count),
            &refund_id,
        );
        env.storage().instance().set(
            &DataKey::MerchantRefundCount(merchant.clone()),
            &(merchant_count + 1),
        );

        Self::append_customer_refund_history(&env, &customer, refund_id);

        let payment_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundCount(payment_id))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::PaymentRefunds(payment_id, payment_count),
            &refund_id,
        );
        env.storage().instance().set(
            &DataKey::PaymentRefundCount(payment_id),
            &(payment_count + 1),
        );

        // Update payment refund usage for cap tracking
        Self::update_payment_refund_usage(&env, payment_id, amount);

        (RefundRequestedEvent {
            refund_id,
            payment_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token,
            reason_code: refund.reason_code.clone(),
            requested_at: refund.requested_at,
        })
        .publish(&env);

        // Update customer refund cooldown
        Self::update_customer_refund_cooldown(&env, &customer)?;

        // Issue #144: Invoke notification hooks for Requested event
        Self::invoke_hooks(&env, RefundEventType::Requested, refund_id);

        if initial_status == RefundStatus::Approved {
            (AutoApproved { refund_id, amount }).publish(&env);
        }

        Ok(refund_id)
    }

    pub(crate) fn approve_refund_internal(
        env: &Env,
        approved_by: Address,
        refund_id: u64,
    ) -> Result<(), Error> {
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if refund.status != RefundStatus::Requested {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Issue #199: reject if TTL has expired
        if let Some(expires_at) = refund.expires_at {
            if env.ledger().timestamp() >= expires_at {
                return Err(Error::Core(CoreError::RefundWindowExpired));
            }
        }

        // Issue #3: Escrow-lock guard.
        // If the underlying funds are still locked in a settlement tranche or
        // cross-contract escrow, record the escrow ID on the refund so that
        // process_refund_internal can block payout until the lock is released.
        let escrow_lock_ref: Option<u64> = env
            .storage()
            .instance()
            .get(&SystemKey::PaymentEscrowLock(refund.payment_id));

        // Reserve merchant quota at approval time, in the same step that flips
        // the status, so approved-but-unprocessed refunds count against it.
        Self::reserve_merchant_quota(env, &refund.merchant, refund.amount)?;
        if env.storage().instance().has(&DataKey::RefundRma(refund_id)) {
            if let Some(quota) = Self::get_merchant_refund_quota(env, refund.merchant.clone()) {
                let reset_count: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::MerchantQuotaResetCount(refund.merchant.clone()))
                    .unwrap_or(0);
                env.storage().instance().set(
                    &DataKey::RmaQuotaPeriod(refund_id),
                    &(quota.period_start, reset_count),
                );
            }
        }


        Self::remove_from_status_index(env, RefundStatus::Requested, refund_id)?;
        let mut profile = Self::get_customer_refund_profile(env.clone(), refund.customer.clone());
        profile.approved_refunds_count += 1;
        Self::save_customer_refund_profile(env, &refund.customer, profile);
        refund.status = RefundStatus::Approved;
        // Issue #147: Set approved_at timestamp
        refund.approved_at = Some(env.ledger().timestamp());
        refund.escrow_lock_ref = escrow_lock_ref;
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(env, RefundStatus::Approved, refund_id);

        (RefundApprovedEvent {
            refund_id,
            payment_id: refund.payment_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            amount: refund.amount,
            reason_code: refund.reason_code.clone(),
            approved_by,
            approved_at: env.ledger().timestamp(),
        })
        .publish(env);

        // Issue #3: if escrow is still locked, emit the deferred-payout event.
        if let Some(escrow_id) = escrow_lock_ref {
            (EscrowUnlockPending {
                refund_id,
                payment_id: refund.payment_id,
                escrow_id,
                customer: refund.customer.clone(),
                amount: refund.amount,
            })
            .publish(env);
        }

        // Issue #144: Invoke notification hooks
        Self::invoke_hooks(env, RefundEventType::Approved, refund_id);

        Ok(())
    }

    /// The arbitrator registry, kept in persistent shards with only its
    /// length in instance storage; falls back to the legacy instance list on
    /// a contract not yet migrated to schema 3.
    pub(crate) fn load_arbitrators(env: &Env) -> Vec<Address> {
        storage::read_sharded(env, &ArbitrationKey::ArbitratorCount, ArbitrationKey::ArbitratorShard)
            .or_else(|| env.storage().instance().get(&ArbitrationKey::ArbitratorList))
            .unwrap_or_else(|| Vec::new(env))
    }

    /// An arbitrator's reputation record: persistent, one per registered
    /// arbitrator (legacy instance before schema 3).
    pub(crate) fn load_reputation(env: &Env, arbitrator: &Address) -> Option<ArbitratorReputation> {
        let key = ArbitrationKey::ArbitratorReputation(arbitrator.clone());
        storage::get_persistent(env, &key).or_else(|| env.storage().instance().get(&key))
    }

    pub(crate) fn store_reputation(env: &Env, arbitrator: &Address, reputation: &ArbitratorReputation) {
        let key = ArbitrationKey::ArbitratorReputation(arbitrator.clone());
        storage::set_persistent(env, &key, reputation);
        env.storage().instance().remove(&key);
    }

    pub(crate) fn remove_reputation(env: &Env, arbitrator: &Address) {
        let key = ArbitrationKey::ArbitratorReputation(arbitrator.clone());
        env.storage().persistent().remove(&key);
        env.storage().instance().remove(&key);
    }

    pub(crate) fn store_arbitrators(env: &Env, list: &Vec<Address>) {
        storage::write_sharded(
            env,
            &ArbitrationKey::ArbitratorCount,
            ArbitrationKey::ArbitratorShard,
            list,
        );
        env.storage().instance().remove(&ArbitrationKey::ArbitratorList);
    }

    pub(crate) fn load_senior_arbitrators(env: &Env) -> Vec<Address> {
        storage::read_sharded(
            env,
            &ArbitrationKey::SeniorArbitratorCount,
            ArbitrationKey::SeniorArbitratorShard,
        )
        .or_else(|| env.storage().instance().get(&ArbitrationKey::SeniorArbitratorList))
        .unwrap_or_else(|| Vec::new(env))
    }

    pub(crate) fn store_senior_arbitrators(env: &Env, list: &Vec<Address>) {
        storage::write_sharded(
            env,
            &ArbitrationKey::SeniorArbitratorCount,
            ArbitrationKey::SeniorArbitratorShard,
            list,
        );
        env.storage()
            .instance()
            .remove(&ArbitrationKey::SeniorArbitratorList);
    }

    /// A supported refund token's entry (persistent; legacy instance before
    /// schema 3).
    pub(crate) fn load_supported_token(env: &Env, token: &Address) -> Option<SupportedRefundToken> {
        let key = TokenKey::SupportedToken(token.clone());
        storage::get_persistent(env, &key).or_else(|| env.storage().instance().get(&key))
    }

    pub(crate) fn store_supported_token(env: &Env, token: &Address, entry: &SupportedRefundToken) {
        let key = TokenKey::SupportedToken(token.clone());
        storage::set_persistent(env, &key, entry);
        env.storage().instance().remove(&key);
    }

    pub(crate) fn load_token_by_index(env: &Env, index: u64) -> Option<Address> {
        let key = TokenKey::TokenByIndex(index);
        storage::get_persistent(env, &key).or_else(|| env.storage().instance().get(&key))
    }

    pub(crate) fn store_token_by_index(env: &Env, index: u64, token: &Address) {
        let key = TokenKey::TokenByIndex(index);
        storage::set_persistent(env, &key, token);
        env.storage().instance().remove(&key);
    }

    /// v2 -> v3: moves the arbitrator lists and supported-token entries out
    /// of instance storage. Idempotent.
    pub(crate) fn migrate_v2_to_v3(env: &Env) {
        let arbitrators: Option<Vec<Address>> =
            env.storage().instance().get(&ArbitrationKey::ArbitratorList);
        if let Some(list) = arbitrators {
            Self::store_arbitrators(env, &list);
        }
        for arbitrator in Self::load_arbitrators(env).iter() {
            if let Some(reputation) = Self::load_reputation(env, &arbitrator) {
                Self::store_reputation(env, &arbitrator, &reputation);
            }
        }
        let seniors: Option<Vec<Address>> =
            env.storage().instance().get(&ArbitrationKey::SeniorArbitratorList);
        if let Some(list) = seniors {
            Self::store_senior_arbitrators(env, &list);
        }
        let count: u64 = env.storage().instance().get(&TokenKey::TokenCount).unwrap_or(0);
        for index in 0..count {
            if let Some(token) = Self::load_token_by_index(env, index) {
                Self::store_token_by_index(env, index, &token);
                if let Some(entry) = Self::load_supported_token(env, &token) {
                    Self::store_supported_token(env, &token, &entry);
                }
            }
        }
    }

    pub(crate) fn process_refund_internal(
        env: &Env,
        processed_by: Address,
        refund_id: u64,
    ) -> Result<(), Error> {
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        Self::require_rma_delivery(env, refund_id)?;
        Self::require_no_guarantee_payout(env, refund_id)?;

        if refund.status != RefundStatus::Approved {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Issue #3: Escrow-lock guard.
        // Block payout if the upstream settlement escrow has not yet been
        // released.  Admin must call release_escrow_lock(payment_id) once the
        // tranche unlocks before process_refund can proceed.
        if refund.escrow_lock_ref.is_some() {
            return Err(Error::Core(CoreError::EscrowStillLocked));
        }

        // Re-check standing at payout time: a merchant suspended after the
        // refund was requested/approved must not have it paid out, and a
        // restricted one only with the admin's sign-off.
        Self::require_merchant_settleable(env, &refund.merchant, &processed_by)?;

        Self::can_refund_payment(
            env,
            refund.payment_id,
            refund.amount,
            refund.original_payment_amount,
        )?;

        if env.storage().instance().has(&VoucherKey::RefundVoucherIssued(refund_id)) {
            return Err(Error::Core(CoreError::InvalidStatus));
        }
        if !Self::refund_funding_available(env, &refund) {
            return Err(Error::Ext(ExtError::RefundInsolvent));
        }

        // Deduct platform fee from refund amount. Issue #71: `fee` carries the
        // reconciled processing/network breakdown that goes out on the event.
        let fee = Self::deduct_refund_fee(env, refund_id, refund.amount, &refund.token)?;
        // Arbitration awards additionally carry the protocol maintenance fee.
        let net_refund_amount =
            Self::deduct_arbitration_protocol_fee(env, refund_id, fee.net_amount, &refund.token);

        // Issue #234: the restocking fee stays with the merchant.
        let restocking_fee =
            core::cmp::min(Self::restocking_fee(env, &refund), net_refund_amount.max(0));
        let net_refund_amount = net_refund_amount - restocking_fee;
        if restocking_fee > 0 {
            token::Client::new(env, &refund.token).transfer(
                &env.current_contract_address(),
                &refund.merchant,
                &restocking_fee,
            );
        }

        if net_refund_amount > 0 {
            token::Client::new(env, &refund.token).transfer(
                &env.current_contract_address(),
                &refund.customer,
                &net_refund_amount,
            );
        }

        // Merchant quota was already reserved when this refund was approved.

        Self::remove_from_status_index(env, RefundStatus::Approved, refund_id)?;
        refund.status = RefundStatus::Processed;
        // Issue #147: Set processed_at timestamp
        refund.processed_at = Some(env.ledger().timestamp());
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(env, RefundStatus::Processed, refund_id);
        // Issue #4: a successful payout resets the exponential-backoff counter so
        // the customer is not permanently penalised for past frivolous attempts.
        Self::reset_customer_denied_attempts(env, &refund.customer);
        // Issue #382: this refund's requested_at may fall within a previously
        // cached analytics window, so drop that cache entry.
        Self::invalidate_analytics_cache_for(env, refund.requested_at);

        (RefundProcessed {
            refund_id,
            processed_by,
            customer: refund.customer,
            amount: refund.amount,
            // What the customer actually received (after any protocol fee).
            net_amount: net_refund_amount,
            total_fee: fee.total_fee,
            processing_fee: fee.processing_fee,
            network_fee: fee.network_fee,
            fee_bps: fee.fee_bps,
            token: refund.token,
            processed_at: env.ledger().timestamp(),
        })
        .publish(env);

        // Issue #144: Invoke notification hooks
        Self::invoke_hooks(env, RefundEventType::Processed, refund_id);

        Ok(())
    }

    pub(crate) fn get_external_payment(env: &Env, payment_id: u64) -> Result<ExternalPayment, Error> {
        let payment_contract: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentContractAddress)
            .ok_or(Error::Core(CoreError::PaymentContractNotSet))?;
        let args = (payment_id,).into_val(env);
        let func = Symbol::new(env, "get_payment");
        match env.try_invoke_contract::<ExternalPayment, soroban_sdk::InvokeError>(
            &payment_contract,
            &func,
            args,
        ) {
            Ok(Ok(payment)) => Ok(payment),
            _ => Err(Error::Core(CoreError::InvalidPaymentId)),
        }
    }

    /// Debit `amount` from the merchant's refund quota (if one is configured).
    ///
    /// The remaining allowance is checked and the new usage written in one
    /// step, so a sequence of approvals can never collectively exceed `limit`.
    pub(crate) fn reserve_merchant_quota(env: &Env, merchant: &Address, amount: i128) -> Result<(), Error> {
        Self::charge_merchant_quota(env, merchant, amount, true)
    }

    /// Record `amount` against the merchant's quota without enforcing the
    /// limit. Used for adjudicated outcomes (upheld appeals, arbitration),
    /// which must not be blocked by the merchant's own allowance.
    pub(crate) fn record_merchant_quota_usage(
        env: &Env,
        merchant: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        Self::charge_merchant_quota(env, merchant, amount, false)
    }

    pub(crate) fn charge_merchant_quota(
        env: &Env,
        merchant: &Address,
        amount: i128,
        enforce_limit: bool,
    ) -> Result<(), Error> {
        let key = DataKey::MerchantRefundQuota(merchant.clone());
        let mut quota: MerchantRefundQuota = match env.storage().instance().get(&key) {
            Some(quota) => quota,
            None => return Ok(()),
        };

        let now = env.ledger().timestamp();
        // auto-reset if period elapsed
        if now > quota.period_start.saturating_add(quota.period_seconds) {
            quota.used = 0;
            quota.period_start = now;
        }

        let remaining = quota
            .limit
            .checked_sub(quota.used)
            .ok_or(Error::Core(CoreError::InvalidAmount))?;
        if enforce_limit && remaining < amount {
            return Err(Error::Ext(ExtError::MerchantQuotaExceeded));
        }
        quota.used = quota
            .used
            .checked_add(amount)
            .ok_or(Error::Core(CoreError::InvalidAmount))?;
        env.storage().instance().set(&key, &quota);
        Ok(())
    }

    /// Rewrite every stored refund still in the pre-`reason_code` shape,
    /// assigning `RefundReasonCode::Other`.
    ///
    /// # Errors
    /// Returns `SchemaMigrationFailed` if a record matches neither the current
    /// nor the legacy shape.
    pub(crate) fn migrate_legacy_refunds(env: &Env) -> Result<(), Error> {
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);
        for refund_id in 1..=counter {
            Self::migrate_legacy_refund(env, refund_id)?;
        }
        Ok(())
    }

    /// Rewrites one refund stored before `reason_code` existed. Idempotent.
    pub(crate) fn migrate_legacy_refund(env: &Env, refund_id: u64) -> Result<(), Error> {
        let key = DataKey::Refund(refund_id);
        // Read as a raw field map: decoding a legacy record directly as
        // `Refund` traps in the host on the field-count mismatch.
        let fields: Map<Symbol, Val> = match env.storage().instance().get(&key) {
            Some(fields) => fields,
            None => return Ok(()),
        };
        if fields.contains_key(Symbol::new(env, "reason_code")) {
            return Ok(());
        }
        let legacy = LegacyRefundV1::try_from_val(env, &fields.to_val())
            .map_err(|_| Error::Ext(ExtError::SchemaMigrationFailed))?;
        let refund = legacy.into_refund(RefundReasonCode::Other);
        env.storage().instance().set(&key, &refund);
        Ok(())
    }

    /// Count leaf conditions in `condition`, rejecting nesting deeper than
    /// `MAX_TRIGGER_CONDITION_DEPTH`.
    pub(crate) fn count_trigger_conditions(condition: &AutoRefundCondition, depth: u32) -> Result<u32, Error> {
        match condition {
            AutoRefundCondition::All(inner) => {
                if depth >= MAX_TRIGGER_CONDITION_DEPTH || inner.is_empty() {
                    return Err(Error::Ext(ExtError::TooManyTriggerConditions));
                }
                let mut total = 0u32;
                for child in inner.iter() {
                    total =
                        total.saturating_add(Self::count_trigger_conditions(&child, depth + 1)?);
                    if total > MAX_TRIGGER_CONDITIONS {
                        return Err(Error::Ext(ExtError::TooManyTriggerConditions));
                    }
                }
                Ok(total)
            }
            _ => Ok(1),
        }
    }

    pub(crate) fn validate_trigger_condition(condition: &AutoRefundCondition) -> Result<(), Error> {
        if Self::count_trigger_conditions(condition, 0)? > MAX_TRIGGER_CONDITIONS {
            return Err(Error::Ext(ExtError::TooManyTriggerConditions));
        }
        Ok(())
    }

    pub(crate) fn evaluate_auto_refund_condition(
        env: &Env,
        condition: &AutoRefundCondition,
    ) -> Result<bool, Error> {
        match condition {
            AutoRefundCondition::All(inner) => {
                for child in inner.iter() {
                    // Early exit: skip remaining (possibly cross-contract) checks.
                    if !Self::evaluate_auto_refund_condition(env, &child)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            AutoRefundCondition::FulfillmentTimeout(config) => {
                Ok(env.ledger().timestamp() >= config.fulfillment_deadline)
            }
            AutoRefundCondition::ContractStateMatch(config) => {
                let args = (config.key.clone(),).into_val(env);
                let func = Symbol::new(env, "get_contract_state");
                match env.try_invoke_contract::<Bytes, soroban_sdk::InvokeError>(
                    &config.contract,
                    &func,
                    args,
                ) {
                    Ok(Ok(actual)) => Ok(actual == config.expected),
                    _ => Ok(false),
                }
            }
            // Issue #2: SLA breach oracle condition.
            // Calls `oracle_contract.get_sla_metric(metric_key)` which returns
            // an i128 metric in basis-points.  The condition is met (refund
            // fires) when the oracle reports a value strictly below the
            // configured threshold, i.e. the SLA was breached.
            AutoRefundCondition::SlaBreach(config) => {
                let args = (config.metric_key.clone(),).into_val(env);
                let func = Symbol::new(env, "get_sla_metric");
                match env.try_invoke_contract::<i128, soroban_sdk::InvokeError>(
                    &config.oracle_contract,
                    &func,
                    args,
                ) {
                    Ok(Ok(metric_bps)) => Ok(metric_bps < config.sla_threshold_bps),
                    // If the oracle is unreachable, fail safe: do not trigger.
                    _ => Ok(false),
                }
            }
        }
    }

    // ── ANALYTICS FUNCTIONS ────────────────────────────────────────────────

    /// Get overall refund analytics for the contract.
    ///
    /// # Returns
    /// A `RefundAnalytics` struct containing total requests, approvals, rejections,
    /// processed count, total volume, and approval rate in basis points.
    pub fn get_refund_analytics(env: Env) -> RefundAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::RefundAnalyticsKey)
            .unwrap_or(RefundAnalytics {
                total_refunds_requested: 0,
                total_refunds_approved: 0,
                total_refunds_rejected: 0,
                total_refunds_processed: 0,
                total_refund_volume: 0,
                approval_rate_bps: 0,
            })
    }

    // ── PAUSE FUNCTIONS ────────────────────────────────────────────────────

    /// Pause the entire contract, blocking all state-changing refund operations.
    ///
    /// Records the pause event in the history log with a timestamp and reason.
    ///
    /// # Arguments
    /// * `admin` - The contract admin pausing the contract.
    /// * `reason` - A human-readable reason for the pause.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn pause_contract(env: Env, admin: Address, reason: String) -> Result<(), Error> {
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
        let pause_state = if let Some(mut state) = env
            .storage()
            .instance()
            .get::<SystemKey, PauseState>(&SystemKey::PauseStateKey)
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
            .set(&SystemKey::PauseStateKey, &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&SystemKey::PauseHistoryCount)
            .unwrap_or(0);
        let entry = PauseHistory {
            index: history_count,
            function_name: String::from_str(&env, "global"),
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
        (ContractPausedEvent {
            paused_by: admin,
            reason,
            paused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Unpause the contract and resume all refund operations.
    ///
    /// # Arguments
    /// * `admin` - The contract admin unpausing the contract.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn unpause_contract(env: Env, admin: Address) -> Result<(), Error> {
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
            state.globally_paused = false;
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
            function_name: String::from_str(&env, "global"),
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
        (ContractUnpausedEvent {
            unpaused_by: admin,
            unpaused_at: now,
        })
        .publish(&env);
        Ok(())
    }
}
