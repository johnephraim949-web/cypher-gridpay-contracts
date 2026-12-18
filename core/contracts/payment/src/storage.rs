//! Payment-contract storage: shared TTL/Merkle helpers re-exported from
//! `gridpay-common` (issue #553), plus the payment-specific persistent
//! records (prepaid vaults, storefronts, tariff schedules).

use soroban_sdk::{contracttype, Env, IntoVal, TryFromVal, Val};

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
// PREPAID VAULT STORAGE
// ============================================================================

#[derive(Clone)]
#[contracttype]
pub enum PrepaidVaultKey {
    Vault(u64),
    Counter,
}

pub fn set_prepaid_vault<V>(env: &Env, key: &PrepaidVaultKey, value: &V)
where
    V: IntoVal<Env, Val>,
{
    set_persistent(env, key, value);
}

pub fn get_prepaid_vault<V>(env: &Env, key: &PrepaidVaultKey) -> Option<V>
where
    V: TryFromVal<Env, Val>,
{
    get_persistent(env, key)
}

pub fn bump_prepaid_vault(env: &Env, key: &PrepaidVaultKey) {
    if has_persistent(env, key) {
        extend_persistent(env, key);
    }
}

// ============================================================================
// STOREFRONT AND TARIFF STORAGE
// ============================================================================

/// Storefront configs and per-token balances live in persistent storage so an
/// unbounded number of storefronts never grows the contract instance footprint.
pub fn get_storefront_config<K>(env: &Env, key: &K) -> Option<crate::StorefrontConfig>
where
    K: IntoVal<Env, Val>,
    crate::StorefrontConfig: TryFromVal<Env, Val>,
{
    get_persistent(env, key)
}

pub fn set_storefront_config<K>(env: &Env, key: &K, config: &crate::StorefrontConfig)
where
    K: IntoVal<Env, Val>,
    crate::StorefrontConfig: IntoVal<Env, Val>,
{
    set_persistent(env, key, config);
}

pub fn get_storefront_balance<K>(env: &Env, key: &K) -> i128
where
    K: IntoVal<Env, Val>,
{
    get_persistent::<K, i128>(env, key).unwrap_or(0)
}

pub fn set_storefront_balance<K>(env: &Env, key: &K, balance: i128)
where
    K: IntoVal<Env, Val>,
{
    set_persistent(env, key, &balance);
}

pub fn get_tariff_schedule<K>(env: &Env, key: &K) -> Option<crate::TariffSchedule>
where
    K: IntoVal<Env, Val>,
    crate::TariffSchedule: TryFromVal<Env, Val>,
{
    get_persistent(env, key)
}

pub fn set_tariff_schedule<K>(env: &Env, key: &K, schedule: &crate::TariffSchedule)
where
    K: IntoVal<Env, Val>,
    crate::TariffSchedule: IntoVal<Env, Val>,
{
    set_persistent(env, key, schedule);
}
