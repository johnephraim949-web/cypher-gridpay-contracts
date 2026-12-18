//! Arbitrator repeat-pair cooldown registry and statutory jurisdiction
//! refund floors (issue #552).
//!
//! Two independent protections live here:
//!
//! * **Arbitrator cooldowns.** When an arbitration case is decided, every
//!   panel arbitrator is recorded against both parties —
//!   `(arbitrator, merchant)` and `(arbitrator, customer)` — with a
//!   `cooldown_until` timestamp. Panel selection (`select_arbitration_panel`,
//!   `auto_assign_arbitrators`, `assign_arbitrator`) excludes arbitrators
//!   still cooling down against either party, so the same arbitrator cannot
//!   repeatedly sit on cases for the same merchant or customer and collude
//!   across them. If exclusion leaves too few eligible arbitrators, panel
//!   selection fails gracefully with `QuorumNotReached` (never a panic); the
//!   admin can wait out the cooldown or explicitly override a pair with
//!   `admin_override_arbitrator_cooldown`.
//! * **Jurisdiction floors.** The admin registers a statutory minimum refund
//!   window / percentage per ISO-3166-1 alpha-2 country and assigns each
//!   merchant a jurisdiction. Merchant policies that undercut the floor are
//!   rejected in `set_refund_policy`, and `request_refund` validation
//!   enforces `max(merchant_policy, jurisdiction_floor)` for both the window
//!   and the refund percentage, so a pre-existing or inherited policy can
//!   never shrink a customer's statutory rights.

use super::*;

/// Default repeat-pair cooldown: 14 days from the decided case.
pub const DEFAULT_ARBITRATOR_COOLDOWN_SECS: u64 = 14 * 24 * 60 * 60;

const SECS_PER_DAY: u64 = 24 * 60 * 60;

