//! Adaptive storage-TTL helpers shared by the payment, escrow and refund
//! contracts (issue #553).
//!
//! On Soroban, persistent entries and the contract instance are archived once
//! their TTL runs out, locking the funds and records they hold until someone
//! restores them. Every active read or write in the three contracts goes
//! through these helpers so the touched entry's TTL is extended automatically.
//! The constants and thresholds are exactly the values each contract used
//! before this extraction, so on-chain TTL behaviour is unchanged.

use soroban_sdk::{Env, IntoVal, TryFromVal, Val, Vec};

/// Approximate number of ledgers closed per day (~5s per ledger).
pub const DAY_IN_LEDGERS: u32 = 17_280;

/// Persistent entries are extended to this many ledgers when touched.
pub const PERSISTENT_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
/// Persistent entries are only extended once their TTL drops below this.
pub const PERSISTENT_LIFETIME_THRESHOLD: u32 = PERSISTENT_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// The contract instance is extended to this many ledgers when touched.
pub const INSTANCE_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
/// The contract instance is only extended once its TTL drops below this.
pub const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// Approximate seconds per ledger (~5s).
pub const SECS_PER_LEDGER: u64 = 5;

/// Instance-storage budget the sharded registries are kept under.
pub const MAX_INSTANCE_STORAGE_BYTES: u32 = 4_096;

/// Entries per persistent shard for sharded address registries.
pub const SHARD_CAPACITY: u32 = 32;

/// Tiered storage lifetime policy for contract records.
///
/// Critical active locks (records that hold funds) get a deadline-aware TTL
/// extension so they outlive their dispute window. Standard active records get
/// the default persistent bump. Terminal audit records get a minimal bump
/// since they no longer hold funds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageTier {
    /// Funds-locking state: longest TTL, deadline-aware bumping.
    CriticalActiveLock,
    /// Still live but no funds at risk: standard 30-day bump.
    StandardActive,
    /// Terminal/audit-only: minimal 1-day bump.
    TerminalAuditRecord,
}

impl StorageTier {
    /// Base bump amount (in ledgers) for this tier.
    pub fn bump_amount(&self) -> u32 {
        match self {
            StorageTier::CriticalActiveLock => PERSISTENT_BUMP_AMOUNT,
            StorageTier::StandardActive => PERSISTENT_BUMP_AMOUNT,
            StorageTier::TerminalAuditRecord => DAY_IN_LEDGERS,
        }
    }
}

/// Ledgers needed to cover `secs` seconds, rounded up. Saturates at
/// `u32::MAX` instead of wrapping for absurd horizons.
pub fn ledgers_for_seconds(secs: u64) -> u32 {
    let ledgers = secs.div_ceil(SECS_PER_LEDGER);
    if ledgers > u32::MAX as u64 {
        u32::MAX
    } else {
        ledgers as u32
    }
}

/// TTL target (in ledgers) for keeping an entry alive until
/// `deadline_secs + grace_secs`, using at least the tier's base bump.
pub fn bump_for_deadline(tier: StorageTier, now_secs: u64, deadline_secs: u64, grace_secs: u64) -> u32 {
    let remaining = deadline_secs.saturating_sub(now_secs);
    let target = ledgers_for_seconds(remaining.saturating_add(grace_secs));
    tier.bump_amount().max(target)
}

/// Extends the TTL of the contract instance (and all instance storage).
pub fn extend_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

/// Extends the instance TTL so it covers `deadline_secs + grace_secs` from now,
/// using at least `tier.bump_amount()` ledgers. Returns the TTL target in
/// ledgers.
pub fn extend_instance_until(
    env: &Env,
    tier: StorageTier,
    deadline_secs: u64,
    grace_secs: u64,
) -> u32 {
    let bump = bump_for_deadline(tier, env.ledger().timestamp(), deadline_secs, grace_secs);
    env.storage().instance().extend_ttl(bump, bump);
    bump
}

/// Extends the TTL of a persistent entry. The entry must exist.
pub fn extend_persistent<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    env.storage().persistent().extend_ttl(
        key,
        PERSISTENT_LIFETIME_THRESHOLD,
        PERSISTENT_BUMP_AMOUNT,
    );
}

/// Reads a persistent entry, extending its TTL if it exists.
pub fn get_persistent<K, V>(env: &Env, key: &K) -> Option<V>
where
    K: IntoVal<Env, Val>,
    V: TryFromVal<Env, Val>,
{
    let value = env.storage().persistent().get::<K, V>(key);
    if value.is_some() {
        extend_persistent(env, key);
    }
    value
}

/// Checks whether a persistent entry exists, extending its TTL if it does.
pub fn has_persistent<K>(env: &Env, key: &K) -> bool
where
    K: IntoVal<Env, Val>,
{
    let exists = env.storage().persistent().has(key);
    if exists {
        extend_persistent(env, key);
    }
    exists
}

/// Writes a persistent entry and extends its TTL.
pub fn set_persistent<K, V>(env: &Env, key: &K, value: &V)
where
    K: IntoVal<Env, Val>,
    V: IntoVal<Env, Val>,
{
    env.storage().persistent().set(key, value);
    extend_persistent(env, key);
}

