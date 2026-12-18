//! Ledger time helpers so tests stop open-coding `ledger().with_mut(...)`.

use soroban_sdk::{testutils::Ledger, Env};

/// Stateless helper for moving the test ledger clock.
pub struct LedgerClock;

impl LedgerClock {
    /// Advances the ledger timestamp by `secs` seconds.
    pub fn advance_secs(env: &Env, secs: u64) {
        env.ledger().with_mut(|ledger| {
            ledger.timestamp = ledger.timestamp.saturating_add(secs);
        });
    }

    /// Advances the ledger sequence number by `n` ledgers. The timestamp is
    /// left untouched: sequence and time are independent in Soroban tests,
    /// and conflating them hides expiry bugs.
    pub fn advance_ledgers(env: &Env, n: u32) {
        env.ledger().with_mut(|ledger| {
            ledger.sequence_number = ledger.sequence_number.saturating_add(n);
        });
    }

    /// Sets the ledger timestamp to exactly `ts`.
    pub fn set_timestamp(env: &Env, ts: u64) {
        env.ledger().set_timestamp(ts);
    }

    /// Current ledger timestamp.
    pub fn now(env: &Env) -> u64 {
        env.ledger().timestamp()
    }

    /// Current ledger sequence number.
    pub fn sequence(env: &Env) -> u32 {
        env.ledger().sequence()
    }
}
