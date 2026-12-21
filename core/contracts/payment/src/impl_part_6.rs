//! PaymentContract entry points and helpers, part 6 of 6 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{archival, finality, reconciliation};

#[contractimpl]
impl PaymentContract {
    /// Deposits funds into a prepaid vault for a beneficiary.
    pub fn deposit_prepaid_vault(
        env: Env,
        funder: Address,
        beneficiary: Address,
        merchant_opt: Option<Address>,
        token: Address,
        amount: i128,
        expires_at: Option<u64>,
        transferable: bool,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "deposit_prepaid_vault")?;
        funder.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        if let Some(ref merchant) = merchant_opt {
            Self::require_merchant_not_paused(&env, merchant)?;
            if Self::is_zero_address(&env, merchant) {
                return Err(Error::Feature(FeatureError::InvalidCounterparty));
            }
        }
        if let Some(exp) = expires_at {
            if exp <= env.ledger().timestamp() {
                return Err(Error::Feature(FeatureError::PrepaidVaultExpired));
            }
        }

        token::Client::new(&env, &token).transfer(
            &funder,
            &env.current_contract_address(),
            &amount,
        );

        let counter: u64 =
            storage::get_prepaid_vault(&env, &storage::PrepaidVaultKey::Counter).unwrap_or(0);
        let vault_id = counter + 1;
        let vault = PrepaidVault {
            vault_id,
            owner: beneficiary.clone(),
            merchant: merchant_opt,
            token: token.clone(),
            balance: amount,
            expires_at,
            transferable,
        };
        Self::save_prepaid_vault_internal(&env, &vault);
        storage::set_prepaid_vault(&env, &storage::PrepaidVaultKey::Counter, &vault_id);
        let liab_key = DataKey::Feature(FeatureKey::PrepaidLiability(token.clone()));
        let liab: i128 = storage::get_persistent(&env, &liab_key).unwrap_or(0);
        storage::set_persistent(
            &env,
            &liab_key,
            &liab
                .checked_add(amount)
                .ok_or(Error::Basic(BasicError::InvalidAmount))?,
        );