/// Removes a persistent entry if present.
pub fn remove_persistent<K>(env: &Env, key: &K)
where
    K: IntoVal<Env, Val>,
{
    env.storage().persistent().remove(key);
}

fn shard_count(count: u32) -> u32 {
    count.div_ceil(SHARD_CAPACITY)
}

/// Reads a sharded vector from persistent storage. The item count lives in
/// instance storage under `count_key`; shard `i` (up to [`SHARD_CAPACITY`]
/// items) lives in persistent storage under `shard_key(i)`. Returns `None`
/// when no count has ever been written, so callers can fall back to a legacy
/// instance-stored list.
pub fn read_sharded<T, CK, SK, F>(env: &Env, count_key: &CK, shard_key: F) -> Option<Vec<T>>
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val>,
    CK: IntoVal<Env, Val>,
    SK: IntoVal<Env, Val>,
    F: Fn(u32) -> SK,
{
    let count: u32 = env.storage().instance().get(count_key)?;
    let mut items = Vec::new(env);
    for shard in 0..shard_count(count) {
        if let Some(part) = get_persistent::<SK, Vec<T>>(env, &shard_key(shard)) {
            items.append(&part);
        }
    }
    Some(items)
}

/// Writes a vector as persistent shards of up to [`SHARD_CAPACITY`] items,
/// removing shards left over from a previously longer list, and records the
/// item count in instance storage under `count_key`.
pub fn write_sharded<T, CK, SK, F>(env: &Env, count_key: &CK, shard_key: F, items: &Vec<T>)
where
    T: IntoVal<Env, Val> + TryFromVal<Env, Val>,
    CK: IntoVal<Env, Val>,
    SK: IntoVal<Env, Val>,
    F: Fn(u32) -> SK,
{
    let old_count: u32 = env.storage().instance().get(count_key).unwrap_or(0);
    let count = items.len();
    for shard in 0..shard_count(count) {
        let start = shard * SHARD_CAPACITY;
        let end = (start + SHARD_CAPACITY).min(count);
        set_persistent(env, &shard_key(shard), &items.slice(start..end));
    }
    for shard in shard_count(count)..shard_count(old_count) {
        env.storage().persistent().remove(&shard_key(shard));
    }
    env.storage().instance().set(count_key, &count);
}

/// XDR-encoded length (in bytes) of the contract's instance storage.
/// Test-only: enumerating instance storage needs the SDK test utilities,
/// enabled through this crate's `testutils` feature in dev-dependencies.
#[cfg(feature = "testutils")]
pub fn instance_storage_xdr_len(env: &Env, contract: &soroban_sdk::Address) -> u32 {
    use soroban_sdk::{testutils::storage::Instance as _, xdr::ToXdr};
    env.as_contract(contract, || env.storage().instance().all().to_xdr(env).len())
}

/// Asserts that the contract's instance storage is within
/// [`MAX_INSTANCE_STORAGE_BYTES`].
#[cfg(feature = "testutils")]
pub fn assert_instance_storage_within_budget(env: &Env, contract: &soroban_sdk::Address) {
    let len = instance_storage_xdr_len(env, contract);
    assert!(
        len < MAX_INSTANCE_STORAGE_BYTES,
        "instance storage is {len} bytes, budget is {MAX_INSTANCE_STORAGE_BYTES}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_bump_amounts() {
        assert_eq!(
            StorageTier::CriticalActiveLock.bump_amount(),
            30 * DAY_IN_LEDGERS
        );
        assert_eq!(StorageTier::StandardActive.bump_amount(), 30 * DAY_IN_LEDGERS);
        assert_eq!(StorageTier::TerminalAuditRecord.bump_amount(), DAY_IN_LEDGERS);
    }

    #[test]
    fn ledgers_round_up_and_saturate() {
        assert_eq!(ledgers_for_seconds(0), 0);
        assert_eq!(ledgers_for_seconds(1), 1);
        assert_eq!(ledgers_for_seconds(5), 1);
        assert_eq!(ledgers_for_seconds(6), 2);
        assert_eq!(ledgers_for_seconds(u64::MAX), u32::MAX);
    }

    #[test]
    fn deadline_bump_never_below_tier_floor() {
        // Deadline already passed: the tier floor still applies.
        assert_eq!(
            bump_for_deadline(StorageTier::StandardActive, 1_000, 500, 0),
            PERSISTENT_BUMP_AMOUNT
        );
        // A deadline a year out dominates the 30-day floor.
        let year = 365 * 24 * 60 * 60;
        assert_eq!(
            bump_for_deadline(StorageTier::TerminalAuditRecord, 0, year, 0),
            ledgers_for_seconds(year)
        );
        // Grace extends the target.
        assert!(
            bump_for_deadline(StorageTier::TerminalAuditRecord, 0, year, year)
                > bump_for_deadline(StorageTier::TerminalAuditRecord, 0, year, 0)
        );
    }
}
