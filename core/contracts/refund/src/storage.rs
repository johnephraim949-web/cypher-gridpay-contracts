//! Refund-contract storage: shared TTL/Merkle helpers re-exported from
//! `gridpay-common` (issue #553), the arbitrator-cooldown / jurisdiction
//! keys (issue #552), and the epoch reason-code analytics records the
//! contract's analytics entry points read and write.

use soroban_sdk::{contracttype, Address, Env, Symbol};

use crate::cooldown_registry::{ArbitratorCooldown, JurisdictionRefundFloor};
use crate::{EpochReasonCodeStats, RefundReasonCode};

pub use gridpay_common::merkle::{
    append_archived_leaf, archived_record_leaf, get_merkle_frontier,
    verify_archived_record_inclusion, IncrementalMerkleFrontier, MERKLE_TREE_DEPTH,
};
pub use gridpay_common::ttl::{
    extend_instance, extend_instance_until, extend_persistent, get_persistent, has_persistent,
    read_sharded, remove_persistent, set_persistent, write_sharded, StorageTier,
    DAY_IN_LEDGERS, INSTANCE_BUMP_AMOUNT, INSTANCE_LIFETIME_THRESHOLD, MAX_INSTANCE_STORAGE_BYTES,
    PERSISTENT_BUMP_AMOUNT, PERSISTENT_LIFETIME_THRESHOLD, SHARD_CAPACITY,
};
#[cfg(test)]
pub use gridpay_common::ttl::{assert_instance_storage_within_budget, instance_storage_xdr_len};

// ============================================================================
// COOLDOWN REGISTRY / JURISDICTION STORAGE (issue #552)
// ============================================================================

/// Persistent keys for arbitrator cooldowns and jurisdiction floors. All
/// entries are persistent with TTL renewal on every touch, so a cooldown or
/// statutory floor can never silently archive away while it should apply.
#[derive(Clone)]
#[contracttype]
pub enum CooldownKey {
    /// Repeat-pair record by (arbitrator, counterparty).
    Pair(Address, Address),
    /// Statutory floor by packed ISO-3166-1 alpha-2 code.
    Jurisdiction(u32),
    /// A merchant's assigned jurisdiction code.
    MerchantJurisdiction(Address),
    /// Admin-configured cooldown duration in seconds.
    Config,
}

pub fn get_arbitrator_cooldown(
    env: &Env,
    arbitrator: &Address,
    counterparty: &Address,
) -> Option<ArbitratorCooldown> {
    get_persistent(
        env,
        &CooldownKey::Pair(arbitrator.clone(), counterparty.clone()),
    )
}

pub fn set_arbitrator_cooldown(env: &Env, record: &ArbitratorCooldown) {
    set_persistent(
        env,
        &CooldownKey::Pair(record.arbitrator.clone(), record.merchant.clone()),
        record,
    );
}

pub fn remove_arbitrator_cooldown(env: &Env, arbitrator: &Address, counterparty: &Address) {
    remove_persistent(
        env,
        &CooldownKey::Pair(arbitrator.clone(), counterparty.clone()),
    );
}

pub fn get_jurisdiction_floor(env: &Env, jurisdiction_code: u32) -> Option<JurisdictionRefundFloor> {
    get_persistent(env, &CooldownKey::Jurisdiction(jurisdiction_code))
}

pub fn set_jurisdiction_floor(env: &Env, floor: &JurisdictionRefundFloor) {
    set_persistent(env, &CooldownKey::Jurisdiction(floor.jurisdiction_code), floor);
}

pub fn get_merchant_jurisdiction(env: &Env, merchant: &Address) -> Option<u32> {
    get_persistent(env, &CooldownKey::MerchantJurisdiction(merchant.clone()))
}

pub fn set_merchant_jurisdiction(env: &Env, merchant: &Address, jurisdiction_code: u32) {
    set_persistent(
        env,
        &CooldownKey::MerchantJurisdiction(merchant.clone()),
        &jurisdiction_code,
    );
}

