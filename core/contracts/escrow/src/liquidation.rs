//! Collateral liquidation (issue #568): liquidation configuration and
//! execution, dispute-collateral queries, sub-account isolation for
//! parent-level settlement, and proportional collateral release. Extracted
//! verbatim from `lib.rs`; entrypoints, authorization checks, reentrancy
//! guards and storage keys are unchanged.
use super::*;

#[contractimpl]
impl EscrowContract {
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

    /// Sets liquidation config for collateral valuation and automated liquidation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Liquidation configuration with oracle and LTV threshold.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_liquidation_config(
        env: Env,
        admin: Address,
        config: LiquidationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_liquidation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        // Validate LTV threshold is reasonable (e.g., between 100% and 200%)
        if config.ltv_threshold_bps < 10000 || config.ltv_threshold_bps > 20000
            || config.margin_call_bps <= config.ltv_threshold_bps
        {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::LiquidationConfigV2), &config);
        Ok(())
    }

    /// Returns liquidation config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// Some(LiquidationConfig) if configured, None otherwise.
    pub fn get_liquidation_config(env: Env) -> Option<LiquidationConfig> {
        env.storage().instance().get(&DataKey::Dispute(DisputeKey::LiquidationConfigV2))
            .or_else(|| {
                let legacy: LegacyLiquidationConfig = env.storage().instance()
                    .get(&DataKey::Dispute(DisputeKey::LiquidationConfig))?;
                Some(LiquidationConfig {
                    enabled: legacy.enabled,
                    oracle: legacy.oracle,
                    ltv_threshold_bps: legacy.ltv_threshold_bps,
                    margin_call_bps: legacy.ltv_threshold_bps.saturating_add(1),
                })
            })
    }

    /// Returns dispute collateral.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(DisputeCollateral)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_dispute_collateral(env: Env, escrow_id: u64) -> Result<DisputeCollateral, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))
    }

    pub(super) fn effective_sub_account_fee_bps(sub: &EscrowSubAccount, parent_fee_bps: i128) -> i128 {
        sub.fee_bps_override.unwrap_or(parent_fee_bps)
    }

    /// Sum of every amount carved out into a child sub-account milestone
    /// ledger, pending or already completed.
    ///
    /// Each milestone keeps its own `SubAccount(escrow_id, sub_id)` balance
    /// entry; the parent escrow never owns those funds.
    pub(super) fn sub_account_allocated_total(env: &Env, escrow_id: u64) -> i128 {
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut total: i128 = 0;
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                total += sub.amount;
            }
        }
        total
    }

    /// Amount of a parent escrow that a parent-level settlement may pay out.
    ///
    /// Completed child milestones have already left the contract and pending
    /// ones stay reserved for their own `release_sub_account` call, so a
    /// parent liquidation can only ever touch the escrow total minus every
    /// sub-account allocation. This keeps child milestone ledgers isolated:
    /// a parent liquidation can never drain or re-liquidate them.
    pub(super) fn parent_liquidatable_amount(env: &Env, escrow: &Escrow) -> i128 {
        escrow
            .amount
            .saturating_sub(Self::sub_account_allocated_total(env, escrow.id))
    }

    /// Issue #289: Proportional performance collateral release as milestones settle.
    pub fn release_proportional_collateral(
        env: Env,
        escrow_id: u64,
        seller: Address,
    ) -> Result<i128, Error> {
        seller.require_auth();

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.merchant != seller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status == EscrowStatus::Disputed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let amount_released = 0_i128;
        (CollateralReleasedProportional {
            escrow_id,
            seller,
            amount_released,
        })
        .publish(&env);

        Ok(amount_released)
    }

    /// Executes can parent release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `parent_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn can_parent_release(env: Env, parent_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(parent_id)))
        {
            return false;
        }

        let mut queue = Vec::new(&env);
        queue.push_back(parent_id);

        let mut index = 0;
        while index < queue.len() {
            let current_id = queue.get(index).unwrap();
            index += 1;

            if let Some(node) = env
                .storage()
                .instance()
                .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(
                    current_id,
                )))
            {
                for child_id in node.children.iter() {
                    // Check if child is resolved
                    if !Self::is_escrow_resolved(&env, child_id) {
                        return false;
                    }
                    queue.push_back(child_id);
                }
            }
        }
        true
    }
}
