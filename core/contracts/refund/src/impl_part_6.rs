//! RefundContract entry points and helpers, part 6 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    pub(crate) fn get_merchant_refunds_by_status_internal(
        env: &Env,
        merchant: &Address,
        status: RefundStatus,
        limit: u64,
        offset: u64,
    ) -> Vec<Refund> {
        let mut results: Vec<Refund> = Vec::new(env);
        // Issue #87: never scan more than a single page worth of matches.
        let limit = Self::clamp_page_size(limit);
        if limit == 0 {
            return results;
        }

        let total = Self::get_merchant_refund_count(env, merchant);
        let mut matched = 0u64;
        let mut collected = 0u64;
        let mut index = 0u64;

        while index < total && collected < limit {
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
                    if refund.status == status {
                        if matched >= offset {
                            results.push_back(refund);
                            collected += 1;
                        }
                        matched += 1;
                    }
                }
            }
            index += 1;
        }

        results
    }

    /// Batch reject multiple refunds in a single operation.
    ///
    /// Per-item failures are isolated; successful rejections are recorded in the
    /// `succeeded` list and failures in the `failed` list.
    ///
    /// # Arguments
    /// * `admin` - The contract admin performing the batch rejection.
    /// * `refund_ids` - A vector of refund IDs to reject.
    /// * `note_hash` - A SHA-256 hash of rejection notes (currently unused).
    ///
    /// # Returns
    /// A `BatchDecisionResult` with lists of succeeded and failed refund IDs.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `BatchRefundTooLarge` if the batch exceeds the configured limit.
    pub fn batch_reject_refunds(
        env: Env,
        admin: Address,
        refund_ids: Vec<u64>,
        note_hash: BytesN<32>,
    ) -> Result<BatchDecisionResult, Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        if refund_ids.len() > Self::BATCH_DECISION_LIMIT {
            return Err(Error::Core(CoreError::BatchRefundTooLarge));
        }

        let mut succeeded = Vec::new(&env);
        let mut failed = Vec::new(&env);
        let mut had_failure = false;

        for refund_id in refund_ids.iter() {
            let result = (|| -> Result<(), Error> {
                Self::begin_refund_rejection(
                    &env,
                    admin.clone(),
                    refund_id,
                    soroban_sdk::String::from_str(&env, "batch rejection"),
                )
            })();
            match result {
                Ok(()) => succeeded.push_back(refund_id),
                Err(_) => {
                    failed.push_back(refund_id);
                    had_failure = true;
                }
            }
        }

        let _ = note_hash;

        if had_failure {
            return Err(Error::Core(CoreError::BatchRefundTooLarge));
        }

        Ok(BatchDecisionResult { succeeded, failed })
    }

    // ── Issue #197: Category-based dynamic refund windows ─────────────────────

    /// Set a category-specific refund window for a merchant.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the window.
    /// * `merchant` - The merchant to configure the window for.
    /// * `category` - The payment category to apply the window to.
    /// * `window_seconds` - The refund window duration in seconds for this category.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_category_window(
        env: Env,
        admin: Address,
        merchant: Address,
        category: PaymentCategory,
        window_seconds: u64,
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
        let cat_idx = category.to_index();
        let window = CategoryRefundWindow {
            category,
            window_seconds,
            merchant: merchant.clone(),
        };
        env.storage()
            .instance()
            .set(&RefundExtKey::CategoryWindow(merchant, cat_idx), &window);
        Ok(())
    }

    /// Get the category-specific refund window for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    /// * `category` - The payment category to look up.
    ///
    /// # Returns
    /// The refund window in seconds for the category, or `None` if not configured.
    pub fn get_category_window(
        env: Env,
        merchant: Address,
        category: PaymentCategory,
    ) -> Option<u64> {
        let cat_idx = category.to_index();
        env.storage()
            .instance()
            .get::<RefundExtKey, CategoryRefundWindow>(&RefundExtKey::CategoryWindow(
                merchant, cat_idx,
            ))
            .map(|w| w.window_seconds)
    }

    /// Tag a payment with a category to determine its applicable refund window.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment (must authenticate).
    /// * `payment_id` - The payment ID to tag.
    /// * `category` - The category to assign to the payment.
    ///
    /// # Errors
    /// Returns `AlreadyProcessed` if the payment has already been tagged.
    pub fn tag_payment_category(
        env: Env,
        merchant: Address,
        payment_id: u64,
        category: PaymentCategory,
    ) -> Result<(), Error> {
        merchant.require_auth();
        if env
            .storage()
            .instance()
            .has(&RefundExtKey::PaymentCategoryTag(payment_id))
        {
            return Err(Error::Core(CoreError::AlreadyProcessed));
        }
        let cat_idx = category.to_index();
        env.storage()
            .instance()
            .set(&RefundExtKey::PaymentCategoryTag(payment_id), &cat_idx);
        Ok(())
    }

    /// Get the effective refund window for a specific payment, considering category tags.
    ///
    /// If the payment has a category tag and a category-specific window is configured,
    /// that window is returned. Otherwise, falls back to the merchant's default policy window.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    /// * `payment_id` - The payment ID to evaluate.
    ///
    /// # Returns
    /// The effective refund window in seconds.
    pub fn get_effective_window(env: Env, merchant: Address, payment_id: u64) -> u64 {
        let default_window: u64 = Self::get_refund_policy(&env, merchant.clone())
            .map(|p| {
                if p.default_window_seconds > 0 {
                    p.default_window_seconds
                } else {
                    30 * 24 * 60 * 60
                }
            })
            .unwrap_or(30 * 24 * 60 * 60);

        let cat_idx_opt: Option<u32> = env
            .storage()
            .instance()
            .get(&RefundExtKey::PaymentCategoryTag(payment_id));

        if let Some(cat_idx) = cat_idx_opt {
            if let Some(window) = env
                .storage()
                .instance()
                .get::<RefundExtKey, CategoryRefundWindow>(&RefundExtKey::CategoryWindow(
                    merchant, cat_idx,
                ))
                .map(|w| w.window_seconds)
            {
                return window;
            }
        }

        default_window
    }

    // ── Issue #198: Round-robin arbitrator auto-assignment ─────────────────────

    /// Configure the round-robin auto-assignment of arbitrators to cases.
    ///
    /// # Arguments
    /// * `admin` - The contract admin configuring the assignment.
    /// * `panel_size` - The number of arbitrators to assign per case.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `ArbitratorNotFound` if no arbitrators are registered or panel size exceeds the count.
    pub fn configure_auto_assignment(
        env: Env,
        admin: Address,
        panel_size: u32,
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

        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        if arbitrators.is_empty() {
            return Err(Error::Ext(ExtError::ArbitratorNotFound));
        }

        if panel_size as u32 > arbitrators.len() {
            return Err(Error::Ext(ExtError::ArbitratorNotFound));
        }

        let config = ArbitratorAssignmentConfig {
            rotation_index: 0,
            panel_size,
        };
        env.storage()
            .instance()
            .set(&RefundExtKey::AssignmentConfig, &config);
        Ok(())
    }

    /// Automatically assign a panel of arbitrators to a case using round-robin rotation.
    ///
    /// Advances the rotation index after assignment to ensure even distribution of cases.
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case (currently reserved for future use).
    ///
    /// # Returns
    /// A vector of assigned arbitrator addresses.
    ///
    /// # Errors
    /// Returns `PolicyNotFound` if auto-assignment has not been configured.
    /// Returns `ArbitratorNotFound` if no arbitrators are registered.
    pub fn auto_assign_arbitrators(env: Env, case_id: u64) -> Result<Vec<Address>, Error> {
        let mut config: ArbitratorAssignmentConfig = env
            .storage()
            .instance()
            .get(&RefundExtKey::AssignmentConfig)
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        if arbitrators.is_empty() {
            return Err(Error::Ext(ExtError::ArbitratorNotFound));
        }

        let total = arbitrators.len() as u32;
        if config.panel_size > total {
            return Err(Error::Ext(ExtError::ArbitratorNotFound));
        }

        // Repeat-pair cooldowns (#552): rotate past arbitrators who recently
        // decided a case for this refund's merchant or customer. If too few
        // remain eligible, fail gracefully instead of seating a conflicted
        // panel; the admin can wait out a cooldown or override a pair.
        let case_for_cooldown: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        let refund_for_cooldown: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case_for_cooldown.refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        let mut panel = Vec::new(&env);
        let mut scanned = 0u32;
        while panel.len() < config.panel_size && scanned < total {
            let idx = (config.rotation_index + scanned) % total;
            scanned += 1;
            let candidate = arbitrators.get(idx).unwrap();
            if cooldown_registry::is_eligible(
                &env,
                &candidate,
                &refund_for_cooldown.merchant,
                &refund_for_cooldown.customer,
            ) {
                panel.push_back(candidate);
            }
        }
        if panel.len() < config.panel_size {
            return Err(Error::Core(CoreError::QuorumNotReached));
        }

        config.rotation_index = (config.rotation_index + scanned) % total;
        env.storage()
            .instance()
            .set(&RefundExtKey::AssignmentConfig, &config);

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        case.arbitrators = panel.clone();
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);

        Ok(panel)
    }

    /// Preview the next arbitrators that would be assigned using round-robin rotation.
    ///
    /// Does not advance the rotation index.
    ///
    /// # Arguments
    /// * `count` - The number of arbitrators to preview.
    ///
    /// # Returns
    /// A vector of the next arbitrator addresses in rotation order.
    pub fn get_next_arbitrators(env: Env, count: u32) -> Vec<Address> {
        let config: ArbitratorAssignmentConfig = match env
            .storage()
            .instance()
            .get(&RefundExtKey::AssignmentConfig)
        {
            Some(c) => c,
            None => return Vec::new(&env),
        };

        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        let total = arbitrators.len() as u32;
        if total == 0 || count == 0 {
            return Vec::new(&env);
        }

        let n = if count > total { total } else { count };
        let mut result = Vec::new(&env);
        for i in 0..n {
            let idx = ((config.rotation_index + i) % total) as u32;
            result.push_back(arbitrators.get(idx).unwrap());
        }
        result
    }

    /// Reset the round-robin rotation index back to the beginning.
    ///
    /// # Arguments
    /// * `admin` - The contract admin resetting the index.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `PolicyNotFound` if auto-assignment has not been configured.
    pub fn reset_rotation_index(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut config: ArbitratorAssignmentConfig = env
            .storage()
            .instance()
            .get(&RefundExtKey::AssignmentConfig)
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        config.rotation_index = 0;
        env.storage()
            .instance()
            .set(&RefundExtKey::AssignmentConfig, &config);
        Ok(())
    }

    // ── Issue #199: Refund request TTL with automatic expiry ──────────────────

    /// Configure the default time-to-live for refund requests.
    ///
    /// Refunds that are not processed before their TTL expires can be automatically
    /// rejected via `expire_stale_refund`.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the TTL.
    /// * `ttl_seconds` - The default TTL in seconds for new refund requests.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_refund_ttl_config(env: Env, admin: Address, ttl_seconds: u64) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let cfg = RefundTTLConfig {
            default_ttl_seconds: ttl_seconds,
            active: true,
        };
        env.storage()
            .instance()
            .set(&RefundExtKey::RefundTTLConfig, &cfg);
        Ok(())
    }

    /// Expire a stale refund request that has exceeded its TTL without being processed.
    ///
    /// Moves the refund from `Requested` to `Rejected` status with a "TTL expired" reason.
    ///
    /// # Arguments
    /// * `refund_id` - The ID of the refund to expire.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if the refund does not exist.
    /// Returns `InvalidStatus` if the refund is not in `Requested` status.
    /// Returns `RefundWindowExpired` if the refund's TTL has not yet elapsed.
    pub fn expire_stale_refund(env: Env, refund_id: u64) -> Result<(), Error> {
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if refund.status != RefundStatus::Requested {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        let expires_at = refund
            .expires_at
            .ok_or(Error::Core(CoreError::PolicyNotFound))?;

        if env.ledger().timestamp() < expires_at {
            return Err(Error::Core(CoreError::RefundWindowExpired));
        }

        Self::remove_from_status_index(&env, RefundStatus::Requested, refund_id)?;
        refund.status = RefundStatus::Rejected;
        refund.rejected_at = Some(env.ledger().timestamp());
        env.storage()
            .instance()
            .set(&DataKey::Refund(refund_id), &refund);
        Self::add_to_status_index(&env, RefundStatus::Rejected, refund_id);
        Self::release_payment_refund_usage(&env, refund.payment_id, refund.amount);

        (RefundDeniedEvent {
            refund_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            amount: refund.amount,
            reason_code: refund.reason_code.clone(),
            rejected_by: env.current_contract_address(),
            rejected_at: env.ledger().timestamp(),
            rejection_reason: soroban_sdk::String::from_str(&env, "TTL expired"),
        })
        .publish(&env);

        Ok(())
    }

    /// Get refund IDs that have expired (past their TTL) and are still in `Requested` status.
    ///
    /// # Arguments
    /// * `limit` - Maximum number of expired refund IDs to return.
    ///
    /// # Returns
    /// A vector of refund IDs that are eligible for expiration.
    pub fn get_expired_refunds(env: Env, limit: u32) -> Vec<u64> {
        let now = env.ledger().timestamp();
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundCounter)
            .unwrap_or(0);

        let mut results = Vec::new(&env);
        let mut collected = 0u32;
        let mut id = 1u64;

        while id <= total && collected < limit {
            if let Some(refund) = env
                .storage()
                .instance()
                .get::<DataKey, Refund>(&DataKey::Refund(id))
            {
                if refund.status == RefundStatus::Requested {
                    if let Some(expires_at) = refund.expires_at {
                        if now >= expires_at {
                            results.push_back(id);
                            collected += 1;
                        }
                    }
                }
            }
            id += 1;
        }

        results
    }

    // ── Issue #190: Dispute evidence attachment ────────────────────────────

    /// Submit an evidence item for a refund dispute.
    ///
    /// Evidence is an ordered, hash-chained transcript with adversarial
    /// turn-taking: the customer's `InitialClaim` comes first and opens the
    /// merchant's rebuttal window (`rebuttal_window_secs`); the merchant may
    /// then submit `MerchantRebuttal` items, and after a rebuttal the
    /// customer may submit `CustomerSurrebuttal` items. Each item's
    /// `chain_hash` covers the previous one, so the head digest
    /// (`get_evidence_chain_head`) commits to the whole transcript in order.
    ///
    /// Anti-sniping: a customer item submitted in the final 10% of the
    /// rebuttal window pushes the deadline back by `rebuttal_extension_secs`.
    /// Once the deadline has passed no more evidence is accepted. At most
    /// `MAX_EVIDENCE_ITEMS` items per refund.
    ///
    /// # Errors
    /// `RefundNotFound`, `EvidenceOutOfOrder` (wrong turn, or the wrong
    /// party for the stage), `EvidenceWindowClosed`, `EvidenceLimitExceeded`.
    pub fn submit_refund_evidence(
        env: Env,
        submitter: Address,
        refund_id: u64,
        stage: EvidenceStage,
        content_hash: BytesN<32>,
    ) -> Result<(), Error> {
        submitter.require_auth();

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        let expected_party = match stage {
            EvidenceStage::InitialClaim | EvidenceStage::CustomerSurrebuttal => &refund.customer,
            EvidenceStage::MerchantRebuttal => &refund.merchant,
        };
        if submitter != refund.customer && submitter != refund.merchant {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if &submitter != expected_party {
            return Err(Error::Ext(ExtError::EvidenceOutOfOrder));
        }

        let instance = env.storage().instance();
        let count: u64 = instance.get(&EvidenceKey::EvidenceCount(refund_id)).unwrap_or(0);
        if count >= MAX_EVIDENCE_ITEMS {
            return Err(Error::Feature(FeatureError::EvidenceLimitExceeded));
        }

        let now = env.ledger().timestamp();
        let config = Self::get_evidence_config(env.clone());
        let existing_deadline: Option<u64> = instance.get(&EvidenceKey::RebuttalDeadline(refund_id));
        let deadline = match (existing_deadline, stage) {
            // The first claim opens the merchant's rebuttal window.
            (None, EvidenceStage::InitialClaim) => now.saturating_add(config.rebuttal_window_secs),
            (None, _) => return Err(Error::Ext(ExtError::EvidenceOutOfOrder)),
            (Some(deadline), _) => {
                if now > deadline {
                    return Err(Error::Feature(FeatureError::EvidenceWindowClosed));
                }
                if stage == EvidenceStage::CustomerSurrebuttal
                    && !instance
                        .get::<_, bool>(&EvidenceKey::RebuttalSubmitted(refund_id))
                        .unwrap_or(false)
                {
                    return Err(Error::Ext(ExtError::EvidenceOutOfOrder));
                }
                // Anti-sniping: customer evidence in the last 10% of the
                // window gives the merchant extra time to respond.
                let final_stretch = config.rebuttal_window_secs / 10;
                if submitter == refund.customer && now >= deadline.saturating_sub(final_stretch) {
                    deadline.saturating_add(config.rebuttal_extension_secs)
                } else {
                    deadline
                }
            }
        };

        let prev_chain_hash: BytesN<32> = instance
            .get(&EvidenceKey::ChainHead(refund_id))
            .unwrap_or_else(|| BytesN::from_array(&env, &[0u8; 32]));
        let chain_hash =
            Self::evidence_chain_hash(&env, &prev_chain_hash, &submitter, stage, &content_hash, now);

        let evidence = RefundEvidence {
            refund_id,
            submitter: submitter.clone(),
            stage,
            content_hash,
            prev_chain_hash,
            chain_hash: chain_hash.clone(),
            submitted_at: now,
        };
        instance.set(&EvidenceKey::EvidenceIndex(refund_id, count), &evidence);
        instance.set(&EvidenceKey::Evidence(refund_id, submitter.clone()), &evidence);
        instance.set(&EvidenceKey::EvidenceCount(refund_id), &(count + 1));
        instance.set(&EvidenceKey::ChainHead(refund_id), &chain_hash);
        instance.set(&EvidenceKey::RebuttalDeadline(refund_id), &deadline);
        if stage == EvidenceStage::MerchantRebuttal {
            instance.set(&EvidenceKey::RebuttalSubmitted(refund_id), &true);
        }

        EvidenceSubmitted {
            refund_id,
            submitter,
            stage,
            chain_hash,
            rebuttal_deadline: deadline,
        }
        .publish(&env);
        Ok(())
    }

    /// `sha256(prev || xdr(submitter) || xdr(stage as u32) || content_hash ||
    /// xdr(submitted_at))`.
    pub(crate) fn evidence_chain_hash(
        env: &Env,
        prev: &BytesN<32>,
        submitter: &Address,
        stage: EvidenceStage,
        content_hash: &BytesN<32>,
        submitted_at: u64,
    ) -> BytesN<32> {
        use soroban_sdk::xdr::ToXdr;
        let mut pre = Bytes::from(prev.clone());
        pre.append(&submitter.clone().to_xdr(env));
        pre.append(&(stage as u32).to_xdr(env));
        pre.append(&Bytes::from(content_hash.clone()));
        pre.append(&submitted_at.to_xdr(env));
        env.crypto().sha256(&pre).to_bytes()
    }

    /// The digest committing to a refund's whole evidence transcript, in
    /// order (zero when there is none).
    pub fn get_evidence_chain_head(env: Env, refund_id: u64) -> BytesN<32> {
        env.storage()
            .instance()
            .get(&EvidenceKey::ChainHead(refund_id))
            .unwrap_or_else(|| BytesN::from_array(&env, &[0u8; 32]))
    }

    /// Recomputes the chain from the stored items and checks every link and
    /// the head: true if the transcript is intact.
    pub fn verify_evidence_chain(env: Env, refund_id: u64) -> bool {
        let mut prev = BytesN::from_array(&env, &[0u8; 32]);
        for item in Self::get_all_refund_evidence(env.clone(), refund_id).iter() {
            let expected = Self::evidence_chain_hash(
                &env,
                &prev,
                &item.submitter,
                item.stage,
                &item.content_hash,
                item.submitted_at,
            );
            if item.prev_chain_hash != prev || item.chain_hash != expected {
                return false;
            }
            prev = expected;
        }
        prev == Self::get_evidence_chain_head(env, refund_id)
    }

    /// The merchant's rebuttal deadline, once a claim has opened it.
    pub fn get_rebuttal_deadline(env: Env, refund_id: u64) -> Option<u64> {
        env.storage()
            .instance()
            .get(&EvidenceKey::RebuttalDeadline(refund_id))
    }

    /// The merchant gives up the rest of its rebuttal window, letting a
    /// denial or arbitration vote proceed immediately.
    pub fn waive_rebuttal(env: Env, merchant: Address, refund_id: u64) -> Result<(), Error> {
        merchant.require_auth();
        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if merchant != refund.merchant {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&EvidenceKey::RebuttalWaived(refund_id), &true);
        Ok(())
    }

    /// Sets the rebuttal window and anti-sniping extension. Admin only.
    pub fn set_evidence_config(
        env: Env,
        admin: Address,
        config: EvidenceConfig,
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
        if config.rebuttal_window_secs == 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }
        env.storage().instance().set(&EvidenceKey::Config, &config);
        Ok(())
    }

    /// The evidence configuration (defaults: 72 h window, 24 h extension).
    pub fn get_evidence_config(env: Env) -> EvidenceConfig {
        env.storage()
            .instance()
            .get(&EvidenceKey::Config)
            .unwrap_or(EvidenceConfig {
                rebuttal_window_secs: DEFAULT_REBUTTAL_WINDOW_SECS,
                rebuttal_extension_secs: DEFAULT_REBUTTAL_EXTENSION_SECS,
            })
    }

    /// Blocks a denial or arbitration vote while the merchant's rebuttal
    /// window is open, unless the merchant waived it. Refunds without a
    /// customer claim are not affected.
    pub(crate) fn require_rebuttal_window_closed(env: &Env, refund_id: u64) -> Result<(), Error> {
        let deadline: Option<u64> = env
            .storage()
            .instance()
            .get(&EvidenceKey::RebuttalDeadline(refund_id));
        let waived: bool = env
            .storage()
            .instance()
            .get(&EvidenceKey::RebuttalWaived(refund_id))
            .unwrap_or(false);
        match deadline {
            Some(deadline) if !waived && env.ledger().timestamp() < deadline => {
                Err(Error::Feature(FeatureError::RebuttalWindowOpen))
            }
            _ => Ok(()),
        }
    }

    /// Get the latest evidence item submitted by a party for a refund.
    pub fn get_refund_evidence(
        env: Env,
        refund_id: u64,
        submitter: Address,
    ) -> Option<RefundEvidence> {
        env.storage()
            .instance()
            .get(&EvidenceKey::Evidence(refund_id, submitter))
    }

    /// The refund's evidence transcript, in submission order.
    pub fn get_all_refund_evidence(env: Env, refund_id: u64) -> Vec<RefundEvidence> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&EvidenceKey::EvidenceCount(refund_id))
            .unwrap_or(0);
        let mut results = Vec::new(&env);
        for i in 0..count {
            if let Some(item) = env
                .storage()
                .instance()
                .get::<_, RefundEvidence>(&EvidenceKey::EvidenceIndex(refund_id, i))
            {
                results.push_back(item);
            }
        }
        results
    }

    // ── Issue #191: Multi-token refund support ─────────────────────────────

    /// Register a token as a supported refund payment method.
    ///
    /// # Arguments
    /// * `admin` - The contract admin registering the token.
    /// * `token` - The address of the token contract to register.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn register_refund_token(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&TokenKey::TokenCount)
            .unwrap_or(0);

        let entry = SupportedRefundToken {
            token: token.clone(),
            active: true,
        };
        Self::store_supported_token(&env, &token, &entry);

        let already_indexed = (0..count).any(|i| {
            Self::load_token_by_index(&env, i)
                .map(|t| t == token)
                .unwrap_or(false)
        });
        if !already_indexed {
            Self::store_token_by_index(&env, count, &token);
            env.storage()
                .instance()
                .set(&TokenKey::TokenCount, &(count + 1));
        }

        Ok(())
    }

    /// Deregister a token so it can no longer be used for refunds.
    ///
    /// Sets the token's active status to `false` rather than removing it.
    ///
    /// # Arguments
    /// * `admin` - The contract admin deregistering the token.
    /// * `token` - The address of the token contract to deregister.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `RefundNotFound` if the token is not registered.
    pub fn deregister_refund_token(env: Env, admin: Address, token: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut entry: SupportedRefundToken = Self::load_supported_token(&env, &token)
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        entry.active = false;
        Self::store_supported_token(&env, &token, &entry);

        Ok(())
    }

    /// Get all registered refund tokens (both active and inactive).
    ///
    /// # Returns
    /// A vector of `SupportedRefundToken` entries for all registered tokens.
    pub fn get_supported_refund_tokens(env: Env) -> Vec<SupportedRefundToken> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&TokenKey::TokenCount)
            .unwrap_or(0);
        let mut results = Vec::new(&env);
        let mut i = 0u64;
        while i < count {
            if let Some(token) = Self::load_token_by_index(&env, i)
            {
                if let Some(entry) = Self::load_supported_token(&env, &token)
                {
                    results.push_back(entry);
                }
            }
            i += 1;
        }
        results
    }

    // ── Issue #192: Refund credit vouchers ────────────────────────────────

    /// Issue a refund credit voucher for an approved refund.
    ///
    /// Creates a voucher with the refund amount that the customer can redeem
    /// against a future payment.
    ///
    /// # Arguments
    /// * `admin` - The contract admin issuing the voucher.
    /// * `refund_id` - The ID of the refund to create a voucher for.
    /// * `expiry_seconds` - The number of seconds until the voucher expires.
    ///
    /// # Returns
    /// The ID of the newly created voucher.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `RefundNotFound` if the refund does not exist.
    pub fn issue_refund_voucher(
        env: Env,
        admin: Address,
        refund_id: u64,
        expiry_seconds: u64,
    ) -> Result<u64, Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        // Validate refund status is Approved
        Self::require_rma_delivery(&env, refund_id)?;
        Self::require_no_guarantee_payout(&env, refund_id)?;

        if refund.status != RefundStatus::Approved {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        // Prevent duplicate vouchers for the same refund
        if env
            .storage()
            .instance()
            .get::<_, bool>(&VoucherKey::RefundVoucherIssued(refund_id))
            .unwrap_or(false)
        {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&VoucherKey::VoucherCounter)
            .unwrap_or(0);
        let voucher_id = counter + 1;

        let now = env.ledger().timestamp();
        let voucher = RefundVoucher {
            voucher_id,
            refund_id,
            customer: refund.customer.clone(),
            merchant: refund.merchant.clone(),
            amount: refund.amount,
            token: refund.token.clone(),
            issued_at: now,
            expires_at: now.saturating_add(expiry_seconds),
            redeemed: false,
            remaining_balance: refund.amount,
        };

        env.storage()
            .instance()
            .set(&VoucherKey::Voucher(voucher_id), &voucher);
        env.storage()
            .instance()
            .set(&VoucherKey::VoucherCounter, &voucher_id);

        // Mark voucher as issued for this refund
        env.storage()
            .instance()
            .set(&VoucherKey::RefundVoucherIssued(refund_id), &true);

        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&VoucherKey::CustomerVoucherCount(refund.customer.clone()))
            .unwrap_or(0);
        env.storage().instance().set(
            &VoucherKey::CustomerVoucher(refund.customer.clone(), customer_count),
            &voucher_id,
        );
        env.storage().instance().set(
            &VoucherKey::CustomerVoucherCount(refund.customer.clone()),
            &(customer_count + 1),
        );

        // An unredeemed voucher is a funds-backed claim kept in instance
        // storage: it must not expire in storage before its own expiry.
        storage::extend_instance_until(
            &env,
            storage::StorageTier::CriticalActiveLock,
            voucher.expires_at,
            0,
        );

        Ok(voucher_id)
    }

    /// Redeem a refund credit voucher for a customer.
    ///
    /// # Arguments
    /// * `customer` - The customer redeeming the voucher (must authenticate).
    /// * `voucher_id` - The ID of the voucher to redeem.
    /// * `_payment_id` - The payment ID to apply the voucher to (reserved for future use).
    ///
    /// # Errors
    /// Returns `VoucherNotFound` if the voucher does not exist.
    /// Returns `Unauthorized` if the caller is not the voucher's customer.
    /// Returns `VoucherAlreadyRedeemed` if the voucher has already been used.
    /// Returns `VoucherExpired` if the voucher has expired.
    pub fn redeem_refund_voucher(
        env: Env,
        customer: Address,
        voucher_id: u64,
        _payment_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        customer.require_auth();

        let mut voucher: RefundVoucher = env
            .storage()
            .instance()
            .get(&VoucherKey::Voucher(voucher_id))
            .ok_or(Error::Ext(ExtError::VoucherNotFound))?;

        if voucher.customer != customer {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if voucher.redeemed {
            return Err(Error::Ext(ExtError::VoucherAlreadyRedeemed));
        }
        if env.ledger().timestamp() > voucher.expires_at {
            return Err(Error::Ext(ExtError::VoucherExpired));
        }

        if Self::unreserved_refund_balance(&env, &voucher.token) < voucher.amount {
            return Err(Error::Ext(ExtError::RefundInsolvent));
        }
        token::Client::new(&env, &voucher.token).transfer(
            &env.current_contract_address(),
            &customer,
            &voucher.amount,
        );

        voucher.redeemed = true;
        voucher.remaining_balance = 0;
        env.storage()
            .instance()
            .set(&VoucherKey::Voucher(voucher_id), &voucher);

        Ok(())
    }

    /// Partially (or fully) redeem a store credit voucher, allowing a customer to
    /// spread a single voucher's balance across multiple purchases.
    ///
    /// # Arguments
    /// * `customer` - The customer redeeming the voucher (must authenticate).
    /// * `voucher_id` - The ID of the voucher to redeem from.
    /// * `amount` - The amount to redeem from the voucher's remaining balance.
    ///
    /// # Errors
    /// Returns `VoucherNotFound` if the voucher does not exist.
    /// Returns `Unauthorized` if the caller is not the voucher's customer.
    /// Returns `VoucherAlreadyRedeemed` if the voucher's balance is already exhausted.
    /// Returns `VoucherExpired` if the voucher has expired.
    /// Returns `InvalidAmount` if `amount` is not positive or exceeds the remaining balance.
    pub fn redeem_voucher(
        env: Env,
        customer: Address,
        voucher_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        customer.require_auth();

        if amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let mut voucher: RefundVoucher = env
            .storage()
            .instance()
            .get(&VoucherKey::Voucher(voucher_id))
            .ok_or(Error::Ext(ExtError::VoucherNotFound))?;

        if voucher.customer != customer {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if voucher.redeemed || voucher.remaining_balance <= 0 {
            return Err(Error::Ext(ExtError::VoucherAlreadyRedeemed));
        }
        if env.ledger().timestamp() > voucher.expires_at {
            return Err(Error::Ext(ExtError::VoucherExpired));
        }
        if amount > voucher.remaining_balance {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        if Self::unreserved_refund_balance(&env, &voucher.token) < amount {
            return Err(Error::Ext(ExtError::RefundInsolvent));
        }

        token::Client::new(&env, &voucher.token).transfer(
            &env.current_contract_address(),
            &customer,
            &amount,
        );

        voucher.remaining_balance -= amount;
        if voucher.remaining_balance == 0 {
            voucher.redeemed = true;
        }
        env.storage()
            .instance()
            .set(&VoucherKey::Voucher(voucher_id), &voucher);

        Ok(())
    }

    /// Get a refund voucher by its ID.
    ///
    /// # Arguments
    /// * `voucher_id` - The ID of the voucher to retrieve.
    ///
    /// # Returns
    /// The `RefundVoucher` if found, `None` otherwise.
    pub fn get_voucher(env: Env, voucher_id: u64) -> Option<RefundVoucher> {
        env.storage()
            .instance()
            .get(&VoucherKey::Voucher(voucher_id))
    }

    /// Release backing for expired vouchers with an unredeemed balance.
    /// Anyone may call this bounded sweep; backing is returned to the merchant.
    pub fn sweep_expired_vouchers(env: Env, start_id: u64, limit: u64) -> u32 {
        if start_id == 0 || limit == 0 {
            return 0;
        }

        let last_id: u64 = env
            .storage()
            .instance()
            .get(&VoucherKey::VoucherCounter)
            .unwrap_or(0);
        let page_size = Self::clamp_page_size(limit);
        let end_id = core::cmp::min(last_id, start_id.saturating_add(page_size - 1));
        let now = env.ledger().timestamp();
        let mut released = 0u32;
        let mut voucher_id = start_id;

        while voucher_id <= end_id {
            if let Some(mut voucher) = env
                .storage()
                .instance()
                .get::<_, RefundVoucher>(&VoucherKey::Voucher(voucher_id))
            {
                if !voucher.redeemed
                    && voucher.remaining_balance > 0
                    && now > voucher.expires_at
                    && Self::unreserved_refund_balance(&env, &voucher.token) >= voucher.remaining_balance
                {
                    let amount = voucher.remaining_balance;
                    token::Client::new(&env, &voucher.token).transfer(
                        &env.current_contract_address(),
                        &voucher.merchant,
                        &amount,
                    );
                    voucher.remaining_balance = 0;
                    voucher.redeemed = true;
                    env.storage()
                        .instance()
                        .set(&VoucherKey::Voucher(voucher_id), &voucher);
                    VoucherBackingReleased {
                        voucher_id,
                        merchant: voucher.merchant,
                        amount,
                    }
                    .publish(&env);
                    released += 1;
                }
            }
            if voucher_id == end_id {
                break;
            }
            voucher_id += 1;
        }

        released
    }

    /// Get a page of refund vouchers issued to a customer.
    ///
    /// Vouchers are stored individually under `VoucherKey::Voucher(voucher_id)`
    /// and indexed per customer, so the query is paginated and the page size is
    /// capped at `MAX_QUERY_PAGE_SIZE` (Issue #87).
    ///
    /// # Arguments
    /// * `customer` - The customer address to query.
    /// * `limit` - Maximum number of vouchers to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of index slots to skip for pagination.
    ///
    /// # Returns
    /// A vector of at most `limit` `RefundVoucher` entries for the customer.
    /// Empty when `limit` is `0` or `offset` is out of range.
    pub fn get_customer_vouchers(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<RefundVoucher> {
        let count = Self::get_customer_voucher_count(env.clone(), customer.clone());
        let mut results = Vec::new(&env);
        if limit == 0 || offset >= count {
            return results;
        }

        let end = core::cmp::min(count, offset.saturating_add(Self::clamp_page_size(limit)));
        let mut i = offset;
        while i < end {
            if let Some(vid) = env
                .storage()
                .instance()
                .get::<_, u64>(&VoucherKey::CustomerVoucher(customer.clone(), i))
            {
                if let Some(v) = env
                    .storage()
                    .instance()
                    .get::<_, RefundVoucher>(&VoucherKey::Voucher(vid))
                {
                    results.push_back(v);
                }
            }
            i += 1;
        }
        results
    }

    /// Number of refund vouchers issued to a customer.
    ///
    /// Use this with [`Self::get_customer_vouchers`] to page through the full list.
    pub fn get_customer_voucher_count(env: Env, customer: Address) -> u64 {
        env.storage()
            .instance()
            .get(&VoucherKey::CustomerVoucherCount(customer))
            .unwrap_or(0)
    }

    // ── Issue #194: Tiered arbitration escalation ─────────────────────────

    /// Add an arbitrator to the senior arbitrator list for tiered escalation.
    ///
    /// Senior arbitrators handle cases that have been escalated from the junior panel.
    ///
    /// # Arguments
    /// * `admin` - The contract admin adding the senior arbitrator.
    /// * `arbitrator` - The address of the arbitrator to add.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn add_senior_arbitrator(
        env: Env,
        admin: Address,
        arbitrator: Address,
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

        let mut list: Vec<Address> = Self::load_senior_arbitrators(&env);
        if !list.contains(&arbitrator) {
            list.push_back(arbitrator);
            Self::store_senior_arbitrators(&env, &list);
        }
        Ok(())
    }

    /// Set the configuration for tiered arbitration escalation.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the configuration.
    /// * `config` - The `ArbitrationTierConfig` with escalation timeout settings.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_arbitration_tier_config(
        env: Env,
        admin: Address,
        config: ArbitrationTierConfig,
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
            .set(&ArbitrationKey::ArbitrationTierConfig, &config);
        Ok(())
    }

    /// Escalate an arbitration case from the junior panel to the senior arbitrator panel.
    ///
    /// The case must be in `Open` status and must have exceeded the escalation timeout.
    /// Resets all votes and reassigns the case to senior arbitrators.
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case to escalate.
    ///
    /// # Errors
    /// Returns `CaseAlreadyEscalated` if the case has already been escalated.
    /// Returns `RefundNotFound` if the case does not exist.
    /// Returns `InvalidStatus` if the case is not open.
    /// Returns `CaseNotTimedOut` if the escalation timeout has not elapsed.
    /// Returns `ArbitratorNotFound` if no senior arbitrators are registered.
    pub fn escalate_arbitration_case(env: Env, case_id: u64) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::CaseEscalated(case_id))
        {
            return Err(Error::Ext(ExtError::CaseAlreadyEscalated));
        }

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        let config: ArbitrationTierConfig = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationTierConfig)
            .ok_or(Error::Core(CoreError::CaseNotTimedOut))?;

        if env.ledger().timestamp()
            < case
                .created_at
                .saturating_add(config.escalation_timeout_seconds)
        {
            return Err(Error::Core(CoreError::CaseNotTimedOut));
        }

        let senior_list: Vec<Address> = Self::load_senior_arbitrators(&env);

        if senior_list.len() == 0 {
            return Err(Error::Ext(ExtError::ArbitratorNotFound));
        }

        Self::clear_arbitration_votes(&env, case_id);

        case.arbitrators = senior_list;
        case.votes_for_refund = 0;
        case.votes_against_refund = 0;
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);
        env.storage()
            .instance()
            .set(&ArbitrationKey::CaseEscalated(case_id), &true);

        Ok(())
    }

    /// Get the arbitration tier (Junior or Senior) for a given case.
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case.
    ///
    /// # Returns
    /// `ArbitratorTier::Senior` if the case has been escalated, `ArbitratorTier::Junior` otherwise.
    pub fn get_arbitration_tier(env: Env, case_id: u64) -> ArbitratorTier {
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::CaseEscalated(case_id))
        {
            ArbitratorTier::Senior
        } else {
            ArbitratorTier::Junior
        }
    }

    // ── Payment refund cap management ──────────────────────────────────────

    /// Set a refund cap on a specific payment to limit the number and amount of refunds.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the cap.
    /// * `cap` - The `PaymentRefundCap` with max count and max total amount limits.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `InvalidPaymentId` if the payment ID is zero.
    pub fn set_payment_refund_cap(
        env: Env,
        admin: Address,
        cap: PaymentRefundCap,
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

        if cap.payment_id == 0 {
            return Err(Error::Core(CoreError::InvalidPaymentId));
        }

        env.storage()
            .instance()
            .set(&DataKey::PaymentRefundCap(cap.payment_id), &cap);
        Ok(())
    }

    /// Get the refund cap configuration for a specific payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to query.
    ///
    /// # Returns
    /// The `PaymentRefundCap` if configured, `None` otherwise.
    pub fn get_payment_refund_cap(env: Env, payment_id: u64) -> Option<PaymentRefundCap> {
        env.storage()
            .instance()
            .get(&DataKey::PaymentRefundCap(payment_id))
    }

    /// Get the current refund usage for a specific payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID to query.
    ///
    /// # Returns
    /// A tuple of `(refund_count, total_refunded_amount)` representing how many
    /// refunds have been made and the cumulative amount refunded.
    pub fn get_payment_refund_usage(env: Env, payment_id: u64) -> (u32, i128) {
        let usage: Option<(u32, i128)> = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundUsage(payment_id));
        usage.unwrap_or((0, 0))
    }

    pub(crate) fn check_payment_refund_cap(
        env: &Env,
        payment_id: u64,
        refund_amount: i128,
    ) -> Result<(), Error> {
        // If no cap is set, no restriction applies
        let cap: PaymentRefundCap = match env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundCap(payment_id))
        {
            Some(c) => c,
            None => return Ok(()),
        };

        let (current_count, current_amount): (u32, i128) = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundUsage(payment_id))
            .unwrap_or((0u32, 0i128));

        // Check count cap (only for Requested and Approved statuses)
        if current_count >= cap.max_refund_count {
            return Err(Error::Ext(ExtError::RefundCountCapExceeded));
        }

        // Check amount cap (cumulative across all statuses except Rejected)
        let new_total_amount = current_amount.saturating_add(refund_amount);
        if new_total_amount > cap.max_total_amount {
            return Err(Error::Ext(ExtError::RefundAmountCapExceeded));
        }

        Ok(())
    }

    pub(crate) fn update_payment_refund_usage(env: &Env, payment_id: u64, refund_amount: i128) {
        let (current_count, current_amount): (u32, i128) = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundUsage(payment_id))
            .unwrap_or((0u32, 0i128));

        let new_count = current_count.saturating_add(1u32);
        let new_amount = current_amount.saturating_add(refund_amount);

        env.storage().instance().set(
            &DataKey::PaymentRefundUsage(payment_id),
            &(new_count, new_amount),
        );

        let accumulated = Self::get_accumulated_refunds(env.clone(), payment_id);
        env.storage().instance().set(
            &PaymentKey::AccumulatedRefunds(payment_id),
            &accumulated.saturating_add(refund_amount),
        );
    }

    pub(crate) fn release_payment_refund_usage(env: &Env, payment_id: u64, refund_amount: i128) {
        let (current_count, current_amount): (u32, i128) = env
            .storage()
            .instance()
            .get(&DataKey::PaymentRefundUsage(payment_id))
            .unwrap_or((0u32, 0i128));

        let new_count = current_count.saturating_sub(1u32);
        let new_amount = current_amount.saturating_sub(refund_amount);

        env.storage().instance().set(
            &DataKey::PaymentRefundUsage(payment_id),
            &(new_count, new_amount),
        );

        // A rejected/expired refund no longer counts toward the payment total.
        let accumulated = Self::get_accumulated_refunds(env.clone(), payment_id);
        env.storage().instance().set(
            &PaymentKey::AccumulatedRefunds(payment_id),
            &accumulated.saturating_sub(refund_amount).max(0),
        );
    }

    /// Cumulative amount of all non-rejected refunds (pending, approved and
    /// processed) recorded against `payment_id`.
    pub fn get_accumulated_refunds(env: Env, payment_id: u64) -> i128 {
        env.storage()
            .instance()
            .get(&PaymentKey::AccumulatedRefunds(payment_id))
            .unwrap_or(0)
    }

    /// Reject a refund that would push the payment's cumulative refunds over
    /// the payment amount.
    pub(crate) fn check_accumulated_refunds(
        env: &Env,
        payment_id: u64,
        amount: i128,
        payment_amount: i128,
    ) -> Result<(), Error> {
        let accumulated = Self::get_accumulated_refunds(env.clone(), payment_id);
        let new_total = accumulated
            .checked_add(amount)
            .ok_or(Error::Core(CoreError::InvalidAmount))?;
        if new_total > payment_amount {
            return Err(Error::Ext(ExtError::RefundCapExceeded));
        }
        Ok(())
    }

    /// Set how long a payment is locked from new refund requests after a
    /// denial (0 disables the cooldown).
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    pub fn set_payment_rejection_cooldown(
        env: Env,
        admin: Address,
        cooldown_seconds: u64,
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
            .set(&ConfigKey::PaymentRejectionCooldown, &cooldown_seconds);
        Ok(())
    }

    /// Cooldown after a denial before a payment can be refunded again
    /// (default 24 hours).
    pub fn get_payment_rejection_cooldown(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&ConfigKey::PaymentRejectionCooldown)
            .unwrap_or(DEFAULT_PAYMENT_REJECTION_COOLDOWN_SECS)
    }

    /// Timestamp of the payment's most recent refund denial, if any.
    pub fn get_last_rejected_attempt(env: Env, payment_id: u64) -> Option<u64> {
        env.storage()
            .instance()
            .get(&PaymentKey::LastRejectedAttempt(payment_id))
    }

    pub(crate) fn record_payment_rejection(env: &Env, payment_id: u64) {
        env.storage().instance().set(
            &PaymentKey::LastRejectedAttempt(payment_id),
            &env.ledger().timestamp(),
        );
    }

    pub(crate) fn check_payment_rejection_cooldown(env: &Env, payment_id: u64) -> Result<(), Error> {
        let last: u64 = match Self::get_last_rejected_attempt(env.clone(), payment_id) {
            Some(ts) => ts,
            None => return Ok(()),
        };
        let cooldown = Self::get_payment_rejection_cooldown(env.clone());
        if env.ledger().timestamp() < last.saturating_add(cooldown) {
            return Err(Error::Core(CoreError::RefundCooldownActive));
        }
        Ok(())
    }

    pub(crate) fn clear_arbitration_votes(env: &Env, case_id: u64) {
        let voters: Vec<Address> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitratorsVoted(case_id))
            .unwrap_or_else(|| Vec::new(env));

        for voter in voters.iter() {
            env.storage()
                .instance()
                .remove(&ArbitrationKey::ArbitratorVote(case_id, voter.clone()));
        }

        env.storage()
            .instance()
            .remove(&ArbitrationKey::ArbitratorsVoted(case_id));
    }

    pub(crate) fn validate_bps(bps: u32) -> Result<(), Error> {
        if bps < 1 || bps > 10000 {
            return Err(Error::Core(CoreError::InvalidAmount));
        };

        Ok(())
    }

    // Issue #370: Customer tier management

    /// Issue #243: prove that `leaf_hash` (SHA-256 of a finalized refund's XDR)
    /// is the `index`-th leaf of the archived-record Merkle accumulator.
    /// Returns `false` for `index >= leaf_count` or a malformed proof.
    pub fn verify_archived_record_inclusion(
        env: Env,
        leaf_hash: BytesN<32>,
        index: u64,
        proof: Vec<BytesN<32>>,
    ) -> bool {
        storage::verify_archived_record_inclusion(&env, leaf_hash, index, proof)
    }

    /// Assign a tier level to a customer for tier-based refund cap policies.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the tier.
    /// * `customer` - The customer address to assign the tier to.
    /// * `tier_id` - The tier level to assign.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_customer_tier(
        env: Env,
        admin: Address,
        customer: Address,
        tier_id: u32,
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
            .set(&DataKey::CustomerTier(customer), &tier_id);
        Ok(())
    }

    /// Issue #230: set the abuse score at which customers are quarantined from
    /// automated refunds (`0` disables quarantining).
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin and
    /// `InvalidAmount` if `threshold_bps` exceeds 10_000.
    pub fn set_abuse_quarantine_threshold(
        env: Env,
        admin: Address,
        threshold_bps: u32,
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
        if threshold_bps > 10_000 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }
        env.storage()
            .instance()
            .set(&CustomerAbuseKey::QuarantineThresholdBps, &threshold_bps);
        Ok(())
    }

    /// Issue #230: record a payment the customer completed, decaying their abuse
    /// score. Callable by the admin or the configured payment contract.
    ///
    /// # Errors
    /// Returns `Unauthorized` if `caller` is neither.
    pub fn record_customer_payment(
        env: Env,
        caller: Address,
        customer: Address,
    ) -> Result<(), Error> {
        caller.require_auth();
        let admin: Option<Address> = env.storage().instance().get(&DataKey::Admin);
        let payment_contract: Option<Address> = env
            .storage()
            .instance()
            .get(&DataKey::PaymentContractAddress);
        if admin.as_ref() != Some(&caller) && payment_contract.as_ref() != Some(&caller) {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut profile = Self::get_customer_refund_profile(env.clone(), customer.clone());
        profile.total_lifetime_payments_count += 1;
        profile.consecutive_clean_payments += 1;
        Self::save_customer_refund_profile(&env, &customer, profile);
        Ok(())
    }

    /// Issue #230: get a customer's refund abuse profile.
    pub fn get_customer_refund_profile(env: Env, customer: Address) -> CustomerRefundProfile {
        env.storage()
            .instance()
            .get(&CustomerAbuseKey::Profile(customer))
            .unwrap_or(CustomerRefundProfile {
                total_lifetime_payments_count: 0,
                total_refunds_requested: 0,
                approved_refunds_count: 0,
                denied_refunds_count: 0,
                distinct_merchants_refunded: 0,
                consecutive_clean_payments: 0,
                abuse_risk_bps: 0,
                auto_refund_disqualified_until: 0,
            })
    }

    /// Recomputes `abuse_risk_bps`, (re)starts the quarantine when it reaches the
    /// threshold, and persists the profile.
    pub(crate) fn save_customer_refund_profile(
        env: &Env,
        customer: &Address,
        mut profile: CustomerRefundProfile,
    ) {
        let weighted = (profile.denied_refunds_count as u128) * 3
            + profile.approved_refunds_count as u128;
        let denominator = core::cmp::max(10, profile.total_lifetime_payments_count) as u128;
        let raw = core::cmp::min(weighted * 10_000 / denominator, 10_000) as u32;
        let decay = (profile.consecutive_clean_payments as u128 * CLEAN_PAYMENT_DECAY_BPS as u128)
            .min(10_000) as u32;
        profile.abuse_risk_bps = raw.saturating_sub(decay);

        let threshold = Self::abuse_quarantine_threshold(env);
        if threshold > 0 && profile.abuse_risk_bps >= threshold {
            profile.auto_refund_disqualified_until = env
                .ledger()
                .timestamp()
                .saturating_add(ABUSE_QUARANTINE_PERIOD_SECS);
        }

        env.storage()
            .instance()
            .set(&CustomerAbuseKey::Profile(customer.clone()), &profile);
    }

    pub(crate) fn abuse_quarantine_threshold(env: &Env) -> u32 {
        env.storage()
            .instance()
            .get(&CustomerAbuseKey::QuarantineThresholdBps)
            .unwrap_or(0)
    }

    pub(crate) fn is_auto_refund_disqualified(env: &Env, profile: &CustomerRefundProfile) -> bool {
        let threshold = Self::abuse_quarantine_threshold(env);
        env.ledger().timestamp() < profile.auto_refund_disqualified_until
            || (threshold > 0 && profile.abuse_risk_bps >= threshold)
    }

    /// Mark whether a given customer tier qualifies for VIP instant refund approval
    /// under a merchant's refund policy.
    ///
    /// # Arguments
    /// * `merchant` - The merchant configuring the VIP tier (must authenticate).
    /// * `tier_id` - The customer tier level being flagged.
    /// * `is_vip` - Whether the tier qualifies for automatic instant approval.
    pub fn set_vip_tier_policy(
        env: Env,
        merchant: Address,
        tier_id: u32,
        is_vip: bool,
    ) -> Result<(), Error> {
        merchant.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::VipTierPolicy(merchant, tier_id), &is_vip);
        Ok(())
    }

    /// Check whether the given customer's verified tier assignment is flagged as a
    /// VIP tier by the merchant, qualifying the refund for automatic instant approval.
    pub(crate) fn is_vip_tier_customer(env: &Env, merchant: &Address, customer: &Address) -> bool {
        let tier_id_opt: Option<u32> = env
            .storage()
            .instance()
            .get(&DataKey::CustomerTier(customer.clone()));
        match tier_id_opt {
            Some(tier_id) => env
                .storage()
                .instance()
                .get(&DataKey::VipTierPolicy(merchant.clone(), tier_id))
                .unwrap_or(false),
            None => false,
        }
    }

    /// Get the tier level assigned to a customer.
    ///
    /// # Arguments
    /// * `customer` - The customer address to query.
    ///
    /// # Returns
    /// The tier ID if assigned, `None` otherwise.
    pub fn get_customer_tier(env: Env, customer: Address) -> Option<u32> {
        env.storage()
            .instance()
            .get(&DataKey::CustomerTier(customer))
    }
}