pub fn get_cooldown_config(env: &Env) -> Option<u64> {
    get_persistent(env, &CooldownKey::Config)
}

pub fn set_cooldown_config(env: &Env, cooldown_secs: u64) {
    set_persistent(env, &CooldownKey::Config, &cooldown_secs);
}

// ============================================================================
// EPOCH REASON-CODE ANALYTICS
// ============================================================================

/// Every canonical reason code, in the fixed order analytics return.
pub const ALL_REASON_CODES: [RefundReasonCode; 6] = [
    RefundReasonCode::ProductDefect,
    RefundReasonCode::NonDelivery,
    RefundReasonCode::DuplicateCharge,
    RefundReasonCode::Unauthorized,
    RefundReasonCode::CustomerRequest,
    RefundReasonCode::Other,
];

/// Seconds per analytics epoch (30 days).
pub const REASON_EPOCH_SECS: u64 = 30 * 24 * 60 * 60;

/// The 30-day analytics epoch a timestamp falls in.
pub fn reason_epoch(timestamp: u64) -> u32 {
    (timestamp / REASON_EPOCH_SECS) as u32
}

fn reason_index(reason: &RefundReasonCode) -> u32 {
    match reason {
        RefundReasonCode::ProductDefect => 0,
        RefundReasonCode::NonDelivery => 1,
        RefundReasonCode::DuplicateCharge => 2,
        RefundReasonCode::Unauthorized => 3,
        RefundReasonCode::CustomerRequest => 4,
        RefundReasonCode::Other => 5,
    }
}

type EpochStatsKey = (Symbol, Option<Address>, u32, u32);

fn epoch_stats_key(
    env: &Env,
    merchant: &Option<Address>,
    epoch_id: u32,
    reason: &RefundReasonCode,
) -> EpochStatsKey {
    (
        Symbol::new(env, "epoch_reason_stats"),
        merchant.clone(),
        epoch_id,
        reason_index(reason),
    )
}

/// Reads one merchant's (or, with `merchant: None`, the platform-wide)
/// stats for a reason code in an epoch, zeroed where nothing happened.
pub fn read_epoch_reason_stats(
    env: &Env,
    merchant: Option<Address>,
    epoch_id: u32,
    reason: RefundReasonCode,
) -> EpochReasonCodeStats {
    let key = epoch_stats_key(env, &merchant, epoch_id, &reason);
    get_persistent(env, &key).unwrap_or(EpochReasonCodeStats {
        epoch_id,
        reason_code: reason,
        count: 0,
        total_amount: 0,
        approved_count: 0,
    })
}

fn bump_epoch_reason_stats(
    env: &Env,
    merchant: Option<Address>,
    epoch_id: u32,
    reason: &RefundReasonCode,
    approved_amount: Option<i128>,
) {
    let mut stats = read_epoch_reason_stats(env, merchant.clone(), epoch_id, reason.clone());
    match approved_amount {
        None => stats.count = stats.count.saturating_add(1),
        Some(amount) => {
            stats.approved_count = stats.approved_count.saturating_add(1);
            stats.total_amount = stats.total_amount.saturating_add(amount);
        }
    }
    let key = epoch_stats_key(env, &merchant, epoch_id, reason);
    set_persistent(env, &key, &stats);
}

/// Records refund activity in an epoch for both the merchant and the
/// platform-wide aggregate. `approved_amount: None` records a request;
/// `Some(amount)` records an approval/payout of that amount.
pub fn record_epoch_reason_stats(
    env: &Env,
    merchant: &Address,
    epoch_id: u32,
    reason: &RefundReasonCode,
    approved_amount: Option<i128>,
) {
    bump_epoch_reason_stats(env, Some(merchant.clone()), epoch_id, reason, approved_amount);
    bump_epoch_reason_stats(env, None, epoch_id, reason, approved_amount);
}
