//! orchestrator/contracts/admin/src/escape_hatch.rs
//!
//! Protocol Escape-Hatch Recovery Mode guaranteeing self-custodial exit rights
//! if emergency pause exceeds maximum governance ceilings (Issue #573).
//!
//! The admin contract persists an [`EscapeState`] whenever
//! `emergency_pause_all` activates. Once the pause has been continuously
//! active for at least [`MAX_PAUSE_CEILING_LEDGERS`], anyone may call the
//! permissionless `activate_escape_hatch` entry point, which transitions the
//! state to `EscapeActive` and notifies the payment, escrow and refund
//! contracts to unlock their user self-withdrawal paths. An active escape
//! hatch cannot be silently reverted by `emergency_unpause_all`; governance
//! must explicitly complete recovery via `complete_escape_recovery`.

use soroban_sdk::{contracttype, Address};

pub const MAX_PAUSE_CEILING_LEDGERS: u64 = 241_920; // ~14 days at 5s per ledger

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EscapeState {
    Normal,
    Paused(u64), // Records pause onset ledger
    EscapeActive(u64), // Records escape activation ledger
}

impl EscapeState {
    /// Whether the pause ceiling has been reached at `current_ledger`, so
    /// the permissionless escape hatch may be activated.
    pub fn is_escape_ready(&self, current_ledger: u64) -> bool {
        match self {
            EscapeState::Paused(pause_started_ledger) => {
                current_ledger
                    >= pause_started_ledger.saturating_add(MAX_PAUSE_CEILING_LEDGERS)
            }
            _ => false,
        }
    }
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscapeClaim {
    pub claimant: Address,
    pub contract_id: Address,
    pub amount: i128,
    pub claimed_at_ledger: u64,
}
