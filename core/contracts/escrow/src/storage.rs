//! Storage helpers that keep ledger entries alive.
//!
//! On Soroban, persistent entries and the contract instance are archived once
//! their TTL runs out, locking the funds and records they hold until someone
//! restores them. Every active read or write goes through these helpers so the
//! touched entry's TTL is extended automatically.

use soroban_sdk::{
    contracttype, symbol_short, xdr::ToXdr, Address, Bytes, BytesN, Env, IntoVal, Symbol,
    TryFromVal, Val, Vec,
};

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

/// Extends the TTL of the contract instance (and all instance storage).
pub fn extend_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

/// Approximate seconds per ledger (~5s).
const SECS_PER_LEDGER: u64 = 5;

/// Tiered storage lifetime policy for contract records.
///
/// Critical active locks (escrows that hold funds) get a deadline-aware TTL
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

/// Extends the instance TTL so it covers `deadline_secs + grace_secs` from now,
/// using at least `tier.bump_amount()` ledgers. Returns the TTL target in
/// ledgers.
pub fn extend_instance_until(
    env: &Env,
    tier: StorageTier,
    deadline_secs: u64,
    grace_secs: u64,
) -> u32 {
    let now = env.ledger().timestamp();
    let remaining = deadline_secs.saturating_sub(now);
    let target_secs = remaining.saturating_add(grace_secs);
    let target_ledgers = (target_secs.div_ceil(SECS_PER_LEDGER)) as u32;
    let bump = tier.bump_amount().max(target_ledgers);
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

/// A pending mutual custom-split settlement proposal for a disputed escrow
/// (Issue #433). Stored under `DataKey::MutualSettlement(escrow_id)`.
///
/// `nonce` increments on every (counter-)proposal so a counterparty can pin the
/// exact terms it is accepting, preventing same-ledger front-running.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct MutualSettlementProposal {
    pub escrow_id: u64,
    pub proposer: Address,
    pub merchant_amount: i128,
    pub customer_amount: i128,
    pub expires_at: u64,
    pub nonce: u32,
}

/// Buyer inspection window state for a delivered escrow (Issue #434). Stored
/// under `DataKey::Inspection(escrow_id)`.
///
/// `delivered_at` is the ledger timestamp of the delivery attestation,
/// `inspection_deadline` is when optimistic auto-release unlocks, `extended`
/// enforces the single-use bounded extension, and `delivery_proof_hash` pins
/// the attested delivery evidence.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct InspectionState {
    pub delivered_at: u64,
    pub inspection_deadline: u64,
    pub extended: bool,
    pub delivery_proof_hash: BytesN<32>,
}

/// Depth of the archived-record Merkle accumulator (Issue #243): up to 2^20
/// leaves, with a frontier of 20 * 32 = 640 bytes.
pub const MERKLE_TREE_DEPTH: u32 = 20;

const MERKLE_FRONTIER_KEY: Symbol = symbol_short!("arch_imt");

/// Incremental Merkle tree over the SHA-256 digests of finalized/archived
/// records (Issue #243). Only the rightmost filled node of each level is kept,
/// so off-chain copies of archived records can be proven against `root`.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct IncrementalMerkleFrontier {
    pub frontier: Vec<BytesN<32>>,
    pub leaf_count: u64,
    pub root: BytesN<32>,
}

fn hash_pair(env: &Env, left: &BytesN<32>, right: &BytesN<32>) -> BytesN<32> {
    let mut data = Bytes::from_array(env, &left.to_array());
    data.extend_from_array(&right.to_array());
    env.crypto().sha256(&data).to_bytes()
}

/// Returns the stored frontier, or the empty tree (all-zero leaves).
pub fn get_merkle_frontier(env: &Env) -> IncrementalMerkleFrontier {
    if let Some(imt) = get_persistent(env, &MERKLE_FRONTIER_KEY) {
        return imt;
    }
    let mut frontier = Vec::new(env);
    let mut zero = BytesN::from_array(env, &[0u8; 32]);
    for _ in 0..MERKLE_TREE_DEPTH {
        frontier.push_back(zero.clone());
        zero = hash_pair(env, &zero, &zero);
    }
    IncrementalMerkleFrontier {
        frontier,
        leaf_count: 0,
        root: zero,
    }
}

/// SHA-256 digest of a record's XDR encoding, used as its Merkle leaf.
pub fn archived_record_leaf<T>(env: &Env, record: &T) -> BytesN<32>
where
    T: IntoVal<Env, Val> + Clone,
{
    env.crypto().sha256(&record.clone().to_xdr(env)).to_bytes()
}

/// Returned when all 2^`MERKLE_TREE_DEPTH` accumulator leaves are used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArchiveAccumulatorFull;

/// Appends a leaf to the accumulator and returns its index.
///
/// # Errors
/// Returns `ArchiveAccumulatorFull` once all 2^`MERKLE_TREE_DEPTH` leaves
/// are used.
#[cfg_attr(not(test), deny(clippy::panic, clippy::unwrap_used, clippy::expect_used))]
pub fn append_archived_leaf(
    env: &Env,
    leaf: BytesN<32>,
) -> Result<u64, ArchiveAccumulatorFull> {
    let mut imt = get_merkle_frontier(env);
    let index = imt.leaf_count;
    if index >= 1u64 << MERKLE_TREE_DEPTH {
        return Err(ArchiveAccumulatorFull);
    }

    let mut node = leaf;
    let mut zero = BytesN::from_array(env, &[0u8; 32]);
    let mut position = index;
    for level in 0..MERKLE_TREE_DEPTH {
        if position & 1 == 0 {
            imt.frontier.set(level, node.clone());
            node = hash_pair(env, &node, &zero);
        } else {
            node = hash_pair(env, &imt.frontier.get_unchecked(level), &node);
        }
        zero = hash_pair(env, &zero, &zero);
        position >>= 1;
    }

    imt.root = node;
    imt.leaf_count += 1;
    set_persistent(env, &MERKLE_FRONTIER_KEY, &imt);
    Ok(index)
}

/// Checks that `leaf_hash` sits at `index` under the current root, given its
/// `MERKLE_TREE_DEPTH` sibling hashes ordered from the leaf level upwards.
/// Indices at or beyond `leaf_count` are rejected.
pub fn verify_archived_record_inclusion(
    env: &Env,
    leaf_hash: BytesN<32>,
    index: u64,
    proof: Vec<BytesN<32>>,
) -> bool {
    let imt = get_merkle_frontier(env);
    if index >= imt.leaf_count || proof.len() != MERKLE_TREE_DEPTH {
        return false;
    }

    let mut node = leaf_hash;
    let mut position = index;
    for sibling in proof.iter() {
        node = if position & 1 == 0 {
            hash_pair(env, &node, &sibling)
        } else {
            hash_pair(env, &sibling, &node)
        };
        position >>= 1;
    }
    node == imt.root
}
