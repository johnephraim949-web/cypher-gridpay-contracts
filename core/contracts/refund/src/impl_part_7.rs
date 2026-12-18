//! RefundContract entry points and helpers, part 7 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    /// Set the refund cap policy for a specific customer tier under a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant setting the policy (must authenticate).
    /// * `tier_id` - The tier level to configure.
    /// * `max_refund_bps` - The maximum refund percentage in basis points (0-10000).
    ///
    /// # Errors
    /// Returns `InvalidAmount` if `max_refund_bps` exceeds 10000.
    pub fn set_customer_tier_policy(
        env: Env,
        merchant: Address,
        tier_id: u32,
        max_refund_bps: u32,
    ) -> Result<(), Error> {
        merchant.require_auth();
        if max_refund_bps > 10000 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }
        let cap = RefundCap { max_refund_bps };
        env.storage()
            .instance()
            .set(&DataKey::CustomerTierPolicy(merchant, tier_id), &cap);
        Ok(())
    }

    /// Get the refund cap policy for a specific customer tier under a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    /// * `tier_id` - The tier level to look up.
    ///
    /// # Returns
    /// The `RefundCap` for the tier if configured, `None` otherwise.
    pub fn get_customer_tier_policy(
        env: Env,
        merchant: Address,
        tier_id: u32,
    ) -> Option<RefundCap> {
        env.storage()
            .instance()
            .get(&DataKey::CustomerTierPolicy(merchant, tier_id))
    }

    /// Enable or disable strict tier policy enforcement for a merchant.
    ///
    /// When strict mode is enabled, customers without an assigned tier are
    /// denied refunds instead of falling back to default behavior.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to configure (must authenticate).
    /// * `strict` - `true` to enable strict mode, `false` to disable it.
    pub fn set_strict_tier_policy(env: Env, merchant: Address, strict: bool) -> Result<(), Error> {
        merchant.require_auth();
        env.storage()
            .instance()
            .set(&DataKey::StrictTierPolicy(merchant), &strict);
        Ok(())
    }

    /// Check whether strict tier policy enforcement is enabled for a merchant.
    ///
    /// # Arguments
    /// * `merchant` - The merchant to query.
    ///
    /// # Returns
    /// `true` if strict mode is enabled, `false` otherwise (the default).
    pub fn get_strict_tier_policy(env: Env, merchant: Address) -> bool {
        env.storage()
            .instance()
            .get(&DataKey::StrictTierPolicy(merchant))
            .unwrap_or(false)
    }
}
