//! Escrow-contract storage: shared TTL/Merkle helpers re-exported from
//! `gridpay-common` (issue #553), plus escrow-specific persistent records
//! and the tender-deposit keys (issue #551).

use soroban_sdk::{contracttype, Address, BytesN, Env};

use crate::tender_deposit::{TenderAuction, TenderBid};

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

// ============================================================================
// TENDER DEPOSIT STORAGE (issue #551)
// ============================================================================

/// Persistent keys for sealed-bid tender auctions. Auctions and bids hold
/// escrowed deposits, so they live in persistent storage with TTL renewal on
/// every touch (via `get_persistent` / `set_persistent`), never in instance
/// storage where an unbounded bidder set would bloat the instance footprint.
#[derive(Clone)]
#[contracttype]
pub enum TenderKey {
    /// Monotonic auction id counter.
    Counter,
    /// One auction record by id.
    Auction(u64),
    /// One bid by (auction_id, bidder).
    Bid(u64, Address),
    /// Bidder address by (auction_id, index), for bounded finalization walks.
    Bidder(u64, u32),
}

/// Allocates the next tender auction id.
pub fn next_tender_id(env: &Env) -> u64 {
    let counter: u64 = get_persistent(env, &TenderKey::Counter).unwrap_or(0);
    let id = counter + 1;
    set_persistent(env, &TenderKey::Counter, &id);
    id
}

pub fn get_tender_auction(env: &Env, auction_id: u64) -> Option<TenderAuction> {
    get_persistent(env, &TenderKey::Auction(auction_id))
}

pub fn set_tender_auction(env: &Env, auction: &TenderAuction) {
    set_persistent(env, &TenderKey::Auction(auction.tender_id), auction);
}

pub fn get_tender_bid(env: &Env, auction_id: u64, bidder: &Address) -> Option<TenderBid> {
    get_persistent(env, &TenderKey::Bid(auction_id, bidder.clone()))
}

pub fn set_tender_bid(env: &Env, auction_id: u64, bid: &TenderBid) {
    set_persistent(env, &TenderKey::Bid(auction_id, bid.bidder.clone()), bid);
}

pub fn get_tender_bidder(env: &Env, auction_id: u64, index: u32) -> Option<Address> {
    get_persistent(env, &TenderKey::Bidder(auction_id, index))
}

pub fn set_tender_bidder(env: &Env, auction_id: u64, index: u32, bidder: &Address) {
    set_persistent(env, &TenderKey::Bidder(auction_id, index), bidder);
}
