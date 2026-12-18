//! EscrowContract entry points and helpers, part 3 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Submits evidence batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `evidence_items` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u32)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn submit_evidence_batch(
        env: Env,
        caller: Address,
        escrow_id: u64,
        evidence_items: Vec<Bytes>,
    ) -> Result<u32, Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence_batch")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        const MAX_BATCH: u32 = 10;
        const MAX_HASH_LEN: u32 = 64;
        if evidence_items.len() > MAX_BATCH {
            return Err(Error::Escrow(EscrowError::BatchTooLarge));
        }
        for item in evidence_items.iter() {
            if item.len() > MAX_HASH_LEN {
                return Err(Error::Escrow(EscrowError::EvidenceLimitExceeded));
            }
        }

        let now = env.ledger().timestamp();

        // Enforce evidence deadline and apply grace period extension if submitted close to deadline
        if let Some(mut deadline) = escrow.evidence_deadline {
            if now > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: now,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }

            // Issue #108: Grace period front-running mitigation
            const GRACE_TRIGGER_WINDOW: u64 = 7200; // 2 hours
            const GRACE_EXTENSION_DURATION: u64 = 86400; // 24 hours
            if deadline.saturating_sub(now) <= GRACE_TRIGGER_WINDOW {
                let previous_deadline = deadline;
                deadline = deadline.saturating_add(GRACE_EXTENSION_DURATION);
                let mut updated_escrow = escrow.clone();
                updated_escrow.evidence_deadline = Some(deadline);
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::Data(escrow_id)),
                    &updated_escrow,
                );

                EvidenceDeadlineExtended {
                    escrow_id,
                    previous_deadline,
                    new_deadline: deadline,
                    extended_at: now,
                }
                .publish(&env);
            }
        }
        let page_num: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidencePageCount(escrow_id)))
            .unwrap_or(0);

        let mut page: Vec<Evidence> = Vec::new(&env);
        for item in evidence_items.iter() {
            let ipfs_hash = EscrowContract::evidence_bytes_to_label_string(&env, item);
            page.push_back(Evidence {
                submitter: caller.clone(),
                ipfs_hash,
                submitted_at: now,
            });
        }

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidencePage(escrow_id, page_num)),
            &page,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidencePageCount(escrow_id)),
            &(page_num + 1),
        );

        Ok(page_num + 1)
    }

    /// Returns evIDence page.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `page` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Evidence> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence_page(env: Env, escrow_id: u64, page: u32) -> Vec<Evidence> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidencePage(escrow_id, page)))
            .unwrap_or(Vec::new(&env))
    }

    /// Escalates a dispute for the specified escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn escalate_dispute(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "escalate_dispute")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        escrow.escalation_level = escrow.escalation_level.saturating_add(1);
        let now = env.ledger().timestamp();
        escrow.escalated_at = Some(now);
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let deadline = now.saturating_add(escrow.escalation_timeout);
        Self::enqueue_escalation(&env, escrow_id, deadline);

        DisputeEscalated {
            escrow_id,
            level: escrow.escalation_level,
        }
        .publish(&env);
        Ok(())
    }

    /// Automatically resolves a dispute or action when conditions are met.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn auto_resolve_dispute(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "auto_resolve_dispute")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        let now = env.ledger().timestamp();
        let last = if escrow.last_activity_at == 0 {
            escrow.dispute_started_at
        } else {
            escrow.last_activity_at
        };
        let timeout = escrow.escalation_timeout;
        if now.saturating_sub(last) < timeout {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }
        let release_to_merchant = EscrowContract::weighted_auto_resolve(&env, escrow_id);
        let (winner, loser) = if release_to_merchant {
            (escrow.merchant.clone(), escrow.customer.clone())
        } else {
            (escrow.customer.clone(), escrow.merchant.clone())
        };
        escrow.status = if release_to_merchant {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        EscrowContract::update_reputation_on_dispute_outcome(&env, &winner, &loser);
        // Child sub-account milestone ledgers are isolated from the parent.
        let distributable = Self::parent_liquidatable_amount(&env, &escrow);
        EscrowResolved {
            escrow_id,
            released_to_merchant: release_to_merchant,
            amount: distributable,
        }
        .publish(&env);
        Ok(())
    }

    /// Sets escalation config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `timeout_seconds` - Parameter value.
    /// * `favor` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_escalation_config(
        env: Env,
        admin: Address,
        timeout_seconds: u64,
        favor: AutoResolveFavor,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_escalation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        let cfg = EscalationConfig {
            timeout_seconds,
            favor,
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EscalationConfig), &cfg);
        Ok(())
    }

    /// Executes check escalation timeout.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn check_escalation_timeout(env: Env, escrow_id: u64) -> bool {
        let escrow: Option<Escrow> = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)));
        let escrow = match escrow {
            Some(e) => e,
            None => return false,
        };
        if let Some(escalated_at) = escrow.escalated_at {
            let now = env.ledger().timestamp();
            now.saturating_sub(escalated_at) >= escrow.escalation_timeout
        } else {
            false
        }
    }

    /// Triggers the specified timeout or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn trigger_timeout_resolution(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "trigger_timeout_resolution")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        let escalated_at = escrow
            .escalated_at
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))?;

        let now = env.ledger().timestamp();
        if now.saturating_sub(escalated_at) < escrow.escalation_timeout {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }

        // Evidence-aware default: a timeout must not silently favor the configured
        // party when only one side produced evidence, and it cannot decide fairly
        // when both sides did. Only an evidence-free dispute falls back to the
        // configured default.
        let (customer_evidence, merchant_evidence) =
            EscrowContract::evidence_submission_status(&env, escrow_id);

        if customer_evidence && merchant_evidence {
            // Both parties filed evidence: escalating to a human/third-party
            // arbitrator is required instead of auto-refunding the customer.
            return Err(Error::Action(ActionError::ArbitrationRequired));
        }

        let favor = if customer_evidence {
            AutoResolveFavor::Customer
        } else if merchant_evidence {
            AutoResolveFavor::Merchant
        } else {
            escrow.auto_resolve_in_favor_of.clone()
        };

        // CEI: persist the final status and remove the escrow from the
        // escalation queue before any token transfer.
        escrow.status = match &favor {
            AutoResolveFavor::Merchant => EscrowStatus::Released,
            AutoResolveFavor::Customer | AutoResolveFavor::SplitEqual => EscrowStatus::Resolved,
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        Self::dequeue_escalation(&env, escrow_id);

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);

        match &favor {
            AutoResolveFavor::Customer => {
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.customer,
                    distributable,
                )?;
            }
            AutoResolveFavor::Merchant => {
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.merchant,
                    distributable,
                )?;
            }
            AutoResolveFavor::SplitEqual => {
                let half = escrow.amount / 2;
                let remainder = escrow.amount - half;
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.customer,
                    half,
                )?;
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.merchant,
                    remainder,
                )?;
            }
        }

        (TimeoutResolutionTriggered {
            escrow_id,
            favor,
            resolved_at: now,
        })
        .publish(&env);

        Ok(())
    }

    /// Processes expired escalation deadlines using the indexed queue rather than
    /// scanning all escrows. Only buckets with deadline ≤ current ledger time are read.
    pub fn process_escalation_timeouts(env: Env, limit: u32) -> u32 {
        let now = env.ledger().timestamp();
        let index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(&env));

        let mut processed = 0u32;
        let mut remaining_index = Vec::new(&env);
        let mut i = 0u32;
        let len = index.len();

        while i < len {
            let deadline = index.get(i).unwrap();
            if deadline > now {
                remaining_index.push_back(deadline);
                i += 1;
                while i < len {
                    remaining_index.push_back(index.get(i).unwrap());
                    i += 1;
                }
                break;
            }

            let ids: Vec<u64> = env
                .storage()
                .instance()
                .get(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
                .unwrap_or(Vec::new(&env));

            let mut remaining_ids = Vec::new(&env);
            let mut j = 0u32;
            while j < ids.len() {
                let escrow_id = ids.get(j).unwrap();
                if processed >= limit {
                    remaining_ids.push_back(escrow_id);
                } else if Self::trigger_timeout_resolution(env.clone(), escrow_id).is_ok() {
                    processed += 1;
                } else {
                    remaining_ids.push_back(escrow_id);
                }
                j += 1;
            }

            if !remaining_ids.is_empty() {
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
                    &remaining_ids,
                );
                remaining_index.push_back(deadline);
            } else {
                env.storage()
                    .instance()
                    .remove(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)));
            }
            i += 1;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &remaining_index,
        );

        processed
    }

    /// Resolves a dispute or appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `release_to_merchant` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn resolve_dispute(
        env: Env,
        admin: Address,
        escrow_id: u64,
        release_to_merchant: bool,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "resolve_dispute")?;

        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }

        Self::internal_resolve_dispute(env, admin, escrow_id, release_to_merchant)
    }

    pub(crate) fn internal_resolve_dispute(
        env: Env,
        _admin: Address,
        escrow_id: u64,
        release_to_merchant: bool,
    ) -> Result<(), Error> {
        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only resolve if status is Disputed
        match escrow.status {
            EscrowStatus::Disputed => {
                escrow.status = if release_to_merchant {
                    EscrowStatus::Released
                } else {
                    EscrowStatus::Resolved
                };
            }
            _ => return Err(Error::Action(ActionError::NotDisputed)),
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        Self::dequeue_escalation(&env, escrow_id);

        let (winner, loser) = if release_to_merchant {
            (escrow.merchant.clone(), escrow.customer.clone())
        } else {
            (escrow.customer.clone(), escrow.merchant.clone())
        };

        // CEI: clear the collateral record before paying it out so it cannot
        // be distributed twice.
        let collateral: Option<DisputeCollateral> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        if collateral.is_some() {
            env.storage()
                .instance()
                .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        }

        EscrowContract::update_reputation_on_dispute_outcome(&env, &winner, &loser);

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_resolutions += 1;
        analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
            (analytics.total_disputes as i128 * 10000) / analytics.total_escrows_created as i128
        } else {
            0
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &escrow.customer, |a| {
            a.total_resolutions += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &escrow.merchant, |a| {
            a.total_resolutions += 1;
        });

        // CEI: all state (status, collateral record, reputation, analytics) is
        // persisted above. External token transfers happen last.

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // Transfer main escrow funds to the dispute winner
        Self::transfer_if_token_contract(&env, &escrow.token, &winner, distributable)?;

        // Distribute collateral to the dispute winner
        if let Some(collateral) = collateral {
            let token_client = token::Client::new(&env, &collateral.token);
            token_client.transfer(&env.current_contract_address(), &winner, &collateral.amount);

            if winner == collateral.disputing_party {
                CollateralReturned {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            } else {
                CollateralForfeited {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            }
        }

        EscrowResolved {
            escrow_id,
            released_to_merchant: release_to_merchant,
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes liquidation of collateral when oracle price falls below LTV threshold.
    ///
    /// This function allows any caller (liquidator) to trigger liquidation when the
    /// collateral's market valuation relative to escrow debt falls below the configured
    /// loan-to-value (LTV) threshold. The liquidator receives the collateral in exchange
    /// for settling the outstanding escrow debt.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `liquidator` - The address triggering liquidation (receives collateral)
    /// * `escrow_id` - The ID of the escrow with collateral
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// * `NotFound` - Escrow or liquidation config does not exist
    /// * `InvalidStatus` - Escrow is not in Disputed status or collateral is insufficient
    /// * `ReleaseNotYetAvailable` - LTV ratio is still above the liquidation threshold
    pub fn liquidate_collateral(
        env: Env,
        liquidator: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        liquidator.require_auth();
        Self::require_not_paused(&env, "liquidate_collateral")?;

        let (escrow, collateral, config) = Self::collateral_position(&env, escrow_id)?;
        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Liquidation can only occur when collateral is deposited in a dispute
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Get liquidation config
        let config = Self::get_liquidation_config(env.clone())
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if !config.enabled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Get collateral deposit record
        let collateral = env
            .storage()
            .instance()
            .get::<DataKey, DisputeCollateral>(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)))
            .ok_or(Error::Action(ActionError::InsufficientCollateral))?;

        // Call oracle to get current collateral price
        let price_data = Self::get_oracle_price(env.clone(), &config.oracle)?;
        let report = Self::collateral_health_report(&env, &escrow, &collateral, &config, price_data.price);
        if report.status != CollateralHealthStatus::Liquidatable {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // Transfer escrow amount to liquidator to settle debt
        Self::transfer_if_token_contract(&env, &escrow.token, &liquidator, escrow.amount)?;

        // Transfer collateral to liquidator
        let collateral_client = token::Client::new(&env, &collateral.token);
        collateral_client.transfer(
            &env.current_contract_address(),
            &liquidator,
            &collateral.amount,
        );

        // Update escrow status to Resolved
        let mut updated_escrow = escrow;
        updated_escrow.status = EscrowStatus::Resolved;
        updated_escrow.last_activity_at = env.ledger().timestamp();
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(escrow_id)),
            &updated_escrow,
        );
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &updated_escrow));

        // Remove collateral record
        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));

        // Emit liquidation event
        LiquidationTriggered {
            escrow_id,
            liquidator,
            collateral_amount: collateral.amount,
            collateral_price: price_data.price,
            ltv_ratio_bps: report.health_factor_bps,
            triggered_at: env.ledger().timestamp(),
        }
        .publish(&env);

        Ok(())
    }

    /// Queries oracle for collateral price data.
    pub(crate) fn get_oracle_price(env: Env, oracle_config: &OracleConfig) -> Result<OraclePriceData, Error> {
        let price: OraclePriceData = env.invoke_contract(
            &oracle_config.oracle_address,
            &Symbol::new(&env, "get_price"),
            (oracle_config.price_feed_id.clone(),).into_val(&env),
        );
        let now = env.ledger().timestamp();
        if price.timestamp > now || now - price.timestamp > oracle_config.staleness_threshold {
            return Err(Error::Action(ActionError::StaleOraclePrice));
        }
        if price.price <= 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        Ok(price)
    }

    /// Returns an advisory dispute recommendation derived from the customer's
    /// and merchant's reputation scores. The result is purely advisory and
    /// `resolve_dispute` does not consult or enforce it. A score difference
    /// below 100 yields `Inconclusive`.
    pub fn get_dispute_recommendation(env: Env, escrow_id: u64) -> DisputeRecommendation {
        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let customer_rep = EscrowContract::get_or_default_reputation(&env, &escrow.customer);
        let merchant_rep = EscrowContract::get_or_default_reputation(&env, &escrow.merchant);

        let customer_score = customer_rep.score as i128;
        let merchant_score = merchant_rep.score as i128;

        let diff = merchant_score - customer_score;
        let abs_diff = if diff < 0 { -diff } else { diff };

        let recommendation = if abs_diff < 100 {
            DisputeOutcome::Inconclusive
        } else if diff > 0 {
            DisputeOutcome::FavorMerchant
        } else {
            DisputeOutcome::FavorCustomer
        };

        let confidence_bps = abs_diff.min(10000) as u32;

        DisputeRecommendationGenerated {
            escrow_id,
            outcome: recommendation.clone(),
            confidence_bps,
        }
        .publish(&env);

        DisputeRecommendation {
            escrow_id,
            customer_score,
            merchant_score,
            recommendation,
            confidence_bps,
        }
    }

    // ── Issue #218: Rubric-weighted AI/Oracle dispute recommendation ─────────

    /// Registers the authorized dispute oracle address and the fast-track
    /// confidence threshold.  Only an admin may call this.
    ///
    /// # Arguments
    /// * `env`                      - Soroban environment.
    /// * `admin`                    - An active admin address.
    /// * `oracle`                   - The oracle address that will be permitted
    ///   to call `submit_dispute_recommendation`.
    /// * `fast_track_threshold_bps` - Minimum `confidence_bps` required for
    ///   permissionless finalization (e.g. `9_000` = 90 %).
    ///
    /// # Errors
    /// Returns `BasicError::NotAnAdmin` if the caller is not an admin.
    pub fn set_dispute_oracle(
        env: Env,
        admin: Address,
        oracle: Address,
        fast_track_threshold_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_dispute_oracle")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::DisputeOracle), &oracle);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::FastTrackThresholdBps),
            &fast_track_threshold_bps,
        );
        Ok(())
    }

    /// Submits a rubric-weighted oracle recommendation for a disputed escrow.
    ///
    /// The caller must be the configured dispute oracle (set via
    /// `set_dispute_oracle`).  The escrow must be in `Disputed` status.
    ///
    /// # Arguments
    /// * `env`                      - Soroban environment.
    /// * `oracle`                   - Oracle address (must match the registered oracle).
    /// * `escrow_id`                - Disputed escrow.
    /// * `recommended_buyer_bps`    - Fraction of escrow amount for the buyer,
    ///   in basis points (0–10 000).
    /// * `recommended_seller_bps`   - Fraction of escrow amount for the seller,
    ///   in basis points (0–10 000).
    ///   Invariant: `recommended_buyer_bps + recommended_seller_bps == 10_000`.
    /// * `confidence_bps`           - Oracle confidence score (0–10 000).
    /// * `rubric_hash`              - Hash of the off-chain rubric document.
    /// * `challenge_window_seconds` - Duration (seconds) of the veto window.
    ///
    /// # Errors
    /// * `NotDisputeOracle`         — caller is not the registered oracle.
    /// * `NotDisputed`              — escrow is not in `Disputed` status.
    /// * `InvalidRubricSplit`       — bps do not sum to 10 000.
    /// * `RecommendationNotPending` — a pending evaluation already exists.
    pub fn submit_dispute_recommendation(
        env: Env,
        oracle: Address,
        escrow_id: u64,
        recommended_buyer_bps: u32,
        recommended_seller_bps: u32,
        confidence_bps: u32,
        rubric_hash: BytesN<32>,
        challenge_window_seconds: u64,
    ) -> Result<(), Error> {
        oracle.require_auth();
        Self::require_not_paused(&env, "submit_dispute_recommendation")?;

        // Verify caller is the registered dispute oracle.
        let registered_oracle: Option<Address> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DisputeOracle));
        match registered_oracle {
            Some(ref addr) if *addr == oracle => {}
            _ => return Err(Error::Action(ActionError::NotDisputeOracle)),
        }

        // Escrow must exist and be in Disputed status.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        // Enforce bps invariant.
        if recommended_buyer_bps
            .checked_add(recommended_seller_bps)
            .unwrap_or(u32::MAX)
            != 10_000
        {
            return Err(Error::Action(ActionError::InvalidRubricSplit));
        }

        // Reject a second submission when a non-finalized, non-vetoed evaluation exists.
        let existing: Option<DisputeRubricEvaluation> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)));
        if let Some(ref eval) = existing {
            if !eval.finalized && !eval.buyer_vetoed && !eval.seller_vetoed {
                return Err(Error::Action(ActionError::RecommendationNotPending));
            }
        }

        let now = env.ledger().timestamp();
        let challenge_window_ends_at = now.saturating_add(challenge_window_seconds);

        let evaluation = DisputeRubricEvaluation {
            escrow_id,
            recommended_buyer_bps,
            recommended_seller_bps,
            confidence_bps,
            rubric_hash,
            oracle_signer: oracle.clone(),
            challenge_window_ends_at,
            finalized: false,
            buyer_vetoed: false,
            seller_vetoed: false,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &evaluation,
        );

        DisputeRubricSubmitted {
            escrow_id,
            oracle_signer: oracle,
            recommended_buyer_bps,
            recommended_seller_bps,
            confidence_bps,
            challenge_window_ends_at,
        }
        .publish(&env);

        Ok(())
    }

    /// Allows the buyer (customer) or seller (merchant) to veto an oracle
    /// rubric recommendation during the challenge window, escalating the
    /// dispute to full human / multi-party arbitration.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `caller`    - The buyer or seller who wishes to veto.
    /// * `escrow_id` - The disputed escrow.
    ///
    /// # Errors
    /// * `NotFound`                 - Escrow not found.
    /// * `Unauthorized`             - Caller is neither buyer nor seller.
    /// * `RecommendationNotPending` - No active evaluation exists.
    /// * `RecommendationVetoed`     - Challenge window has already closed or
    ///   the evaluation was already finalized / vetoed.
    pub fn reject_dispute_recommendation(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "reject_dispute_recommendation")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut eval: DisputeRubricEvaluation = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)))
            .ok_or(Error::Action(ActionError::RecommendationNotPending))?;

        // Cannot veto once finalized.
        if eval.finalized {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }
        // Cannot veto after the challenge window has closed.
        let now = env.ledger().timestamp();
        if now >= eval.challenge_window_ends_at {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }

        // Record the veto on the correct side.
        if caller == escrow.customer {
            eval.buyer_vetoed = true;
        } else {
            eval.seller_vetoed = true;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &eval,
        );

        DisputeRubricVetoed {
            escrow_id,
            vetoed_by: caller,
            vetoed_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Permissionlessly finalizes a rubric recommendation once both conditions
    /// are met:
    ///
    /// 1. The challenge window (`challenge_window_ends_at`) has passed without
    ///    either party vetoing.
    /// 2. The evaluation's `confidence_bps >= fast_track_threshold_bps`.
    ///
    /// Funds are distributed proportionally according to
    /// `recommended_buyer_bps` / `recommended_seller_bps`.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - The disputed escrow to finalize.
    ///
    /// # Errors
    /// * `NotFound`                 - Escrow not found.
    /// * `RecommendationNotPending` - No evaluation stored for this escrow.
    /// * `RecommendationVetoed`     - A party vetoed; use standard arbitration.
    /// * `ChallengeWindowOpen`      - Challenge window has not yet elapsed.
    /// * `ConfidenceBelowFastTrack` - Confidence is below the fast-track threshold.
    pub fn finalize_recommended_resolution(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "finalize_recommended_resolution")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut eval: DisputeRubricEvaluation = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)))
            .ok_or(Error::Action(ActionError::RecommendationNotPending))?;

        // A vetoed evaluation must go through standard arbitration.
        if eval.buyer_vetoed || eval.seller_vetoed {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }
        // An already-finalized evaluation cannot be executed twice.
        if eval.finalized {
            return Err(Error::Action(ActionError::RecommendationNotPending));
        }

        let now = env.ledger().timestamp();
        // Challenge window must have closed.
        if now < eval.challenge_window_ends_at {
            return Err(Error::Action(ActionError::ChallengeWindowOpen));
        }

        // Confidence must meet or exceed the fast-track threshold.
        let threshold_bps: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::FastTrackThresholdBps))
            .unwrap_or(9_000u32);
        if eval.confidence_bps < threshold_bps {
            return Err(Error::Action(ActionError::ConfidenceBelowFastTrack));
        }

        // ── CEI: mark finalized + update escrow status before any transfer ──
        eval.finalized = true;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &eval,
        );
        Self::dequeue_escalation(&env, escrow_id);

        // Split (integer truncation; any dust goes to seller).
        let total = escrow.amount;
        let buyer_amount = total * eval.recommended_buyer_bps as i128 / 10_000i128;
        let seller_amount = total - buyer_amount;

        // Status: if buyer gets 0 the whole amount went to seller → Released.
        escrow.status = if buyer_amount == 0 {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // ── Token transfers ───────────────────────────────────────────────
        if buyer_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.customer,
                buyer_amount,
            )?;
        }
        if seller_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                seller_amount,
            )?;
        }

        DisputeRubricFinalized {
            escrow_id,
            buyer_amount,
            seller_amount,
            finalized_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Files a record or claim for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appellant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `reason_hash` - Hash representing the reason for the action.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn file_dispute_appeal(
        env: Env,
        appellant: Address,
        escrow_id: u64,
        reason_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        appellant.require_auth();
        Self::require_not_paused(&env, "file_dispute_appeal")?;

        // Check if escrow exists and is in Resolved or Released status from initial dispute
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Appellant must be one of the parties
        if appellant != escrow.customer && appellant != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Get current dispute round
        let current_round = EscrowContract::get_dispute_round(env.clone(), escrow_id);

        // Maximum of two rounds (Initial + Appeal); third appeal not allowed
        if current_round == DisputeRound::Final {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // The appeal window is open strictly before its deadline: an appeal is
        // accepted only while `now < dispute_started_at + APPEAL_WINDOW_SECONDS`.
        // Filing exactly at the deadline belongs to the closed window, which keeps
        // the boundary deterministic (no `<` vs `<=` ambiguity) and mirrors the
        // `expire_appeal` check that requires `now > appeal_deadline`.
        let now = env.ledger().timestamp();
        let dispute_time = escrow.dispute_started_at;
        let appeal_deadline = dispute_time.saturating_add(APPEAL_WINDOW_SECONDS);

        if now >= appeal_deadline {
            AppealWindowClosed {
                escrow_id,
                appellant: appellant.clone(),
                attempted_at: now,
                appeal_deadline,
            }
            .publish(&env);
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Check if an appeal has already been filed for this round
        let appeals_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::AppealCounter))
            .unwrap_or(0);

        for i in 0..appeals_count {
            if let Some(appeal) = env
                .storage()
                .instance()
                .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(i)))
            {
                if appeal.escrow_id == escrow_id && !appeal.resolved {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
            }
        }

        // Create new appeal
        let appeal_id = appeals_count;
        let appeal_deadline = now.saturating_add(APPEAL_WINDOW_SECONDS);

        let appeal = DisputeAppeal {
            appeal_id,
            escrow_id,
            round: DisputeRound::Appeal,
            appellant: appellant.clone(),
            reason_hash,
            filed_at: now,
            appeal_deadline,
            resolved: false,
        };

        // Persist appeal record for compliance and audit purposes
        let appeal_record = AppealRecord {
            appellant: appellant.clone(),
            filed_at: now,
            reason_code: String::from_str(&env, "DISPUTE_APPEAL"),
            status: AppealStatus::Pending,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::AppealRecord(escrow_id, appeal_id)),
            &appeal_record,
        );

        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::AppealCounter),
            &(appeals_count + 1),
        );

        // Update dispute round to Appeal
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Appeal,
        );

        DisputeAppealFiled {
            appeal_id,
            escrow_id,
            appellant,
            filed_at: now,
            appeal_deadline,
        }
        .publish(&env);

        Ok(appeal_id)
    }

    /// Returns dispute round.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested DisputeRound value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_dispute_round(env: Env, escrow_id: u64) -> DisputeRound {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Round(escrow_id)))
            .unwrap_or(DisputeRound::Initial)
    }

    /// Resolves a dispute or appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `appeal_id` - Identifier for the requested object.
    /// * `in_favour_of` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn resolve_appeal(
        env: Env,
        admin: Address,
        appeal_id: u64,
        in_favour_of: Address,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "resolve_appeal")?;

        // Check multisig admin authorization
        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }

        // Get the appeal
        let mut appeal = env
            .storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if appeal.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let escrow_id = appeal.escrow_id;

        // Get the escrow
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Verify that in_favour_of is one of the parties
        if in_favour_of != escrow.customer && in_favour_of != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Determine the loser
        let loser = if in_favour_of == escrow.customer {
            escrow.merchant.clone()
        } else {
            escrow.customer.clone()
        };

        // Resolve appeal
        appeal.resolved = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);

        // Update dispute round to Final
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Final,
        );

        // Call internal resolution logic with senior arbitrators
        let now = env.ledger().timestamp();

        // Update reputation scores based on appeal outcome
        EscrowContract::update_reputation_on_dispute_outcome(&env, &in_favour_of, &loser);

        // Update escrow status
        let mut escrow_mut = escrow;
        escrow_mut.status = EscrowStatus::Resolved;
        escrow_mut.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow_mut);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow_mut));

        // CEI: clear the collateral record before paying it out so it cannot
        // be distributed twice.
        let collateral: Option<DisputeCollateral> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        if collateral.is_some() {
            env.storage()
                .instance()
                .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        }

        // Update analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_resolutions += 1;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &escrow_mut.customer, |a| {
            a.total_resolutions += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &escrow_mut.merchant, |a| {
            a.total_resolutions += 1;
        });

        // CEI: appeal, round, status, collateral record and analytics are all
        // persisted above. External token transfers happen last.

        // Transfer funds to the party in favor
        Self::transfer_if_token_contract(
            &env,
            &escrow_mut.token,
            &in_favour_of,
            escrow_mut.amount,
        )?;

        // Handle collateral distribution if any
        if let Some(collateral) = collateral {
            let token_client = token::Client::new(&env, &collateral.token);
            token_client.transfer(
                &env.current_contract_address(),
                &in_favour_of,
                &collateral.amount,
            );

            if in_favour_of == collateral.disputing_party {
                CollateralReturned {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            } else {
                CollateralForfeited {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            }
        }

        AppealResolved {
            appeal_id,
            escrow_id,
            in_favor_of: in_favour_of,
            resolved_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Expires an unresolved dispute appeal once its `appeal_deadline` has passed.
    ///
    /// Permissionless counterpart to [`resolve_appeal`], mirroring
    /// [`trigger_timeout_resolution`] for the initial dispute stage. If an admin never
    /// calls `resolve_appeal`, anyone may call this once `now > appeal_deadline` to force
    /// finality so the escrow is not stuck in the `Appeal` round indefinitely.
    ///
    /// The pre-appeal outcome stands: the escrow funds were already distributed to the
    /// winner during the initial dispute resolution, so no transfer is performed here.
    /// The appeal is rejected and the dispute round advanced to `Final`.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appeal_id` - Identifier of the appeal to expire.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// * `NotFound` - the appeal or its escrow does not exist.
    /// * `AlreadyProcessed` - the appeal has already been resolved or expired.
    /// * `TimeoutNotReached` - the appeal deadline has not yet passed.
    pub fn expire_appeal(env: Env, appeal_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "expire_appeal")?;
        let mut appeal = env
            .storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if appeal.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        if now <= appeal.appeal_deadline {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }

        let escrow_id = appeal.escrow_id;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        // Mark the appeal resolved and advance the round to Final so the dispute state
        // machine can no longer be blocked in the Appeal round.
        appeal.resolved = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Final,
        );

        // Reflect the timeout in the persisted audit record.
        if let Some(mut record) =
            env.storage()
                .instance()
                .get::<DataKey, AppealRecord>(&DataKey::Dispute(DisputeKey::AppealRecord(
                    escrow_id, appeal_id,
                )))
        {
            record.status = AppealStatus::Rejected;
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::AppealRecord(escrow_id, appeal_id)),
                &record,
            );
        }

        // The pre-appeal outcome stands. Funds were already transferred to the winner
        // during the initial dispute resolution, so we only record which party the
        // upheld outcome favored (Released => merchant, otherwise => customer).
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        let upheld_in_favor_of = if escrow.status == EscrowStatus::Released {
            escrow.merchant.clone()
        } else {
            escrow.customer.clone()
        };

        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        AppealExpired {
            appeal_id,
            escrow_id,
            upheld_in_favor_of,
            expired_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appeal_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_appeal(env: Env, appeal_id: u64) -> Option<DisputeAppeal> {
        env.storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
    }

    /// Returns escrows by customer.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Escrow> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrows_by_customer(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Escrow> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);

        let mut escrows = Vec::new(&env);
        let start = offset;
        let end = (offset + limit).min(total_count);

        for i in start..end {
            if let Some(escrow_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Escrow(EscrowKey::CustomerList(
                    customer.clone(),
                    i,
                )))
            {
                if let Some(escrow) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    escrows.push_back(escrow);
                }
            }
        }

        escrows
    }

    /// Returns escrow count by customer.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_count_by_customer(env: Env, customer: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer)))
            .unwrap_or(0)
    }

    /// Returns escrows by merchant.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Escrow> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrows_by_merchant(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Escrow> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);

        let mut escrows = Vec::new(&env);
        let start = offset;
        let end = (offset + limit).min(total_count);

        for i in start..end {
            if let Some(escrow_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Escrow(EscrowKey::MerchantList(
                    merchant.clone(),
                    i,
                )))
            {
                if let Some(escrow) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    escrows.push_back(escrow);
                }
            }
        }

        escrows
    }

    /// Returns escrow count by merchant.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_count_by_merchant(env: Env, merchant: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant)))
            .unwrap_or(0)
    }

    // ── STATE VERIFICATION INTERFACE ──────────────────────────────────────────

    /// Returns true if the escrow exists and its status is Released.
    pub fn is_escrow_released(env: Env, escrow_id: u64) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status == EscrowStatus::Released)
            .unwrap_or(false)
    }

    /// Returns true if the escrow exists and its status is Disputed.
    pub fn is_escrow_disputed(env: Env, escrow_id: u64) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status == EscrowStatus::Disputed)
            .unwrap_or(false)
    }

    /// Returns the current status of an escrow, or EscrowNotFound if it does not exist.
    pub fn get_escrow_status(env: Env, escrow_id: u64) -> Result<EscrowStatus, Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status)
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns the (customer, merchant) address pair for an escrow, or EscrowNotFound.
    pub fn get_escrow_parties(env: Env, escrow_id: u64) -> Result<(Address, Address), Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| (e.customer, e.merchant))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns the locked amount for an escrow, or EscrowNotFound.
    pub fn get_escrow_amount(env: Env, escrow_id: u64) -> Result<i128, Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.amount)
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns true if `address` is the customer or merchant of the given escrow.
    /// Returns false for non-existent escrow IDs or unrelated addresses.
    pub fn verify_escrow_participant(env: Env, escrow_id: u64, address: Address) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.customer == address || e.merchant == address)
            .unwrap_or(false)
    }

    /// Returns the full escrow details. Access is restricted to the escrow
    /// customer, merchant, or an active observer (granted via `add_observer`).
    pub fn get_escrow_details(env: Env, caller: Address, escrow_id: u64) -> Result<Escrow, Error> {
        caller.require_auth();

        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if caller == escrow.customer || caller == escrow.merchant {
            return Ok(escrow);
        }

        if EscrowContract::verify_observer_access(env.clone(), escrow_id, caller) {
            return Ok(escrow);
        }

        Err(Error::Basic(BasicError::Unauthorized))
    }

    /// Grants a time-limited observer role for an escrow. Only the escrow
    /// customer, merchant, or an admin can grant.
    pub fn add_observer(
        env: Env,
        granter: Address,
        escrow_id: u64,
        observer: Address,
        duration_seconds: u64,
    ) -> Result<(), Error> {
        granter.require_auth();
        Self::require_not_paused(&env, "add_observer")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut allowed =
            EscrowContract::verify_escrow_participant(env.clone(), escrow_id, granter.clone());
        if !allowed {
            if let Some(cfg) = env
                .storage()
                .instance()
                .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
            {
                allowed = cfg.admins.contains(&granter);
            }
        }
        if !allowed {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);

        let mut i = 0u64;
        while i < count {
            if let Some(existing) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if existing.observer == observer && existing.expires_at > now {
                    return Err(Error::Action(ActionError::ObserverAlreadyAdded));
                }
            }
            i += 1;
        }

        let obs = EscrowObserver {
            escrow_id,
            observer: observer.clone(),
            granted_by: granter.clone(),
            granted_at: now,
            expires_at: now.saturating_add(duration_seconds),
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Observer(escrow_id, count)),
            &obs,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)),
            &(count + 1),
        );

        Ok(())
    }
}
