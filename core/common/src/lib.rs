//! Shared building blocks for the Cypher GridPay core contracts
//! (payment, escrow, refund) — issue #553.
//!
//! Before this crate existed, `fixed_math.rs` was pulled into payment and
//! refund through fragile `#[path = "../../escrow/src/fixed_math.rs"]`
//! includes, `reentrancy.rs` was copy-pasted into all three contracts, and
//! the storage-TTL and archived-record Merkle helpers were duplicated in
//! each contract's `storage.rs`. They now live here exactly once:
//!
//! * [`fixed_math`] — U256-widened checked `mul_div_floor` / `mul_div_ceil`
//!   and basis-point math with zero-panic `Result` APIs.
//! * [`reentrancy`] — the canonical RAII [`reentrancy::ExternalEntry`] guard
//!   with sibling-callback context. Storage key encodings
//!   (`TemporaryKey::ReentrancyLock` / `CallContext`) are byte-identical to
//!   the per-contract copies it replaces.
//! * [`ttl`] — adaptive instance/persistent TTL bump policies, tiered
//!   lifetimes, and sharded-registry storage helpers.
//! * [`merkle`] — the archived-record incremental Merkle accumulator with
//!   checked capacity overflow.
//!
//! The crate is strictly `#![no_std]` and depends only on `soroban-sdk`, so
//! linking it adds no code to a contract's WASM beyond the helpers that
//! contract already compiled in.
#![no_std]

pub mod fixed_math;
pub mod merkle;
pub mod reentrancy;
pub mod ttl;