#[contracttype]
#[derive(Clone, Debug)]
pub struct ArbitratorCooldown {
    pub arbitrator: Address,
    /// The counterparty of the pair: a merchant or a customer address.
    pub merchant: Address,
    pub last_dispute_id: u64,
    pub cooldown_until_ledger: u64,
    pub total_disputes_handled: u32,
    /// Ledger timestamp of the most recent decided case for this pair.
    pub last_case_at: u64,
    /// Ledger timestamp until which the arbitrator is ineligible for cases
    /// involving this counterparty.
    pub cooldown_until: u64,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct JurisdictionRefundFloor {
    /// ISO-3166-1 alpha-2 code packed as `(first << 8) | second`.
    pub jurisdiction_code: u32,
    pub min_refund_window_seconds: u64,
    pub min_refund_percentage_bps: u32,
    pub active: bool,
    /// Whether the jurisdiction grants a no-reason return right.
    pub allow_no_reason_return: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JurisdictionFloorSet {
    pub jurisdiction_code: u32,
    pub min_window_secs: u64,
    pub min_refund_bps: u32,
    pub allow_no_reason_return: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantJurisdictionSet {
    pub merchant: Address,
    pub jurisdiction_code: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorCooldownRecorded {
    #[topic]
    pub case_id: u64,
    pub arbitrator: Address,
    pub counterparty: Address,
    pub cooldown_until: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorCooldownOverridden {
    pub arbitrator: Address,
    pub counterparty: Address,
}

/// Validates an ISO-3166-1 alpha-2 code (`"DE"`, `"NG"`, ...) and packs it
/// into the `u32` stored in [`JurisdictionRefundFloor::jurisdiction_code`].
pub fn encode_country_code(country_code: &String) -> Result<u32, Error> {
    let bytes = country_code.to_bytes();
    if bytes.len() != 2 {
        return Err(Error::Feature(FeatureError::InvalidCountryCode));
    }
    let first = bytes.get_unchecked(0);
    let second = bytes.get_unchecked(1);
    if !first.is_ascii_uppercase() || !second.is_ascii_uppercase() {
        return Err(Error::Feature(FeatureError::InvalidCountryCode));
    }
    Ok(((first as u32) << 8) | second as u32)
}

/// Inverse of [`encode_country_code`].
pub fn decode_country_code(env: &Env, jurisdiction_code: u32) -> String {
    let buf = [
        (jurisdiction_code >> 8) as u8,
        (jurisdiction_code & 0xff) as u8,
    ];
    String::from_bytes(env, &buf)
}

/// The configured repeat-pair cooldown in seconds (admin-set, or the
/// 14-day default).
pub fn cooldown_secs(env: &Env) -> u64 {
    storage::get_cooldown_config(env).unwrap_or(DEFAULT_ARBITRATOR_COOLDOWN_SECS)
}

/// Records a decided case against every panel arbitrator for both parties.
/// Called from the `ArbitrationCaseDecided` paths
/// (`close_arbitration_case` and `trigger_arbitration_timeout`).
pub fn record_case_decided(
    env: &Env,
    case_id: u64,
    arbitrators: &Vec<Address>,
    merchant: &Address,
    customer: &Address,
) {
    let now = env.ledger().timestamp();
    let until = now.saturating_add(cooldown_secs(env));
    let until_ledger = (env.ledger().sequence() as u64)
        .saturating_add(cooldown_secs(env).div_ceil(5));
    for arbitrator in arbitrators.iter() {
        for counterparty in [merchant, customer] {
            let mut record = storage::get_arbitrator_cooldown(env, &arbitrator, counterparty)
                .unwrap_or(ArbitratorCooldown {
                    arbitrator: arbitrator.clone(),
                    merchant: counterparty.clone(),
                    last_dispute_id: 0,
                    cooldown_until_ledger: 0,
                    total_disputes_handled: 0,
                    last_case_at: 0,
                    cooldown_until: 0,
                });
            record.last_dispute_id = case_id;
            record.cooldown_until_ledger = until_ledger;
            record.total_disputes_handled = record.total_disputes_handled.saturating_add(1);
            record.last_case_at = now;
            record.cooldown_until = until;
            storage::set_arbitrator_cooldown(env, &record);
            ArbitratorCooldownRecorded {
                case_id,
                arbitrator: arbitrator.clone(),
                counterparty: counterparty.clone(),
                cooldown_until: until,
            }
            .publish(env);
        }
    }
}

/// Whether `arbitrator` may sit on a case between `merchant` and
/// `customer` right now (neither pair is inside its cooldown window).
pub fn is_eligible(env: &Env, arbitrator: &Address, merchant: &Address, customer: &Address) -> bool {
    let now = env.ledger().timestamp();
    for counterparty in [merchant, customer] {
        if let Some(record) = storage::get_arbitrator_cooldown(env, arbitrator, counterparty) {
            if now < record.cooldown_until {
                return false;
            }
        }
    }
    true
}

/// The active statutory floor for a merchant's assigned jurisdiction, if any.
pub fn floor_for_merchant(env: &Env, merchant: &Address) -> Option<JurisdictionRefundFloor> {
    let code = storage::get_merchant_jurisdiction(env, merchant)?;
    storage::get_jurisdiction_floor(env, code).filter(|floor| floor.active)
}

/// Rejects a merchant policy whose tiers undercut the merchant's
/// jurisdiction floor: some tier must cover the whole statutory window at
/// at least the statutory percentage.
pub fn validate_policy_against_floor(
    env: &Env,
    merchant: &Address,
    tiers: &Vec<RefundTier>,
) -> Result<(), Error> {
    if let Some(floor) = floor_for_merchant(env, merchant) {
        let covers = tiers.iter().any(|tier| {
            tier.days_from_purchase.saturating_mul(SECS_PER_DAY)
                >= floor.min_refund_window_seconds
                && tier.max_refund_bps >= floor.min_refund_percentage_bps
        });
        if !covers {
            return Err(Error::Feature(FeatureError::JurisdictionFloorViolation));
        }
    }
    Ok(())
}

fn require_admin(env: &Env, admin: &Address) -> Result<(), Error> {
    admin.require_auth();
    let stored_admin: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(Error::Core(CoreError::Unauthorized))?;
    if *admin != stored_admin {
        return Err(Error::Core(CoreError::Unauthorized));
    }
    Ok(())
}

#[contractimpl]
impl RefundContract {
    /// Registers (or replaces) the statutory refund floor for a country.
    /// Admin-only. `country_code` must be ISO-3166-1 alpha-2 uppercase and
    /// `min_refund_bps` at most 10,000.
    pub fn set_jurisdiction_floor(
        env: Env,
        admin: Address,
        country_code: String,
        min_window_secs: u64,
        min_refund_bps: u32,
        allow_no_reason_return: bool,
    ) -> Result<(), Error> {
        require_admin(&env, &admin)?;
        if min_refund_bps > 10_000 {
            return Err(Error::Feature(FeatureError::JurisdictionFloorViolation));
        }
        let jurisdiction_code = encode_country_code(&country_code)?;
        let floor = JurisdictionRefundFloor {
            jurisdiction_code,
            min_refund_window_seconds: min_window_secs,
            min_refund_percentage_bps: min_refund_bps,
            active: true,
            allow_no_reason_return,
        };
        storage::set_jurisdiction_floor(&env, &floor);
        JurisdictionFloorSet {
            jurisdiction_code,
            min_window_secs,
            min_refund_bps,
            allow_no_reason_return,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the statutory floor registered for a country, if any.
    pub fn get_jurisdiction_floor(
        env: Env,
        country_code: String,
    ) -> Result<Option<JurisdictionRefundFloor>, Error> {
        let jurisdiction_code = encode_country_code(&country_code)?;
        Ok(storage::get_jurisdiction_floor(&env, jurisdiction_code))
    }

    /// Assigns a merchant to a jurisdiction. Admin-only, so a merchant
    /// cannot shop for the laxest floor. The merchant's existing policy is
    /// not rewritten; request validation enforces the floor regardless.
    pub fn set_merchant_jurisdiction(
        env: Env,
        admin: Address,
        merchant: Address,
        country_code: String,
    ) -> Result<(), Error> {
        require_admin(&env, &admin)?;
        let jurisdiction_code = encode_country_code(&country_code)?;
        storage::set_merchant_jurisdiction(&env, &merchant, jurisdiction_code);
        MerchantJurisdictionSet {
            merchant,
            jurisdiction_code,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns a merchant's assigned jurisdiction country code, if any.
    pub fn get_merchant_jurisdiction(env: Env, merchant: Address) -> Option<String> {
        storage::get_merchant_jurisdiction(&env, &merchant)
            .map(|code| decode_country_code(&env, code))
    }

    /// Sets the repeat-pair arbitrator cooldown duration. Admin-only.
    pub fn set_arbitrator_cooldown_config(
        env: Env,
        admin: Address,
        cooldown_secs: u64,
    ) -> Result<(), Error> {
        require_admin(&env, &admin)?;
        storage::set_cooldown_config(&env, cooldown_secs);
        Ok(())
    }

    /// Returns the configured repeat-pair cooldown in seconds.
    pub fn get_arbitrator_cooldown_config(env: Env) -> u64 {
        cooldown_secs(&env)
    }

    /// Returns the cooldown record for an `(arbitrator, counterparty)` pair.
    pub fn get_arbitrator_cooldown(
        env: Env,
        arbitrator: Address,
        counterparty: Address,
    ) -> Option<ArbitratorCooldown> {
        storage::get_arbitrator_cooldown(&env, &arbitrator, &counterparty)
    }

    /// Whether an arbitrator is currently eligible for a case between this
    /// merchant and customer.
    pub fn is_arbitrator_eligible(
        env: Env,
        arbitrator: Address,
        merchant: Address,
        customer: Address,
    ) -> bool {
        is_eligible(&env, &arbitrator, &merchant, &customer)
    }

    /// Explicit admin override clearing one pair's cooldown — the escape
    /// hatch when every registered arbitrator is cooling down against a
    /// party and a panel cannot be formed. Emits an audit event.
    pub fn admin_override_arbitrator_cooldown(
        env: Env,
        admin: Address,
        arbitrator: Address,
        counterparty: Address,
    ) -> Result<(), Error> {
        require_admin(&env, &admin)?;
        storage::remove_arbitrator_cooldown(&env, &arbitrator, &counterparty);
        ArbitratorCooldownOverridden {
            arbitrator,
            counterparty,
        }
        .publish(&env);
        Ok(())
    }
}
