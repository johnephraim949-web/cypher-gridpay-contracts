//! Refund vouchers (issue #569): voucher issuance, redemption (including
//! partial split-redemption), dormant expiry sweep, and customer voucher
//! queries. Extracted verbatim from `lib.rs`; entrypoints, authorization
//! checks, error discriminants and storage keys are unchanged.
use super::*;

#[contractimpl]
impl RefundContract {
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
}
