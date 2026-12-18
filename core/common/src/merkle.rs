//! Archived-record Merkle accumulator shared by the payment, escrow and
//! refund contracts (issue #553).
//!
//! Finalized/archived records are committed as SHA-256 leaves of their XDR
//! encoding into an incremental Merkle tree of depth [`MERKLE_TREE_DEPTH`]
//! (up to 2^20 leaves). Only the rightmost filled node of each level (the
//! frontier, 20 * 32 = 640 bytes) is stored, under the same `arch_imt`
//! persistent key each contract used before this extraction, so existing
//! accumulators keep verifying against the same root.

use soroban_sdk::{contracttype, symbol_short, xdr::ToXdr, Bytes, BytesN, Env, IntoVal, Symbol, Val, Vec};

use crate::ttl::{get_persistent, set_persistent};

/// Depth of the archived-record Merkle accumulator: up to 2^20 leaves.
pub const MERKLE_TREE_DEPTH: u32 = 20;

/// Maximum number of leaves the accumulator can hold.
pub const MERKLE_MAX_LEAVES: u64 = 1u64 << MERKLE_TREE_DEPTH;

const MERKLE_FRONTIER_KEY: Symbol = symbol_short!("arch_imt");

/// Incremental Merkle tree over the SHA-256 digests of finalized/archived
/// records. Only the rightmost filled node of each level is kept, so
/// off-chain copies of archived records can be proven against `root`.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct IncrementalMerkleFrontier {
    pub frontier: Vec<BytesN<32>>,
    pub leaf_count: u64,
    pub root: BytesN<32>,
}

/// SHA-256 of `left || right`, the internal-node hash.
pub fn hash_pair(env: &Env, left: &BytesN<32>, right: &BytesN<32>) -> BytesN<32> {
    let mut data = Bytes::from_array(env, &left.to_array());
    data.extend_from_array(&right.to_array());
    env.crypto().sha256(&data).to_bytes()
}

/// The empty tree: every leaf is the all-zero hash.
pub fn empty_frontier(env: &Env) -> IncrementalMerkleFrontier {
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

/// Returns the stored frontier, or the empty tree if none was ever written.
pub fn get_merkle_frontier(env: &Env) -> IncrementalMerkleFrontier {
    if let Some(imt) = get_persistent(env, &MERKLE_FRONTIER_KEY) {
        return imt;
    }
    empty_frontier(env)
}

/// SHA-256 digest of a record's XDR encoding, used as its Merkle leaf.
pub fn archived_record_leaf<T>(env: &Env, record: &T) -> BytesN<32>
where
    T: IntoVal<Env, Val> + Clone,
{
    env.crypto().sha256(&record.clone().to_xdr(env)).to_bytes()
}

/// Appends `leaf` to an in-memory frontier and returns its index, or `None`
/// when the tree is already full (checked, never wrapping `leaf_count`).
pub fn append_to_frontier(
    env: &Env,
    imt: &mut IncrementalMerkleFrontier,
    leaf: BytesN<32>,
) -> Option<u64> {
    let index = imt.leaf_count;
    if index >= MERKLE_MAX_LEAVES {
        return None;
    }
    let next_count = index.checked_add(1)?;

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
    imt.leaf_count = next_count;
    Some(index)
}

/// Appends a leaf to the stored accumulator and returns its index.
///
/// # Panics
/// Panics once all 2^`MERKLE_TREE_DEPTH` leaves are used.
pub fn append_archived_leaf(env: &Env, leaf: BytesN<32>) -> u64 {
    let mut imt = get_merkle_frontier(env);
    let index = append_to_frontier(env, &mut imt, leaf)
        .expect("archived record accumulator is full");
    set_persistent(env, &MERKLE_FRONTIER_KEY, &imt);
    index
}

/// Checks an inclusion proof against an explicit root: `proof` holds the
/// `MERKLE_TREE_DEPTH` sibling hashes ordered from the leaf level upwards.
pub fn verify_proof(
    env: &Env,
    root: &BytesN<32>,
    leaf_hash: BytesN<32>,
    index: u64,
    proof: &Vec<BytesN<32>>,
) -> bool {
    if index >= MERKLE_MAX_LEAVES || proof.len() != MERKLE_TREE_DEPTH {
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
    node == *root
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
    if index >= imt.leaf_count {
        return false;
    }
    verify_proof(env, &imt.root, leaf_hash, index, &proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zero_siblings(env: &Env) -> Vec<BytesN<32>> {
        // Sibling chain for leaf 0 of a tree whose other leaves are zero.
        let mut proof = Vec::new(env);
        let mut zero = BytesN::from_array(env, &[0u8; 32]);
        for _ in 0..MERKLE_TREE_DEPTH {
            proof.push_back(zero.clone());
            zero = hash_pair(env, &zero, &zero);
        }
        proof
    }

    #[test]
    fn first_leaf_proves_against_root() {
        let env = Env::default();
        let mut imt = empty_frontier(&env);
        let leaf = BytesN::from_array(&env, &[7u8; 32]);
        assert_eq!(append_to_frontier(&env, &mut imt, leaf.clone()), Some(0));
        assert_eq!(imt.leaf_count, 1);
        assert!(verify_proof(&env, &imt.root, leaf.clone(), 0, &zero_siblings(&env)));
        // A different leaf, or the same leaf at another index, must not prove.
        let other = BytesN::from_array(&env, &[8u8; 32]);
        assert!(!verify_proof(&env, &imt.root, other, 0, &zero_siblings(&env)));
        assert!(!verify_proof(&env, &imt.root, leaf, 1, &zero_siblings(&env)));
    }

    #[test]
    fn root_changes_with_every_leaf() {
        let env = Env::default();
        let mut imt = empty_frontier(&env);
        let empty_root = imt.root.clone();
        append_to_frontier(&env, &mut imt, BytesN::from_array(&env, &[1u8; 32]));
        let root_one = imt.root.clone();
        append_to_frontier(&env, &mut imt, BytesN::from_array(&env, &[2u8; 32]));
        assert_ne!(empty_root, root_one);
        assert_ne!(root_one, imt.root);
        assert_eq!(imt.leaf_count, 2);
    }

    #[test]
    fn full_tree_rejects_without_wrapping() {
        let env = Env::default();
        let mut imt = empty_frontier(&env);
        imt.leaf_count = MERKLE_MAX_LEAVES;
        assert_eq!(
            append_to_frontier(&env, &mut imt, BytesN::from_array(&env, &[1u8; 32])),
            None
        );
        assert_eq!(imt.leaf_count, MERKLE_MAX_LEAVES);
    }

    #[test]
    fn malformed_proof_rejected() {
        let env = Env::default();
        let mut imt = empty_frontier(&env);
        let leaf = BytesN::from_array(&env, &[3u8; 32]);
        append_to_frontier(&env, &mut imt, leaf.clone());
        let short = Vec::new(&env);
        assert!(!verify_proof(&env, &imt.root, leaf, 0, &short));
    }
}
