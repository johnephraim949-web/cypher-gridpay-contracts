//! Timelocked parameter governance queue with a guardian veto window
//! (issue #574).
//!
//! Sensitive protocol-parameter changes are queued as
//! [`GovernanceProposal`]s instead of being applied immediately. A proposal
//! becomes executable only once its `eta_ledger` is reached, stays
//! executable until `expiry_ledger`, and can be vetoed by the designated
//! guardian at any point while it is still queued. The lifecycle itself
//! (queue / veto / execute / query) is implemented on `AdminContract` in
//! `lib.rs`; this module holds the shared types and constants.

use soroban_sdk::{contracttype, Address, String};

use crate::ProtocolParameter;

/// Minimum delay between queueing a governance proposal and its earliest
/// execution: 34_560 ledgers is ~48 hours at ~5 seconds per ledger.
pub const MIN_TIMELOCK_DELAY_LEDGERS: u64 = 34_560;

/// How long a queued proposal stays executable after its `eta_ledger`:
/// 120_960 ledgers is ~7 days at ~5 seconds per ledger. A proposal that is
/// not executed inside this window is reported as
/// [`ProposalStatus::Expired`] and can no longer be executed or vetoed.
pub const GOVERNANCE_PROPOSAL_VALIDITY_LEDGERS: u64 = 120_960;

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalStatus {
    Queued,
    Executed,
    Vetoed,
    Expired,
}

/// A timelocked protocol-parameter change awaiting its execution window.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GovernanceProposal {
    pub proposal_id: u64,
    pub proposer: Address,
    /// The protocol parameter this proposal changes when executed.
    pub param_key: ProtocolParameter,
    /// The new value for `param_key`, applied through the same guardrails
    /// (absolute bounds, step limit, cooldown) as a direct
    /// `sync_protocol_parameters` call.
    pub new_value: u64,
    pub queued_at_ledger: u64,
    /// Earliest ledger sequence at which the proposal may execute.
    pub eta_ledger: u64,
    /// Last ledger sequence at which the proposal may execute.
    pub expiry_ledger: u64,
    pub status: ProposalStatus,
    /// The guardian who vetoed the proposal, when `status` is `Vetoed`.
    pub vetoed_by: Option<Address>,
    /// The guardian's stated reason for the veto, when `status` is `Vetoed`.
    pub veto_reason: Option<String>,
}

impl GovernanceProposal {
    /// The status as of `current_ledger`: a still-queued proposal past its
    /// expiry window is reported as `Expired` even though the stored status
    /// remains `Queued` (an erroring execution attempt cannot persist the
    /// transition, so expiry is derived on read).
    pub fn effective_status(&self, current_ledger: u64) -> ProposalStatus {
        if self.status == ProposalStatus::Queued && current_ledger > self.expiry_ledger {
            ProposalStatus::Expired
        } else {
            self.status.clone()
        }
    }
}