        (PrepaidVaultDeposited {
            vault_id,
            funder,
            beneficiary,
            token,
            amount,
        })
        .publish(&env);
        Ok(vault_id)
    }

    /// Pays a merchant from a prepaid vault.
    ///
    /// `payment_id_or_merchant` is treated as a merchant when it resolves to a vault
    /// merchant restriction or when no payment id is found in storage.
    pub fn pay_from_prepaid_vault(
        env: Env,
        owner: Address,
        vault_id: u64,
        payment_id_or_merchant: Address,
        amount: i128,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "pay_from_prepaid_vault")?;
        owner.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut vault = Self::get_prepaid_vault_internal(&env, vault_id)?;
        if vault.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(exp) = vault.expires_at {
            if env.ledger().timestamp() > exp {
                return Err(Error::Feature(FeatureError::PrepaidVaultExpired));
            }
        }
        if amount > vault.balance {
            return Err(Error::Feature(
                FeatureError::PrepaidVaultInsufficientBalance,
            ));
        }

        let merchant = if let Some(ref m) = vault.merchant {
            if *m != payment_id_or_merchant {
                // Allow passing payment-related merchant only when it matches restriction.
                // If a payment id is passed mistakenly as address, restriction still protects.
                return Err(Error::Feature(FeatureError::PrepaidVaultMerchantMismatch));
            }
            m.clone()
        } else {
            // Open-loop vault: treat as merchant target directly.
            payment_id_or_merchant.clone()
        };
        Self::require_merchant_not_paused(&env, &merchant)?;
        if Self::is_zero_address(&env, &merchant) {
            return Err(Error::Feature(FeatureError::InvalidCounterparty));
        }

        let new_balance = vault
            .balance
            .checked_sub(amount)
            .ok_or(Error::Basic(BasicError::InvalidAmount))?;
        token::Client::new(&env, &vault.token).transfer(
            &env.current_contract_address(),
            &merchant,
            &amount,
        );
        vault.balance = new_balance;
        Self::save_prepaid_vault_internal(&env, &vault);
        let liab_key = DataKey::Feature(FeatureKey::PrepaidLiability(vault.token.clone()));
        let liab: i128 = storage::get_persistent(&env, &liab_key).unwrap_or(0);
        storage::set_persistent(
            &env,
            &liab_key,
            &liab
                .checked_sub(amount)
                .ok_or(Error::Basic(BasicError::InvalidAmount))?,
        );

        (PrepaidVaultSpent {
            vault_id,
            owner,
            merchant,
            amount,
        })
        .publish(&env);
        Ok(vault_id)
    }

    /// Withdraws unused funds from an open-loop or expired vault.
    pub fn withdraw_unused_prepaid(
        env: Env,
        owner: Address,
        vault_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "withdraw_unused_prepaid")?;
        owner.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut vault = Self::get_prepaid_vault_internal(&env, vault_id)?;
        if vault.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if amount > vault.balance {
            return Err(Error::Feature(
                FeatureError::PrepaidVaultInsufficientBalance,
            ));
        }
        let expired = vault
            .expires_at
            .map(|e| env.ledger().timestamp() > e)
            .unwrap_or(false);
        if vault.merchant.is_some() && !expired {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let new_balance = vault
            .balance
            .checked_sub(amount)
            .ok_or(Error::Basic(BasicError::InvalidAmount))?;
        token::Client::new(&env, &vault.token).transfer(
            &env.current_contract_address(),
            &owner,
            &amount,
        );
        vault.balance = new_balance;
        Self::save_prepaid_vault_internal(&env, &vault);
        let liab_key = DataKey::Feature(FeatureKey::PrepaidLiability(vault.token.clone()));
        let liab: i128 = storage::get_persistent(&env, &liab_key).unwrap_or(0);
        storage::set_persistent(
            &env,
            &liab_key,
            &liab
                .checked_sub(amount)
                .ok_or(Error::Basic(BasicError::InvalidAmount))?,
        );

        (PrepaidVaultWithdrawn {
            vault_id,
            owner,
            amount,
        })
        .publish(&env);
        Ok(())
    }

    /// Transfers a transferable prepaid vault to a new owner.
    pub fn transfer_prepaid_vault(
        env: Env,
        owner: Address,
        vault_id: u64,
        new_owner: Address,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "transfer_prepaid_vault")?;
        owner.require_auth();

        let mut vault = Self::get_prepaid_vault_internal(&env, vault_id)?;
        if vault.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if !vault.transferable || vault.balance == 0 {
            return Err(Error::Feature(FeatureError::PrepaidVaultNotTransferable));
        }
        if let Some(exp) = vault.expires_at {
            if env.ledger().timestamp() > exp {
                return Err(Error::Feature(FeatureError::PrepaidVaultExpired));
            }
        }

        vault.owner = new_owner.clone();
        Self::save_prepaid_vault_internal(&env, &vault);

        (PrepaidVaultTransferred {
            vault_id,
            from: owner,
            to: new_owner,
        })
        .publish(&env);
        Ok(())
    }

    /// Returns a prepaid vault by id.
    pub fn get_prepaid_vault(env: Env, vault_id: u64) -> Result<PrepaidVault, Error> {
        storage::bump_prepaid_vault(&env, &storage::PrepaidVaultKey::Vault(vault_id));
        Self::get_prepaid_vault_internal(&env, vault_id)
    }

    pub(crate) fn extract_public_key(env: &Env, address: &Address) -> BytesN<32> {
        let xdr = address.to_xdr(env);
        // ScVal XDR layout: [0,0,0,18](ScvAddress) [0,0,0,0](Account) [0,0,0,0](Ed25519) [32 bytes PK]
        // PK starts at offset 12
        let mut pk = [0u8; 32];
        for i in 0..32 {
            pk[i] = xdr.get(12 + (i as u32)).unwrap();
        }
        BytesN::from_array(env, &pk)
    }

    pub(crate) fn is_zero_address(env: &Env, address: &Address) -> bool {
        let xdr = address.to_xdr(env);
        // Check if it's a Contract address with all-zero bytes
        // Contract address type is 0x00 in the XDR
        if xdr.get(0).unwrap() == 0 && xdr.get(4).unwrap() == 0 {
            // Check if all 32 bytes are zero
            for i in 0..32 {
                if xdr.get(12 + (i as u32)).unwrap() != 0 {
                    return false;
                }
            }
            return true;
        }
        false
    }

    /// Sets a spending limit for a customer over a rolling time period.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `customer` - The customer to set the limit for.
    /// * `limit` - Maximum spending amount within the period.
    /// * `period_seconds` - Duration of the rolling period in seconds.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn set_customer_spend_limit(
        env: Env,
        admin: Address,
        customer: Address,
        limit: i128,
        period_seconds: u64,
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
        let spend_limit = CustomerSpendLimit {
            customer: customer.clone(),
            limit_amount: limit,
            period_seconds,
            used: 0,
            period_start: now,
        };
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::CustomerSpendLimit(customer)),
            &spend_limit,
        );
        Ok(())
    }

    /// Returns the current spend limit configuration for a customer.
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    ///
    /// # Returns
    /// `Some(CustomerSpendLimit)` if a limit is configured, `None` otherwise.
    pub fn get_spend_limit(env: Env, customer: Address) -> Option<CustomerSpendLimit> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::CustomerSpendLimit(customer)))
    }

    /// Removes the spending limit for a customer.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `customer` - The customer whose limit should be removed.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn remove_customer_spend_limit(
        env: Env,
        admin: Address,
        customer: Address,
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
        env.storage()
            .instance()
            .remove(&DataKey::Feature(FeatureKey::CustomerSpendLimit(customer)));
        Ok(())
    }

    /// Checks whether a customer can spend the given amount without exceeding their limit.
    ///
    /// Returns `true` if no limit is configured or if the amount fits within the
    /// remaining allowance for the current period.
    ///
    /// # Arguments
    /// * `customer` - The customer address.
    /// * `amount` - The amount to check.
    ///
    /// # Returns
    /// `true` if the spend is allowed, `false` if it would exceed the limit.
    pub fn check_spend_allowance(env: Env, customer: Address, amount: i128) -> bool {
        let limit: Option<CustomerSpendLimit> = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::CustomerSpendLimit(customer)));
        match limit {
            None => true,
            Some(l) => {
                let now = env.ledger().timestamp();
                let used = if now > l.period_start + l.period_seconds {
                    0
                } else {
                    l.used
                };
                used + amount <= l.limit_amount
            }
        }
    }

    pub(crate) fn check_and_update_spend_limit(
        env: &Env,
        customer: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        let limit: Option<CustomerSpendLimit> =
            env.storage()
                .instance()
                .get(&DataKey::Feature(FeatureKey::CustomerSpendLimit(
                    customer.clone(),
                )));
        let mut limit = match limit {
            None => return Ok(()),
            Some(l) => l,
        };
        let now = env.ledger().timestamp();
        if now > limit.period_start + limit.period_seconds {
            limit.used = 0;
            limit.period_start = now;
        }
        if limit.used + amount > limit.limit_amount {
            return Err(Error::Feature(FeatureError::SpendLimitExceeded));
        }
        limit.used += amount;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::CustomerSpendLimit(customer.clone())),
            &limit,
        );
        Ok(())
    }

    // ── SUBSCRIPTION GROUPS (#218) ────────────────────────────────────────────

    /// Configures the finality delay settings for pending settlements.
    ///
    /// # Arguments
    /// * `admin` - Admin address (must be a multi-sig admin).
    /// * `config` - The `FinalityConfig` to apply.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not an admin.
    pub fn configure_finality_delay(
        env: Env,
        admin: Address,
        config: FinalityConfig,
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
            .set(&DataKey::Config(ConfigKey::FinalityConfig), &config);
        Ok(())
    }

    /// Returns the current finality delay configuration.
    ///
    /// # Returns
    /// `Some(FinalityConfig)` if configured, `None` otherwise.
    pub fn get_finality_config(env: Env) -> Option<FinalityConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FinalityConfig))
    }

    /// Sets the archival retention and refund windows (#197). Admin only.
    pub fn configure_archival(
        env: Env,
        admin: Address,
        config: ArchivalConfig,
    ) -> Result<(), Error> {
        archival::configure(&env, &admin, &config)
    }

    /// Compacts aged terminal payments into `CompactArchivedPayment` records (#197).
    /// Returns the number compacted; ineligible ids are skipped. See `archival.rs`.
    pub fn compact_settled_payments(env: Env, payment_ids: Vec<u64>) -> Result<u32, Error> {
        archival::compact_settled_payments(&env, payment_ids)
    }

    /// Returns the compact archive record for a payment, if compacted.
    pub fn get_archived_payment(env: Env, payment_id: u64) -> Option<CompactArchivedPayment> {
        archival::get_archived(&env, payment_id)
    }

    /// Proves a full historical `Payment` against its on-chain `state_hash` (#197).
    pub fn verify_archived_payment_blob(env: Env, payment_id: u64, full_payment: Payment) -> bool {
        archival::verify_archived_payment_blob(&env, payment_id, full_payment)
    }

    /// Proves that `leaf_hash` (SHA-256 of an archived payment's XDR) is the
    /// `index`-th leaf of the archived-record Merkle accumulator (#243).
    /// Returns `false` for `index >= leaf_count` or a malformed proof.
    pub fn verify_archived_record_inclusion(
        env: Env,
        leaf_hash: BytesN<32>,
        index: u64,
        proof: Vec<BytesN<32>>,
    ) -> bool {
        storage::verify_archived_record_inclusion(&env, leaf_hash, index, proof)
    }

    /// Configures risk-tier finality scaling (#196). Admin only.
    pub fn configure_finality_risk(
        env: Env,
        admin: Address,
        config: FinalityRiskConfig,
    ) -> Result<(), Error> {
        finality::configure(&env, &admin, &config)
    }

    /// Returns the risk-tier finality configuration, if set.
    pub fn get_finality_risk_config(env: Env) -> Option<FinalityRiskConfig> {
        finality::get_risk_config(&env)
    }

    /// Returns the finality delay (seconds) that would apply to `payment_id`.
    pub fn get_required_finality_delay(env: Env, payment_id: u64) -> u64 {
        let payment = Self::get_payment(&env, payment_id);
        let legacy = Self::get_finality_config(env.clone())
            .map(|c| c.delay_seconds)
            .unwrap_or(0);
        finality::compute_required_finality_delay(&env, &payment, legacy)
    }

    /// Freezes a pending settlement during its finality window (#196). The
    /// payer, the configured risk oracle or the emergency pauser may call it.
    pub fn flag_payment_during_finality(
        env: Env,
        payment_id: u64,
        challenger: Address,
        reason: Symbol,
    ) -> Result<(), Error> {
        finality::flag(&env, payment_id, &challenger, reason)
    }

    /// Returns the finality flag recorded for a payment, if any.
    pub fn get_finality_flag(env: Env, payment_id: u64) -> Option<FinalityFlag> {
        finality::get_flag(&env, payment_id)
    }

    /// Admin resolution of a flagged settlement: `refund = true` returns the
    /// held funds to the payer and cancels the settlement; `false` clears the flag.
    pub fn resolve_finality_flag(
        env: Env,
        admin: Address,
        payment_id: u64,
        refund: bool,
    ) -> Result<(), Error> {
        finality::resolve(&env, &admin, payment_id, refund)
    }

    /// Finalizes a pending settlement by transferring funds to the merchant.
    ///
    /// The settlement's release time must have passed. After finalization,
    /// the settlement is marked as finalized and cannot be finalized again.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID of the pending settlement.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the settlement is already finalized, not found,
    /// or the release time has not yet passed.
    pub fn finalize_pending_settlement(env: Env, payment_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        if finality::is_flagged(&env, payment_id) {
            return Err(Error::Payment(PaymentError::PaymentFlagged));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::State(StateDataKey::SettlementFinalized(
                payment_id,
            )))
        {
            return Err(Error::Feature(FeatureError::SettlementAlreadyFinalized));
        }
        let settlement: PendingSettlement = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::PendingSettlement(payment_id)))
            .ok_or(Error::Payment(PaymentError::NotFound))?;
        let now = env.ledger().timestamp();
        if now < settlement.release_at {
            return Err(Error::Feature(FeatureError::SettlementNotReady));
        }
        let token_client = token::Client::new(&env, &settlement.token);
        token_client.transfer(
            &env.current_contract_address(),
            &settlement.merchant,
            &settlement.amount,
        );

        // Decrement total pending settlement amount for this token
        let total_pending: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Payment(PaymentKey::TotalPendingSettlement(
                settlement.token.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Payment(PaymentKey::TotalPendingSettlement(settlement.token.clone())),
            &(total_pending.saturating_sub(settlement.amount)),
        );

        env.storage().instance().set(
            &DataKey::State(StateDataKey::SettlementFinalized(payment_id)),
            &true,
        );
        Ok(())
    }

    /// Returns a paginated list of pending (non-finalized) settlements for a merchant.
    ///
    /// Records are stored individually under
    /// `Merchant(PendingSettlementIndex(merchant, index))` and read back in
    /// pages, so a merchant with a long settlement backlog can never blow the
    /// Soroban ledger entry limit of a single query result.
    ///
    /// # Arguments
    /// * `merchant` - The merchant address.
    /// * `limit` - Maximum number of settlements to return (capped at
    ///   `MAX_QUERY_PAGE_SIZE`).
    /// * `offset` - Number of index slots to skip for pagination.
    ///
    /// # Returns
    /// A vector of at most `limit` `PendingSettlement` records that have not
    /// been finalized yet. An empty vector is returned when `limit` is `0` or
    /// `offset` is beyond the end of the index.
    pub fn get_pending_settlements(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<PendingSettlement> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PendingSettlementCount(
                merchant.clone(),
            )))
            .unwrap_or(0);

        let mut result = Vec::new(&env);
        if limit == 0 || offset >= count {
            return result;
        }

        let end = core::cmp::min(count, offset.saturating_add(Self::clamp_page_size(limit)));
        let mut i = offset;
        while i < end {
            if let Some(payment_id) =
                env.storage()
                    .instance()
                    .get::<DataKey, u64>(&DataKey::Merchant(
                        MerchantDataKey::PendingSettlementIndex(merchant.clone(), i),
                    ))
            {
                if !env.storage().instance().has(&DataKey::State(
                    StateDataKey::SettlementFinalized(payment_id),
                )) {
                    if let Some(s) = env
                        .storage()
                        .instance()
                        .get(&DataKey::Payment(PaymentKey::PendingSettlement(payment_id)))
                    {
                        result.push_back(s);
                    }
                }
            }
            i += 1;
        }
        result
    }

    /// Returns the number of settlement index slots held by a merchant.
    ///
    /// Use this with [`Self::get_pending_settlements`] to page through the
    /// full list.
    pub fn get_pending_settlement_count(env: Env, merchant: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Merchant(MerchantDataKey::PendingSettlementCount(
                merchant,
            )))
            .unwrap_or(0)
    }

    /// Maximum number of records a single paginated query may return (Issue #87).
    ///
    /// Requesting more than this is silently clamped so a caller can never ask
    /// for a result set that would exceed Soroban's ledger entry size limit.
    pub(crate) const MAX_QUERY_PAGE_SIZE: u64 = 100;

    /// Clamps a caller supplied page size to `MAX_QUERY_PAGE_SIZE`.
    pub(crate) fn clamp_page_size(limit: u64) -> u64 {
        core::cmp::min(limit, Self::MAX_QUERY_PAGE_SIZE)
    }

    // ── Issue #127: Dunning automation aliases ────────────────────────────

    /// Returns up to 3 candidate routes sorted by effective_cost (ascending).
    /// Routes are derived from stored conversion rates for the given token pair.
    pub fn get_optimal_route(
        env: Env,
        input_token: Address,
        output_token: Address,
        amount: i128,
    ) -> Vec<RouteOption> {
        let mut routes: Vec<RouteOption> = Vec::new(&env);

        // Direct route: input → output at 1:1 with no fee
        let direct = RouteOption {
            input_token: input_token.clone(),
            output_token: output_token.clone(),
            input_amount: amount,
            output_amount: amount,
            fee_bps: 0,
            effective_cost: 0,
        };
        routes.push_back(direct);

        // Fee-bearing route using configured fee (if any)
        let fee_config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        if let Some(fc) = fee_config {
            if fc.active && fc.fee_bps > 0 {
                let fee = (amount * fc.fee_bps as i128) / 10000;
                let route_with_fee = RouteOption {
                    input_token: input_token.clone(),
                    output_token: output_token.clone(),
                    input_amount: amount,
                    output_amount: amount - fee,
                    fee_bps: fc.fee_bps,
                    effective_cost: fee,
                };
                routes.push_back(route_with_fee);
            }
        }

        // Sort by effective_cost ascending (bubble sort, max 3 elements)
        let len = routes.len();
        for i in 0..len {
            for j in 0..(len.saturating_sub(i + 1)) {
                let a = routes.get(j).unwrap();
                let b = routes.get(j + 1).unwrap();
                if a.effective_cost > b.effective_cost {
                    routes.set(j, b);
                    routes.set(j + 1, a);
                }
            }
        }

        // Cap at 3
        let mut result: Vec<RouteOption> = Vec::new(&env);
        let cap = core::cmp::min(routes.len(), 3u32);
        for i in 0..cap {
            result.push_back(routes.get(i).unwrap());
        }
        result
    }

    /// Executes a payment using the provided route.
    /// Validates the route is still valid (fee_bps matches current config) before executing.
    pub fn execute_routed_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        route: RouteOption,
        payment_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();

        // Validate route is still valid at execution time
        let fee_config: Option<FeeConfig> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::FeeConfig));
        let current_fee_bps = fee_config
            .filter(|fc| fc.active)
            .map(|fc| fc.fee_bps)
            .unwrap_or(0);

        if route.fee_bps != current_fee_bps {
            return Err(Error::Feature(FeatureError::InvalidFeeConfig));
        }

        // Verify payment exists and belongs to customer
        let payment = PaymentContract::get_payment(&env, payment_id);
        if payment.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if payment.status != PaymentStatus::Pending {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        if payment.amount != route.input_amount {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        // Execute the transfer
        let token_client = token::Client::new(&env, &route.input_token);
        let contract_address = env.current_contract_address();
        token_client.transfer_from(
            &contract_address,
            &customer,
            &merchant,
            &route.output_amount,
        );

        Ok(())
    }

    /// Tags a payment with up to 10 arbitrary tag hashes.
    ///
    /// Tags can be used for categorization, filtering, or accounting.
    /// Once set, tags cannot be overwritten; use `remove_payment_tag` first.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment (must authorize).
    /// * `payment_id` - The payment to tag.
    /// * `tags` - A vector of `BytesN<32>` tag hashes (max 10).
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not the merchant, too many tags,
    /// or tags have already been set on this payment.
    pub fn tag_payment(
        env: Env,
        merchant: Address,
        payment_id: u64,
        tags: Vec<BytesN<32>>,
    ) -> Result<(), Error> {
        merchant.require_auth();

        // Check if payment exists and merchant is authorized
        let payment = Self::get_payment(&env, payment_id);
        if payment.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Validate tag count (max 10)
        if tags.len() > 10 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        if storage::has_persistent(&env, &DataKey::Payment(PaymentKey::Tag(payment_id))) {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        storage::set_persistent(&env, &DataKey::Payment(PaymentKey::Tag(payment_id)), &tags);

        Ok(())
    }

    /// Returns all tags associated with a payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID.
    ///
    /// # Returns
    /// A vector of `BytesN<32>` tag hashes. Returns an empty vector if no tags exist.
    pub fn get_payment_tags(env: Env, payment_id: u64) -> Vec<BytesN<32>> {
        match storage::get_persistent::<_, Vec<BytesN<32>>>(
            &env,
            &DataKey::Payment(PaymentKey::Tag(payment_id)),
        ) {
            Some(tags) => tags,
            None => Vec::new(&env),
        }
    }

    /// Removes a specific tag from a payment.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment (must authorize).
    /// * `payment_id` - The payment ID.
    /// * `tag` - The tag hash to remove.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not the merchant, no tags exist,
    /// or the specified tag is not found.
    pub fn remove_payment_tag(
        env: Env,
        merchant: Address,
        payment_id: u64,
        tag: BytesN<32>,
    ) -> Result<(), Error> {
        merchant.require_auth();

        // Check if payment exists and merchant is authorized
        let payment = Self::get_payment(&env, payment_id);
        if payment.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut tags: Vec<BytesN<32>> =
            storage::get_persistent(&env, &DataKey::Payment(PaymentKey::Tag(payment_id)))
                .ok_or(Error::Payment(PaymentError::NotFound))?;

        // Find and remove the tag
        let mut found = false;
        let mut new_tags = Vec::new(&env);
        for existing_tag in tags.iter() {
            if existing_tag != tag {
                new_tags.push_back(existing_tag);
            } else {
                found = true;
            }
        }

        if !found {
            return Err(Error::Payment(PaymentError::NotFound));
        }

        storage::set_persistent(
            &env,
            &DataKey::Payment(PaymentKey::Tag(payment_id)),
            &new_tags,
        );

        Ok(())
    }

    /// Attaches an invoice with line items to a payment.
    ///
    /// Validates that the sum of line item amounts plus tax equals the payment amount.
    /// Each payment can only have one invoice attached.
    ///
    /// # Arguments
    /// * `merchant` - The merchant who owns the payment (must authorize).
    /// * `payment_id` - The payment to attach the invoice to.
    /// * `items` - Vector of `LineItem` with description, quantity, unit_price, and amount.
    /// * `tax` - Total tax amount.
    ///
    /// # Returns
    /// The invoice ID on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not the merchant, an invoice already exists,
    /// line items are invalid, or the total does not match the payment amount.
    pub fn attach_invoice(
        env: Env,
        merchant: Address,
        payment_id: u64,
        items: Vec<LineItem>,
        tax: i128,
    ) -> Result<u64, Error> {
        merchant.require_auth();

        // Check if payment exists and merchant is authorized
        let payment = Self::get_payment(&env, payment_id);
        if payment.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check if invoice already attached
        if storage::has_persistent(&env, &DataKey::Payment(PaymentKey::Invoice(payment_id))) {
            return Err(Error::Payment(PaymentError::AlreadyProcessed));
        }

        // Validate line items and calculate subtotal
        let mut subtotal: i128 = 0;
        for item in items.iter() {
            if item.quantity == 0 || item.unit_price <= 0 || item.amount <= 0 {
                return Err(Error::Payment(PaymentError::InvalidLineItem));
            }
            subtotal = subtotal
                .checked_add(item.amount)
                .ok_or(Error::Basic(BasicError::InvalidAmount))?;
        }

        // Verify total
        let total = subtotal
            .checked_add(tax)
            .ok_or(Error::Basic(BasicError::InvalidAmount))?;
        if total != payment.amount {
            return Err(Error::Payment(PaymentError::RefundExceedsPayment));
        }

        // Get next invoice ID
        let invoice_id: u64 =
            storage::get_persistent::<_, u64>(&env, &DataKey::Payment(PaymentKey::InvoiceCounter))
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(Error::Basic(BasicError::InvalidAmount))?;

        // Create and store invoice
        let invoice = PaymentInvoice {
            invoice_id,
            payment_id,
            items,
            subtotal,
            tax,
            total,
            issued_at: env.ledger().timestamp(),
        };

        storage::set_persistent(
            &env,
            &DataKey::Payment(PaymentKey::Invoice(payment_id)),
            &invoice,
        );
        storage::set_persistent(
            &env,
            &DataKey::Payment(PaymentKey::InvoiceCounter),
            &invoice_id,
        );
        storage::set_persistent(
            &env,
            &DataKey::Payment(PaymentKey::InvoicePaymentId(invoice_id)),
            &payment_id,
        );

        Ok(invoice_id)
    }

    /// Returns an invoice by its invoice ID.
    ///
    /// # Arguments
    /// * `invoice_id` - The invoice ID.
    ///
    /// # Returns
    /// `Some(PaymentInvoice)` if the invoice exists, `None` otherwise.
    pub fn get_invoice(env: Env, invoice_id: u64) -> Option<PaymentInvoice> {
        let payment_id: u64 = storage::get_persistent(
            &env,
            &DataKey::Payment(PaymentKey::InvoicePaymentId(invoice_id)),
        )?;
        storage::get_persistent(&env, &DataKey::Payment(PaymentKey::Invoice(payment_id)))
    }

    /// Returns the invoice attached to a specific payment.
    ///
    /// # Arguments
    /// * `payment_id` - The payment ID.
    ///
    /// # Returns
    /// `Some(PaymentInvoice)` if an invoice is attached, `None` otherwise.
    pub fn get_payment_invoice(env: Env, payment_id: u64) -> Option<PaymentInvoice> {
        storage::get_persistent(&env, &DataKey::Payment(PaymentKey::Invoice(payment_id)))
    }

    /// Verifies that an invoice's stored total matches a recalculation of its line items.
    ///
    /// Useful for detecting tampering or data corruption.
    ///
    /// # Arguments
    /// * `invoice_id` - The invoice ID.
    ///
    /// # Returns
    /// `true` if the recalculation matches the stored total, `false` if
    /// the invoice is not found or the totals do not match.
    pub fn verify_invoice_total(env: Env, invoice_id: u64) -> bool {
        if let Some(invoice) = Self::get_invoice(env, invoice_id) {
            let mut calculated_subtotal: i128 = 0;
            for item in invoice.items.iter() {
                calculated_subtotal = calculated_subtotal.saturating_add(item.amount);
            }
            let calculated_total = calculated_subtotal.saturating_add(invoice.tax);
            calculated_total == invoice.total
        } else {
            false
        }
    }

    /// Scan a string field for patterns that look like PII (emails, phone numbers,
    /// tax IDs / SSNs) and reject them to enforce GDPR/CCPA data-minimization on
    /// the immutable public ledger.
    ///
    /// Detection rules (byte-level, no regex engine available in no_std Soroban):
    /// - Email: contains '@' preceded and followed by at least one non-'@' byte.
    /// - Phone: 10+ consecutive digit bytes (possibly separated by spaces, dashes,
    ///   or dots), e.g. `+14155552671` or `415-555-2671`.
    /// - SSN/Tax ID: pattern `DDD-DD-DDDD` or `DD.DDD.DDD-DD` (9+ digit cluster).
    pub(crate) fn check_pii_free(env: &Env, text: &String) -> Result<(), Error> {
        // Convert to raw bytes for scanning.
        let bytes = text.to_xdr(env);
        let len = bytes.len();
        if len == 0 {
            return Ok(());
        }

        // --- Email detection: look for '@' with at least one char before and after ---
        let mut at_pos: Option<u32> = None;
        let mut i: u32 = 0;
        while i < len {
            if bytes.get(i).unwrap_or(0) == 64u8 {
                // '@'
                at_pos = Some(i);
                break;
            }
            i += 1;
        }
        if let Some(pos) = at_pos {
            if pos > 0 && pos + 1 < len {
                return Err(Error::Basic(BasicError::PiiDetected));
            }
        }

        // --- Phone / Tax-ID detection: count consecutive digit-or-separator runs ---
        // A run of >=9 digits (with optional spaces, dashes, dots, parens, '+') is flagged.
        let mut digit_run: u32 = 0;
        let mut k: u32 = 0;
        while k < len {
            let b = bytes.get(k).unwrap_or(0);
            if b >= 48u8 && b <= 57u8 {
                // '0'..'9'
                digit_run += 1;
                if digit_run >= 9 {
                    return Err(Error::Basic(BasicError::PiiDetected));
                }
            } else if b == 32u8  // space
                || b == 45u8     // '-'
                || b == 46u8     // '.'
                || b == 40u8     // '('
                || b == 41u8     // ')'
                || b == 43u8
            // '+'
            {
                // Separator — keep the digit run going if we already have digits.
                // (Allows separators within phone numbers)
            } else {
                digit_run = 0;
            }
            k += 1;
        }

        Ok(())
    }

    // ── Pre-Authorization Hold & Partial Capture (#426) ─────────────────────────

    /// Creates a pre-authorization hold that locks `max_amount` of the
    /// customer's tokens inside the contract until the merchant captures part
    /// or all of it, the hold is voided, or it expires (#426).
    ///
    /// The customer must authorize. The token must be whitelisted and the
    /// merchant must not be paused. The full `max_amount` is pulled from the
    /// customer into the contract via `transfer_from`.
    ///
    /// # Arguments
    /// * `customer` - The customer whose tokens are locked (must authorize).
    /// * `merchant` - The merchant who may later capture from the hold.
    /// * `token` - The token address to lock.
    /// * `max_amount` - The maximum amount to reserve (must be > 0).
    /// * `expires_at` - Ledger timestamp after which anyone may reclaim the hold.
    /// * `metadata` - Arbitrary reference string (max 512 bytes).
    ///
    /// # Returns
    /// `Ok(auth_id)` on success, or an error if the token is not allowed, the
    /// amount is invalid, the metadata is too large, the customer is flagged,
    /// spend or tier limits are exceeded, or the contract is paused.
    pub fn authorize_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        max_amount: i128,
        expires_at: u64,
        metadata: String,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "authorize_payment")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        customer.require_auth();

        if max_amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        if !PaymentContract::is_token_allowed(&env, &token) {
            return Err(Error::Payment(PaymentError::TokenNotAllowed));
        }
        if metadata.len() > MAX_METADATA_SIZE {
            return Err(Error::Basic(BasicError::MetadataTooLarge));
        }
        let now = env.ledger().timestamp();
        if expires_at <= now {
            return Err(Error::Payment(PaymentError::InvalidScheduleTime));
        }

        // Enforce sanctions/flag checks.
        if PaymentContract::is_address_flagged(env.clone(), customer.clone())
            && !PaymentContract::is_allowlisted(&env, &customer)
        {
            return Err(Error::Basic(BasicError::AddressFlagged));
        }

        // Check customer spend limit and merchant tier volume.
        PaymentContract::check_and_update_spend_limit(&env, &customer, max_amount)?;
        PaymentContract::check_and_update_daily_tier_volume(&env, &merchant, max_amount)?;

        // ── Effects: create the hold record before the external transfer ──
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PreAuthCounter))
            .unwrap_or(0);
        let auth_id = counter + 1;

        let preauth = PreAuthPayment {
            auth_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            token: token.clone(),
            max_amount,
            captured_amount: 0,
            fee_amount: 0,
            expires_at,
            created_at: now,
            status: PreAuthStatus::Authorized,
            metadata: metadata.clone(),
        };
        env.storage()
            .instance()
            .set(&DataKey::State(StateDataKey::PreAuth(auth_id)), &preauth);
        env.storage()
            .instance()
            .set(&DataKey::State(StateDataKey::PreAuthCounter), &auth_id);

        // ── Interaction: lock max_amount from customer into the contract ──
        let token_client = token::Client::new(&env, &token);
        let contract_address = env.current_contract_address();
        token_client.transfer_from(&contract_address, &customer, &contract_address, &max_amount);

        (PreAuthCreated {
            auth_id,
            customer,
            merchant,
            token,
            max_amount,
            expires_at,
        })
        .publish(&env);

        Ok(auth_id)
    }

    /// Captures `capture_amount` from a pre-authorization hold, crediting the
    /// merchant net of the protocol fee and atomically refunding the unused
    /// remainder (`max_amount - capture_amount`) to the customer (#426).
    ///
    /// The fee is calculated on `capture_amount` only, never `max_amount`.
    /// The hold must be in `Authorized` status and the current time must not
    /// exceed `expires_at`.
    ///
    /// # Arguments
    /// * `merchant` - The merchant authorised on the hold (must authorize).
    /// * `auth_id` - The pre-authorization ID returned by `authorize_payment`.
    /// * `capture_amount` - The amount to capture (`0 < capture_amount <= max_amount`).
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the hold is not found, already
    /// captured/voided, expired, the capture amount is invalid, or the caller
    /// is not the authorised merchant.
    pub fn capture_payment(
        env: Env,
        merchant: Address,
        auth_id: u64,
        capture_amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "capture_payment")?;
        merchant.require_auth();

        if capture_amount <= 0 {
            return Err(Error::Payment(PaymentError::InvalidCaptureAmount));
        }

        // ── Checks ──
        let mut preauth: PreAuthPayment = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PreAuth(auth_id)))
            .ok_or(Error::Payment(PaymentError::PreAuthNotFound))?;

        if preauth.merchant != merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if preauth.status != PreAuthStatus::Authorized {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }
        if capture_amount > preauth.max_amount {
            return Err(Error::Payment(PaymentError::CaptureExceedsMax));
        }
        let now = env.ledger().timestamp();
        if now > preauth.expires_at {
            return Err(Error::Payment(PaymentError::PreAuthExpired));
        }

        // Fee is computed on capture_amount only, never max_amount.
        let fee = PaymentContract::calculate_fee(
            env.clone(),
            capture_amount,
            preauth.merchant.clone(),
            preauth.customer.clone(),
            Currency::USDC,
        );
        let merchant_net = capture_amount.saturating_sub(fee);
        let refund = preauth.max_amount.saturating_sub(capture_amount);

        // ── Effects: update hold state and accumulated fees before transfers ──
        preauth.captured_amount = capture_amount;
        preauth.fee_amount = fee;
        preauth.status = PreAuthStatus::Captured;
        env.storage()
            .instance()
            .set(&DataKey::State(StateDataKey::PreAuth(auth_id)), &preauth);

        if fee > 0 {
            let accumulated: i128 = env
                .storage()
                .instance()
                .get(&DataKey::Payment(PaymentKey::AccumulatedFees))
                .unwrap_or(0);
            env.storage().instance().set(
                &DataKey::Payment(PaymentKey::AccumulatedFees),
                &(accumulated + fee),
            );
            PaymentContract::update_merchant_fee_record_post_completion(
                &env,
                preauth.merchant.clone(),
                capture_amount,
                fee,
            );
            (FeeCollected {
                payment_id: auth_id,
                fee_amount: fee,
                merchant: preauth.merchant.clone(),
            })
            .publish(&env);
        }

        // ── Interactions: pay merchant and refund customer ──
        let token_client = token::Client::new(&env, &preauth.token);
        let contract_address = env.current_contract_address();
        if merchant_net > 0 {
            token_client.transfer(&contract_address, &preauth.merchant, &merchant_net);
        }
        if refund > 0 {
            token_client.transfer(&contract_address, &preauth.customer, &refund);
        }

        (PreAuthCaptured {
            auth_id,
            merchant: preauth.merchant.clone(),
            capture_amount,
            fee_amount: fee,
            refund_amount: refund,
        })
        .publish(&env);

        Ok(())
    }

    /// Voids a pre-authorization hold, returning the full locked `max_amount`
    /// to the customer (#426).
    ///
    /// The merchant may void at any time while the hold is `Authorized`.
    /// After `expires_at`, anyone (including the customer) may release the
    /// expired hold.
    ///
    /// # Arguments
    /// * `caller` - The caller voiding the hold (must authorize).
    /// * `auth_id` - The pre-authorization ID to void.
    ///
    /// # Returns
    /// `Ok(())` on success, or an error if the hold is not found, already
    /// captured/voided, or the caller is not authorized.
    pub fn void_authorization(env: Env, caller: Address, auth_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "void_authorization")?;
        caller.require_auth();

        // ── Checks ──
        let mut preauth: PreAuthPayment = env
            .storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PreAuth(auth_id)))
            .ok_or(Error::Payment(PaymentError::PreAuthNotFound))?;

        if preauth.status != PreAuthStatus::Authorized {
            return Err(Error::Payment(PaymentError::InvalidStatus));
        }

        let now = env.ledger().timestamp();
        let is_expired = now > preauth.expires_at;

        // Authorization rules (#426):
        //  - Merchant may void immediately (before expiry).
        //  - Anyone may release the hold once it has expired.
        if !is_expired {
            if caller != preauth.merchant {
                return Err(Error::Basic(BasicError::Unauthorized));
            }
        }

        // ── Effects: mark as voided/expired before the transfer ──
        preauth.status = if is_expired {
            PreAuthStatus::Expired
        } else {
            PreAuthStatus::Voided
        };
        env.storage()
            .instance()
            .set(&DataKey::State(StateDataKey::PreAuth(auth_id)), &preauth);

        // ── Interaction: refund the full max_amount to the customer ──
        let token_client = token::Client::new(&env, &preauth.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&contract_address, &preauth.customer, &preauth.max_amount);

        (PreAuthVoided {
            auth_id,
            voided_by: caller,
            refund_amount: preauth.max_amount,
        })
        .publish(&env);

        Ok(())
    }

    /// Retrieves the details of a pre-authorization hold (#426).
    ///
    /// # Arguments
    /// * `auth_id` - The pre-authorization ID to look up.
    ///
    /// # Returns
    /// `Some(PreAuthPayment)` if the hold exists, or `None` otherwise.
    pub fn get_preauth(env: Env, auth_id: u64) -> Option<PreAuthPayment> {
        env.storage()
            .instance()
            .get(&DataKey::State(StateDataKey::PreAuth(auth_id)))
    // ------------------------------------------------------------------------
    // Issue #428 — storefront virtual sub-ledgers
    // ------------------------------------------------------------------------

    pub(crate) fn storefront_config_key(merchant: &Address, storefront_id: &Symbol) -> DataKey {
        DataKey::StorefrontConfig(merchant.clone(), storefront_id.clone())
    }

    pub(crate) fn storefront_balance_key(
        merchant: &Address,
        storefront_id: &Symbol,
        token: &Address,
    ) -> DataKey {
        DataKey::StorefrontBalance(merchant.clone(), storefront_id.clone(), token.clone())
    }

    pub(crate) fn load_storefront_config(
        env: &Env,
        merchant: &Address,
        storefront_id: &Symbol,
    ) -> Result<StorefrontConfig, Error> {
        let config = storage::get_storefront_config(
            env,
            &Self::storefront_config_key(merchant, storefront_id),
        )
        .ok_or(Error::Storefront(StorefrontError::NotFound))?;
        if config.parent_merchant != *merchant {
            return Err(Error::Storefront(StorefrontError::NotFound));
        }
        Ok(config)
    }

    /// Registers a virtual storefront under an already verified parent merchant.
    /// Each storefront is a dedicated persistent entry; the per-merchant cap is
    /// bounded by `MAX_STOREFRONTS_PER_MERCHANT` to protect instance storage.
    pub fn register_storefront(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
        payout_destination: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "register_storefront")?;
        merchant.require_auth();

        let count_key = DataKey::Merchant(MerchantDataKey::StorefrontCount(merchant.clone()));
        let count: u32 = env.storage().instance().get(&count_key).unwrap_or(0);
        if count >= MAX_STOREFRONTS_PER_MERCHANT {
            return Err(Error::Storefront(StorefrontError::LimitExceeded));
        }

        let config_key = Self::storefront_config_key(&merchant, &storefront_id);
        if storage::get_storefront_config(&env, &config_key).is_some() {
            return Err(Error::Storefront(StorefrontError::AlreadyExists));
        }

        storage::set_storefront_config(
            &env,
            &config_key,
            &StorefrontConfig {
                storefront_id: storefront_id.clone(),
                parent_merchant: merchant.clone(),
                payout_destination,
                active: true,
            },
        );
        env.storage().instance().set(&count_key, &(count + 1));
        Ok(())
    }

    /// Blocks new incoming storefront payments while leaving the balance
    /// sweepable by the parent merchant.
    pub fn deactivate_storefront(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
    ) -> Result<(), Error> {
        merchant.require_auth();
        let config_key = Self::storefront_config_key(&merchant, &storefront_id);
        let mut config = Self::load_storefront_config(&env, &merchant, &storefront_id)?;
        config.active = false;
        storage::set_storefront_config(&env, &config_key, &config);
        Ok(())
    }

    /// Updates the address that receives swept storefront funds.
    pub fn set_storefront_destination(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
        payout_destination: Address,
    ) -> Result<(), Error> {
        merchant.require_auth();
        let config_key = Self::storefront_config_key(&merchant, &storefront_id);
        let mut config = Self::load_storefront_config(&env, &merchant, &storefront_id)?;
        config.payout_destination = payout_destination;
        storage::set_storefront_config(&env, &config_key, &config);
        Ok(())
    }

    pub fn get_storefront_config(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
    ) -> Option<StorefrontConfig> {
        storage::get_storefront_config(&env, &Self::storefront_config_key(&merchant, &storefront_id))
    }

    /// Returns the isolated balance for (merchant, storefront_id, token).
    pub fn get_storefront_balance(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
        token: Address,
    ) -> i128 {
        storage::get_storefront_balance(
            &env,
            &Self::storefront_balance_key(&merchant, &storefront_id, &token),
        )
    }

    /// Creates a payment whose settlement is credited to a storefront sub-ledger.
    /// Compliance checks still run against the parent merchant, so multiple
    /// storefronts cannot bypass the shared verification-tier daily volume cap.
    pub fn create_storefront_payment(
        env: Env,
        customer: Address,
        merchant: Address,
        storefront_id: Symbol,
        amount: i128,
        token: Address,
        currency: Currency,
        expiration_duration: u64,
        metadata: String,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "create_storefront_payment")?;
        customer.require_auth();

        let config = Self::load_storefront_config(&env, &merchant, &storefront_id)?;
        if !config.active {
            return Err(Error::Storefront(StorefrontError::Inactive));
        }
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let payment_id = Self::do_create_payment(
            &env,
            customer,
            merchant.clone(),
            amount,
            token,
            currency,
            expiration_duration,
            metadata,
        )?;

        env.storage().instance().set(
            &DataKey::Merchant(MerchantDataKey::StorefrontPayment(payment_id)),
            &StorefrontPaymentRoute {
                parent_merchant: merchant.clone(),
                storefront_id: storefront_id.clone(),
            },
        );
        (StorefrontPaymentCreated {
            payment_id,
            merchant,
            storefront_id,
            amount,
        })
        .publish(&env);
        Ok(payment_id)
    }

    /// Sweeps part or all of a storefront balance to its configured payout
    /// destination. Works for deactivated storefronts and requires parent auth.
    pub fn sweep_storefront_balance(
        env: Env,
        merchant: Address,
        storefront_id: Symbol,
        token: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "sweep_storefront_balance")?;
        merchant.require_auth();

        let config = Self::load_storefront_config(&env, &merchant, &storefront_id)?;
        if amount <= 0 {
            return Err(Error::Storefront(StorefrontError::InvalidAmount));
        }
        let balance_key = Self::storefront_balance_key(&merchant, &storefront_id, &token);
        let balance = storage::get_storefront_balance(&env, &balance_key);
        if balance < amount {
            return Err(Error::Storefront(
                StorefrontError::InsufficientBalance,
            ));
        }

        // Effect before interaction: zero/debit the ledger entry first.
        let remaining = balance - amount;
        storage::set_storefront_balance(&env, &balance_key, remaining);
        Self::decrease_token_liability(&env, &token, amount);
        token::Client::new(&env, &token).transfer(
            &env.current_contract_address(),
            &config.payout_destination,
            &amount,
        );
        (StorefrontBalanceSwept {
            merchant,
            storefront_id,
            token,
            amount,
        })
        .publish(&env);
        Ok(remaining)
    }

    // ------------------------------------------------------------------------
    // Issue #427 — time-of-use tariff schedules
    // ------------------------------------------------------------------------

    pub(crate) fn validate_bps(bps: u32) -> Result<(), Error> {
        if bps < 1 || bps > 10000 {
            return Err(Error::Basic(BasicError::InvalidBps));
        };

        Ok(())
    }
}
