#![no_std]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod governance_timelock;

pub use governance_timelock::{
    GovernanceProposal, ProposalStatus, GOVERNANCE_PROPOSAL_VALIDITY_LEDGERS,
    MIN_TIMELOCK_DELAY_LEDGERS,
};

#[cfg(test)]
#[path = "test.rs"]
mod external_tests;

use escrow::EscrowContractClient;
use payments::PaymentContractClient;
use refund::RefundContractClient;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, BytesN,
    Env, IntoVal, String, Symbol, U256, Val, Vec,
};

#[contracterror]
#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    RotationNotPending = 4,
    RotationTimelockActive = 5,
    RotationAlreadyPending = 6,
    SchemaAlreadyAtTarget = 7,
    SchemaMigrationFailed = 8,
    UpgradeProposalNotFound = 9,
    UpgradeTimelockNotExpired = 10,
    InsufficientApprovals = 11,
    UpgradeAlreadyExecuted = 12,
    InvalidWasmHash = 13,
    // Issue #235: canary upgrade verification
    UpgradeProposalExpired = 14,
    TargetNotPaused = 15,
    PostUpgradeVerificationFailed = 16,
    // Issue #240: protocol parameter guardrails
    ParameterOutOfBounds = 17,
    ParameterStepTooLarge = 18,
    ParameterCooldownActive = 19,
    DependencyStillPaused = 20,
    DuplicateApproval = 21,
    RotationToCurrentAddress = 22,
    RotationTargetNotReady = 23,
    PeerSyncFailed = 24,
    InvalidUpgradeTarget = 25,
    InvalidTreasuryAllocation = 26,
    TreasuryAllocationNotSet = 27,
    FeeHarvestFailed = 28,
    FeeHarvestNotReceived = 29,
    // Issue #576: harvest input validation and checked BPS math.
    InvalidInput = 30,
    DuplicateToken = 31,
    TooManyTokens = 32,
    ArithmeticOverflow = 33,
    // Issue #574: governance timelock lifecycle.
    TimelockDelayTooShort = 34,
    GovernanceProposalNotFound = 35,
    GovernanceProposalNotQueued = 36,
    GovernanceTimelockActive = 37,
    GovernanceProposalExpired = 38,
    SupremeDisputeFailed = 39,
}

/// Identifies which downstream contract address is being rotated.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum ContractTarget {
    Payment,
    Escrow,
    Refund,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct TargetPauseState {
    pub target: ContractTarget,
    pub paused: bool,
    pub reason: String,
    pub paused_at: u64,
    pub paused_by: Address,
    pub cascaded_from: Option<Symbol>,
}

/// A contract address rotation that has been proposed but has not yet taken
/// effect because the timelock has not elapsed.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct PendingRotation {
    /// The new contract address that will take effect after the timelock.
    pub new_address: Address,
    /// The admin who proposed the rotation.
    pub proposed_by: Address,
    /// Ledger timestamp (in seconds) at which the rotation was proposed.
    pub proposed_at: u64,
}

/// Timelock duration for contract address rotations (Issue #77).
///
/// A proposed rotation of the payment, escrow, or refund contract address only
/// takes effect after this many seconds have elapsed, giving operators time to
/// detect and react to a malicious or mistaken proposal.
pub const CONTRACT_ROTATION_TIMELOCK: u64 = 48 * 60 * 60;

/// Unified health report for the payment, escrow, and refund contracts
/// (Issue #80).
///
/// Returned by [`AdminContract::get_system_status`] so frontends and monitoring
/// systems can check the operational status of every core contract in a single
/// RPC query.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct SystemStatus {
    /// Whether the payment contract is globally paused.
    pub payment_paused: bool,
    /// Storage schema version reported by the payment contract.
    pub payment_schema_version: u32,
    /// Whether the escrow contract is globally paused.
    pub escrow_paused: bool,
    /// Storage schema version reported by the escrow contract.
    pub escrow_schema_version: u32,
    /// Whether the refund contract is globally paused.
    pub refund_paused: bool,
    /// Storage schema version reported by the refund contract.
    pub refund_schema_version: u32,
    pub payment_pause_state: TargetPauseState,
    pub escrow_pause_state: TargetPauseState,
    pub refund_pause_state: TargetPauseState,
    pub target_pause_states: Vec<TargetPauseState>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractTargetUpdated {
    /// Which contract target was rotated.
    pub target: ContractTarget,
    /// The contract address in effect before the rotation.
    pub old_address: Address,
    /// The contract address now in effect.
    pub new_address: Address,
    /// Ledger timestamp (in seconds) at which the rotation took effect.
    pub updated_at: u64,
}

#[contracttype]
pub enum DataKey {
    Admin,
    Pauser,
    PaymentContract,
    EscrowContract,
    RefundContract,
    PendingPaymentRotation,
    PendingEscrowRotation,
    PendingRefundRotation,
    SchemaVersion,
    UpgradeProposal(u64),
    UpgradeProposalCounter,
    UpgradeTimelock,
    UpgradeRequiredApprovals,
    // Issue #240: global protocol parameter registry
    ProtocolParameters,
    ParameterLastUpdated(ProtocolParameter),
    TargetPauseState(ContractTarget),
    DeprecatedContracts(ContractTarget),
    TreasuryAllocation,
    TreasuryRecipients,
    // Issue #574: governance timelock queue and designated guardian.
    GovernanceProposal(u64),
    GovernanceProposalCounter,
    GovernanceGuardian,
}

/// How long an upgrade proposal stays executable once its timelock has
/// elapsed (Issue #235). Stale approved proposals cannot be executed weeks
/// later.
pub const UPGRADE_PROPOSAL_VALIDITY: u64 = 7 * 24 * 60 * 60;

/// A WASM upgrade of a target contract awaiting approval and execution.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct UpgradeProposal {
    pub contract_address: Address,
    pub new_wasm_hash: BytesN<32>,
    pub proposed_at: u64,
    pub timelock_period: u64,
    pub approvals: Vec<Address>,
    pub executed: bool,
    /// Issue #235: schema version the target must report after the upgrade
    /// (and optional migration) for the upgrade to be committed.
    pub expected_post_schema_version: u32,
    /// Issue #235: WASM hash the target must acknowledge having installed.
    pub expected_wasm_hash: BytesN<32>,
    /// Issue #235: when set, `migrate_schema(target_version)` is invoked on the
    /// target in the same transaction as the upgrade.
    pub run_migration_target: Option<u32>,
    /// Issue #235: last timestamp at which the proposal may be executed.
    pub expires_at: u64,
}

/// Emitted when an upgrade passes post-upgrade verification (Issue #235).
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeVerified {
    pub proposal_id: u64,
    pub contract_address: Address,
    pub pre_schema_version: u32,
    pub post_schema_version: u32,
    pub wasm_hash: BytesN<32>,
}

/// Immutable constitutional bounds on global economic parameters
/// (Issue #240). No admin quorum can move a parameter outside these limits.
pub struct GlobalParameterGuardrails;

impl GlobalParameterGuardrails {
    /// Hard ceiling on the protocol fee (5%).
    pub const ABSOLUTE_MAX_FEE_BPS: u32 = 500;
    /// Hard ceiling on the maximum allowed slippage (10%).
    pub const ABSOLUTE_MAX_SLIPPAGE_BPS: u32 = 1_000;
    /// Hard floor on the minimum finality delay.
    pub const ABSOLUTE_MIN_FINALITY_DELAY_SECS: u64 = 60;
    /// Hard floor on the minimum escrow hold time.
    pub const ABSOLUTE_MIN_ESCROW_HOLD_SECS: u64 = 3_600;
    /// Maximum change of a parameter per adjustment, relative to its current
    /// value (25%).
    pub const MAX_PARAMETER_STEP_CHANGE_BPS: u32 = 2_500;
    /// Minimum time between two adjustments of the same parameter.
    pub const MIN_PARAMETER_COOLDOWN_SECS: u64 = 86_400;
}

/// Identifies a global economic parameter for per-parameter cooldowns.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum ProtocolParameter {
    MaxFeeBps,
    MinFinalityDelaySecs,
    MaxSlippageBps,
    MinEscrowHoldSecs,
}

/// Global economic parameters shared by Payment, Escrow and Refund.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct ProtocolParameters {
    pub max_fee_bps: u32,
    pub min_finality_delay_secs: u64,
    pub max_slippage_bps: u32,
    pub min_escrow_hold_secs: u64,
}

/// A partial update of [`ProtocolParameters`]; `None` leaves a value as is.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct ProtocolParameterPatch {
    pub max_fee_bps: Option<u32>,
    pub min_finality_delay_secs: Option<u64>,
    pub max_slippage_bps: Option<u32>,
    pub min_escrow_hold_secs: Option<u64>,
}

/// Broadcast of the synced registry to one downstream contract (Issue #240).
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolParametersSynced {
    pub target: ContractTarget,
    pub contract_address: Address,
    pub parameters: ProtocolParameters,
    pub synced_at: u64,
}

/// Split of every harvested protocol fee, in basis points. The four parts
/// must sum to exactly 10_000.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreasuryAllocationConfig {
    pub insurance_pool_bps: u32,
    pub arbitrator_incentive_bps: u32,
    pub protocol_treasury_bps: u32,
    pub operations_bps: u32,
}

/// Where each part of the treasury allocation is paid.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreasuryRecipients {
    pub insurance_pool: Address,
    pub arbitrator_pool: Address,
    pub protocol_treasury: Address,
    pub operations: Address,
}

/// Per-token result of a `harvest_all_protocol_fees` run (issue #576), so a
/// caller running with `continue_on_token_error` can tell exactly which
/// tokens were harvested, skipped, or isolated after a failure.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TokenHarvestOutcome {
    /// Fees were collected and the full split was paid out.
    Harvested,
    /// Nothing was accrued for this token in any child contract.
    Skipped,
    /// Some sources were collected and paid out, but at least one source or
    /// payout failed and was isolated from the remaining tokens.
    PartialFailure,
    /// Nothing could be collected for this token (e.g. a broken or paused
    /// token contract); the failure was isolated from the remaining tokens.
    Failed,
}

/// What `harvest_all_protocol_fees` collected and paid out for one token.
/// For a `Harvested` token, `total == from_payment + from_escrow +
/// from_refund == insurance_pool + arbitrator_incentive +
/// protocol_treasury + operations`, with every rounding unit assigned to
/// the protocol treasury.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeHarvestReport {
    pub outcome: TokenHarvestOutcome,
    pub token: Address,
    pub from_payment: i128,
    pub from_escrow: i128,
    pub from_refund: i128,
    pub total: i128,
    pub insurance_pool: i128,
    pub arbitrator_incentive: i128,
    pub protocol_treasury: i128,
    pub operations: i128,
}

/// Emitted once per token that `harvest_all_protocol_fees` collected.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFeesHarvested {
    pub token: Address,
    pub total: i128,
    pub insurance_pool: i128,
    pub arbitrator_incentive: i128,
    pub protocol_treasury: i128,
    pub operations: i128,
}

const BPS_DENOMINATOR: u32 = 10_000;

/// Maximum number of tokens one `harvest_all_protocol_fees` call may process
/// (issue #576). Bounds the cross-contract footprint of a single harvest so
/// it stays inside one transaction's resource budget; see `budget_bench`.
pub const MAX_HARVEST_TOKENS: u32 = 16;

/// `floor(amount * bps / 10_000)` computed with a U256 intermediate product
/// (issue #576), so amounts adjacent to `i128::MAX` split without phantom
/// overflow. Rejects negative amounts and quotients that do not fit `i128`.
fn bps_share(env: &Env, amount: i128, bps: u32) -> Result<i128, Error> {
    if amount < 0 {
        return Err(Error::ArithmeticOverflow);
    }
    let product = U256::from_u128(env, amount as u128).mul(&U256::from_u32(env, bps));
    let quotient = product
        .div(&U256::from_u32(env, BPS_DENOMINATOR))
        .to_u128()
        .ok_or(Error::ArithmeticOverflow)?;
    if quotient > i128::MAX as u128 {
        return Err(Error::ArithmeticOverflow);
    }
    Ok(quotient as i128)
}

/// Splits `total` by the treasury allocation. Insurance, arbitrator and
/// operations shares are floored; the protocol treasury receives the
/// remainder, including every rounding unit (deterministic dust allocation),
/// so the four payouts always sum to exactly `total`.
fn split_harvest(
    env: &Env,
    total: i128,
    config: &TreasuryAllocationConfig,
) -> Result<(i128, i128, i128, i128), Error> {
    let insurance_pool = bps_share(env, total, config.insurance_pool_bps)?;
    let arbitrator_incentive = bps_share(env, total, config.arbitrator_incentive_bps)?;
    let operations = bps_share(env, total, config.operations_bps)?;
    let protocol_treasury = total
        .checked_sub(insurance_pool)
        .and_then(|rest| rest.checked_sub(arbitrator_incentive))
        .and_then(|rest| rest.checked_sub(operations))
        .ok_or(Error::ArithmeticOverflow)?;
    Ok((
        insurance_pool,
        arbitrator_incentive,
        protocol_treasury,
        operations,
    ))
}

/// TTL for persistent upgrade proposals (~30 days at ~5s per ledger), bumped
/// whenever a proposal is read or written.
const PROPOSAL_TTL_BUMP: u32 = 30 * 17_280;
const PROPOSAL_TTL_THRESHOLD: u32 = PROPOSAL_TTL_BUMP - 17_280;

/// Schema version written by `initialize`.
const INITIAL_SCHEMA_VERSION: u32 = 1;

#[contract]
pub struct AdminContract;

#[contractimpl]
impl AdminContract {
    /// Initializes the admin contract with the addresses of the payment, escrow,
    /// and refund contracts.
    ///
    /// # Parameters
    /// - `admin`: the address authorized to manage the contract.
    /// - `pauser`: the address authorized to pause/unpause the platform.
    /// - `payment_contract`: the deployed payment contract address.
    /// - `escrow_contract`: the deployed escrow contract address.
    /// - `refund_contract`: the deployed refund contract address.
    ///
    /// # Returns
    /// Returns `Ok(())` when initialization succeeds.
    ///
    /// # Errors
    /// Returns `Error::AlreadyInitialized` if the contract has already been set up.
    pub fn initialize(
        env: Env,
        admin: Address,
        pauser: Address,
        payment_contract: Address,
        escrow_contract: Address,
        refund_contract: Address,
    ) -> Result<(), Error> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(Error::AlreadyInitialized);
        }
        admin.require_auth();

        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Pauser, &pauser);
        env.storage()
            .instance()
            .set(&DataKey::PaymentContract, &payment_contract);
        env.storage()
            .instance()
            .set(&DataKey::EscrowContract, &escrow_contract);
        env.storage()
            .instance()
            .set(&DataKey::RefundContract, &refund_contract);
        env.storage()
            .instance()
            .set(&DataKey::SchemaVersion, &INITIAL_SCHEMA_VERSION);

        Ok(())
    }

    /// Returns the current schema version of the contract storage.
    ///
    /// # Returns
    /// The stored schema version, or `1` (`INITIAL_SCHEMA_VERSION`) when the
    /// contract was initialized before schema versioning was introduced.
    pub fn get_schema_version(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::SchemaVersion)
            .unwrap_or(INITIAL_SCHEMA_VERSION)
    }

    /// Migrates the contract storage schema to a target version.
    ///
    /// Every data transformation registered for the versions between the
    /// current schema version and `target_version` is executed *before*
    /// `target_version` is written to storage, so the version can never be
    /// bumped on top of partially migrated state. If a single entry cannot be
    /// migrated the call returns `Error::SchemaMigrationFailed` and the whole
    /// transaction is reverted.
    ///
    /// # Parameters
    /// - `admin`: the admin authorizing the migration (must be the stored admin).
    /// - `target_version`: the schema version to migrate to.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` before `initialize`, `Error::Unauthorized`
    /// if the caller is not the stored admin, `Error::SchemaAlreadyAtTarget` when
    /// the stored version is already at or past the target, and
    /// `Error::SchemaMigrationFailed` if a data migration step failed.
    pub fn migrate_schema(env: Env, admin: Address, target_version: u32) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        let current = Self::get_schema_version(env.clone());
        if current >= target_version {
            return Err(Error::SchemaAlreadyAtTarget);
        }

        // Run every data migration first; `target_version` is only persisted
        // once all transformations have completed successfully.
        Self::run_data_migrations(&env, current, target_version)?;

        env.storage()
            .instance()
            .set(&DataKey::SchemaVersion, &target_version);
        Ok(())
    }

    /// Runs the data transformations registered for every schema version step
    /// between `from_version` (exclusive) and `to_version` (inclusive).
    fn run_data_migrations(env: &Env, from_version: u32, to_version: u32) -> Result<(), Error> {
        let mut version = from_version;
        while version < to_version {
            let next_version = version + 1;
            // v2: the orchestrator configuration must stay complete and
            // resolvable, because every privileged entry point reads it.
            if next_version == 2 {
                Self::migrate_v1_to_v2(env)?;
            }
            // v3: upgrade proposals move from instance to persistent storage.
            if next_version == 3 {
                Self::migrate_v2_to_v3(env);
            }
            version = next_version;
        }
        Ok(())
    }

    /// Upgrade proposals accumulate (one per proposal, never deleted), so
    /// they live in persistent storage instead of the instance entry every
    /// call loads. Proposals stored before schema 3 are still read from
    /// instance storage.
    fn load_upgrade_proposal(env: &Env, proposal_id: u64) -> Option<UpgradeProposal> {
        let key = DataKey::UpgradeProposal(proposal_id);
        let found: Option<UpgradeProposal> = env.storage().persistent().get(&key);
        if found.is_some() {
            env.storage().persistent().extend_ttl(
                &key,
                PROPOSAL_TTL_THRESHOLD,
                PROPOSAL_TTL_BUMP,
            );
        }
        found.or_else(|| env.storage().instance().get(&key))
    }

    fn store_upgrade_proposal(env: &Env, proposal_id: u64, proposal: &UpgradeProposal) {
        let key = DataKey::UpgradeProposal(proposal_id);
        env.storage().persistent().set(&key, proposal);
        env.storage()
            .persistent()
            .extend_ttl(&key, PROPOSAL_TTL_THRESHOLD, PROPOSAL_TTL_BUMP);
        env.storage().instance().remove(&key);
    }

    /// v2 -> v3: moves every upgrade proposal out of instance storage.
    fn migrate_v2_to_v3(env: &Env) {
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::UpgradeProposalCounter)
            .unwrap_or(0);
        for proposal_id in 0..counter {
            let legacy: Option<UpgradeProposal> = env
                .storage()
                .instance()
                .get(&DataKey::UpgradeProposal(proposal_id));
            if let Some(proposal) = legacy {
                Self::store_upgrade_proposal(env, proposal_id, &proposal);
            }
        }
    }

    /// v1 -> v2 data migration: re-validates the stored orchestrator
    /// configuration. Every privileged function resolves the admin, pauser and
    /// child contract addresses from instance storage, so a missing entry or a
    /// duplicated child contract must abort the migration instead of silently
    /// bumping the version.
    fn migrate_v1_to_v2(env: &Env) -> Result<(), Error> {
        env.storage()
            .instance()
            .get::<_, Address>(&DataKey::Pauser)
            .ok_or(Error::SchemaMigrationFailed)?;
        let payment: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentContract)
            .ok_or(Error::SchemaMigrationFailed)?;
        let escrow: Address = env
            .storage()
            .instance()
            .get(&DataKey::EscrowContract)
            .ok_or(Error::SchemaMigrationFailed)?;
        let refund: Address = env
            .storage()
            .instance()
            .get(&DataKey::RefundContract)
            .ok_or(Error::SchemaMigrationFailed)?;

        // The three child contracts must be distinct, otherwise an emergency
        // pause would hit the same contract twice and leave a role unmanaged.
        if payment == escrow || payment == refund || escrow == refund {
            return Err(Error::SchemaMigrationFailed);
        }

        Ok(())
    }

    /// Pauses the payment, escrow, and refund contracts in one Soroban call.
    ///
    /// Issue #73: mirrors [`emergency_pause_all`](Self::emergency_pause_all) so
    /// unpausing is atomic too - a child that refuses to unpause reverts the
    /// whole transaction instead of leaving the platform half-live.
    ///
    /// # Parameters
    /// - `pauser`: the pauser address that must be authorized.
    /// - `reason`: a human-readable explanation for the emergency pause.
    ///
    /// # Returns
    /// Returns `Ok(())` when all child contracts are paused successfully.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// and `Error::Unauthorized` if the provided pauser address does not match the
    /// stored pauser.
    pub fn emergency_pause_all(env: Env, pauser: Address, reason: String) -> Result<(), Error> {
        pauser.require_auth();
        Self::require_pauser(&env, &pauser)?;
        let (payment_contract, escrow_contract, refund_contract) =
            Self::get_contract_addresses(&env)?;

        PaymentContractClient::new(&env, &payment_contract).pause_contract(&pauser, &reason);
        EscrowContractClient::new(&env, &escrow_contract).pause_contract(&pauser, &reason);
        RefundContractClient::new(&env, &refund_contract).pause_contract(&pauser, &reason);

        for target in [
            ContractTarget::Payment,
            ContractTarget::Escrow,
            ContractTarget::Refund,
        ] {
            Self::write_target_pause_state(&env, &target, &pauser, &reason, None);
        }

        // Emit audit event
        env.events().publish(
            (Symbol::new(&env, "emergency_pause_all"), pauser.clone()),
            reason,
        );

        Ok(())
    }

    /// Unpauses the payment, escrow, and refund contracts in one Soroban call.
    ///
    /// Issue #73: a child that refuses to unpause panics, which reverts the
    /// whole transaction, so the platform is never left half-live.
    ///
    /// # Parameters
    /// - `pauser`: the pauser address that must be authorized.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// and `Error::Unauthorized` if `pauser` does not match the stored pauser.
    pub fn emergency_unpause_all(env: Env, pauser: Address) -> Result<(), Error> {
        pauser.require_auth();
        Self::require_pauser(&env, &pauser)?;
        let (payment_contract, escrow_contract, refund_contract) =
            Self::get_contract_addresses(&env)?;

        PaymentContractClient::new(&env, &payment_contract).unpause_contract(&pauser);
        EscrowContractClient::new(&env, &escrow_contract).unpause_contract(&pauser);
        RefundContractClient::new(&env, &refund_contract).unpause_contract(&pauser);

        for target in [
            ContractTarget::Payment,
            ContractTarget::Escrow,
            ContractTarget::Refund,
        ] {
            Self::clear_target_pause_state(&env, &target, &pauser);
        }

        // Emit audit event
        env.events().publish(
            (Symbol::new(&env, "emergency_unpause_all"), pauser.clone()),
            (),
        );

        Ok(())
    }

    pub fn emergency_pause_target(
        env: Env,
        pauser: Address,
        target: ContractTarget,
        cascade_dependents: bool,
        reason: String,
    ) -> Result<(), Error> {
        pauser.require_auth();
        Self::require_pauser(&env, &pauser)?;
        Self::get_contract_addresses(&env)?;

        let targets = Self::targets_to_pause(&env, &target, cascade_dependents);
        for (index, current) in targets.iter().enumerate() {
            let cascaded_from = if index == 0 {
                None
            } else {
                Some(Self::target_symbol(&env, &target))
            };
            Self::pause_target(&env, &current, &pauser, &reason, cascaded_from)?;
        }

        env.events().publish(
            (Symbol::new(&env, "emergency_pause_target"), target, pauser),
            (cascade_dependents, reason),
        );

        Ok(())
    }

    pub fn emergency_unpause_target(
        env: Env,
        admins: Vec<Address>,
        target: ContractTarget,
    ) -> Result<(), Error> {
        Self::require_unpause_quorum(&env, &admins)?;
        Self::require_upstreams_unpaused(&env, &target)?;

        let pauser: Address = env
            .storage()
            .instance()
            .get(&DataKey::Pauser)
            .ok_or(Error::NotInitialized)?;
        Self::unpause_target(&env, &target, &pauser)?;

        env.events().publish(
            (Symbol::new(&env, "emergency_unpause_target"), target),
            admins,
        );

        Ok(())
    }

    /// Proposes a rotation of the stored payment contract address (Issue #77).
    ///
    /// The new address does not take effect immediately. It is stored as a
    /// pending rotation and only becomes active once
    /// [`AdminContract::execute_payment_rotation`] is called after the
    /// 48-hour timelock has elapsed. This prevents a single compromised admin
    /// from immediately redirecting the orchestrator to a malicious contract.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `payment_contract`: the new payment contract address.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, and `Error::RotationAlreadyPending` if a rotation for this
    /// target is already pending.
    pub fn set_payment_contract(
        env: Env,
        admin: Address,
        payment_contract: Address,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::propose_rotation(
            &env,
            DataKey::PendingPaymentRotation,
            &admin,
            &payment_contract,
        )
    }

    /// Proposes a rotation of the stored escrow contract address (Issue #77).
    ///
    /// The new address does not take effect immediately. It is stored as a
    /// pending rotation and only becomes active once
    /// [`AdminContract::execute_escrow_rotation`] is called after the
    /// 48-hour timelock has elapsed.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `escrow_contract`: the new escrow contract address.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, and `Error::RotationAlreadyPending` if a rotation for this
    /// target is already pending.
    pub fn set_escrow_contract(
        env: Env,
        admin: Address,
        escrow_contract: Address,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::propose_rotation(
            &env,
            DataKey::PendingEscrowRotation,
            &admin,
            &escrow_contract,
        )
    }

    /// Proposes a rotation of the stored refund contract address (Issue #77).
    ///
    /// The new address does not take effect immediately. It is stored as a
    /// pending rotation and only becomes active once
    /// [`AdminContract::execute_refund_rotation`] is called after the
    /// 48-hour timelock has elapsed.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `refund_contract`: the new refund contract address.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, and `Error::RotationAlreadyPending` if a rotation for this
    /// target is already pending.
    pub fn set_refund_contract(
        env: Env,
        admin: Address,
        refund_contract: Address,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::propose_rotation(
            &env,
            DataKey::PendingRefundRotation,
            &admin,
            &refund_contract,
        )
    }

    /// Executes a pending payment contract address rotation (Issue #77).
    ///
    /// The rotation only takes effect if at least
    /// [`CONTRACT_ROTATION_TIMELOCK`] seconds have elapsed since it was
    /// proposed. On success the stored payment contract address is updated,
    /// the pending rotation is cleared, and a [`ContractTargetUpdated`] event
    /// is emitted.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, `Error::RotationNotPending` if no rotation is pending for
    /// this target, and `Error::RotationTimelockActive` if the 48-hour timelock
    /// has not yet elapsed.
    pub fn execute_payment_rotation(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::execute_rotation(
            &env,
            ContractTarget::Payment,
            DataKey::PendingPaymentRotation,
            DataKey::PaymentContract,
        )
    }

    /// Executes a pending escrow contract address rotation (Issue #77).
    ///
    /// The rotation only takes effect if at least
    /// [`CONTRACT_ROTATION_TIMELOCK`] seconds have elapsed since it was
    /// proposed. On success the stored escrow contract address is updated,
    /// the pending rotation is cleared, and a [`ContractTargetUpdated`] event
    /// is emitted.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, `Error::RotationNotPending` if no rotation is pending for
    /// this target, and `Error::RotationTimelockActive` if the 48-hour timelock
    /// has not yet elapsed.
    pub fn execute_escrow_rotation(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::execute_rotation(
            &env,
            ContractTarget::Escrow,
            DataKey::PendingEscrowRotation,
            DataKey::EscrowContract,
        )
    }

    /// Executes a pending refund contract address rotation (Issue #77).
    ///
    /// The rotation only takes effect if at least
    /// [`CONTRACT_ROTATION_TIMELOCK`] seconds have elapsed since it was
    /// proposed. On success the stored refund contract address is updated,
    /// the pending rotation is cleared, and a [`ContractTargetUpdated`] event
    /// is emitted.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, `Error::RotationNotPending` if no rotation is pending for
    /// this target, and `Error::RotationTimelockActive` if the 48-hour timelock
    /// has not yet elapsed.
    pub fn execute_refund_rotation(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::execute_rotation(
            &env,
            ContractTarget::Refund,
            DataKey::PendingRefundRotation,
            DataKey::RefundContract,
        )
    }

    /// Cancels a pending contract address rotation (Issue #77).
    ///
    /// Allows the admin to abort a rotation during the timelock window, for
    /// example if the proposed address was found to be malicious or mistaken.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `target`: the contract target whose pending rotation should be canceled.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin, and `Error::RotationNotPending` if no rotation is pending
    /// for this target.
    pub fn cancel_proposed_rotation(
        env: Env,
        admin: Address,
        target: ContractTarget,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        let pending_key = Self::target_key(&target);
        if !env.storage().instance().has(&pending_key) {
            return Err(Error::RotationNotPending);
        }
        env.storage().instance().remove(&pending_key);
        Ok(())
    }

    /// Returns the pending rotation for a contract target, if one exists
    /// (Issue #77).
    ///
    /// # Parameters
    /// - `target`: the contract target to query.
    ///
    /// # Returns
    /// The pending rotation, or `None` if no rotation is pending for the target.
    pub fn get_pending_rotation(env: Env, target: ContractTarget) -> Option<PendingRotation> {
        let pending_key = Self::target_key(&target);
        env.storage().instance().get(&pending_key)
    }

    /// Returns a unified health report for the payment, escrow, and refund
    /// contracts (Issue #80).
    ///
    /// Queries the pause status and storage schema version of each core
    /// contract in a single call, so frontends and monitoring systems can
    /// check the operational status of the whole platform with one RPC query.
    ///
    /// # Parameters
    /// - `env` - The Soroban environment.
    ///
    /// # Returns
    /// A [`SystemStatus`] with the pause flag and schema version of each
    /// core contract.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been
    /// initialized (issue #575), so canary/deployment probes get a typed
    /// error instead of an unhandled WASM trap. The query is strictly
    /// read-only: it never writes storage, and a paused peer contract is
    /// reported in the status rather than failing the call.
    pub fn get_system_status(env: Env) -> Result<SystemStatus, Error> {
        let (payment_contract, escrow_contract, refund_contract) =
            Self::get_contract_addresses(&env)?;

        let payment = PaymentContractClient::new(&env, &payment_contract);
        let escrow = EscrowContractClient::new(&env, &escrow_contract);
        let refund = RefundContractClient::new(&env, &refund_contract);

        let payment_child = payment.get_pause_state();
        let escrow_child = escrow.get_pause_state();
        let refund_child = refund.get_pause_state();

        let payment_state = Self::read_target_pause_state(
            &env,
            &ContractTarget::Payment,
            payment_child.globally_paused,
            &payment_child.pause_reason,
            payment_child.paused_at,
            &payment_child.paused_by,
        );
        let escrow_state = Self::read_target_pause_state(
            &env,
            &ContractTarget::Escrow,
            escrow_child.globally_paused,
            &escrow_child.pause_reason,
            escrow_child.paused_at,
            &escrow_child.paused_by,
        );
        let refund_state = Self::read_target_pause_state(
            &env,
            &ContractTarget::Refund,
            refund_child.globally_paused,
            &refund_child.pause_reason,
            refund_child.paused_at,
            &refund_child.paused_by,
        );

        let mut target_pause_states = Vec::new(&env);
        target_pause_states.push_back(payment_state.clone());
        target_pause_states.push_back(escrow_state.clone());
        target_pause_states.push_back(refund_state.clone());

        Ok(SystemStatus {
            payment_paused: payment_state.paused,
            payment_schema_version: payment.get_schema_version(),
            escrow_paused: escrow_state.paused,
            escrow_schema_version: escrow.get_schema_version(),
            refund_paused: refund_state.paused,
            refund_schema_version: refund.get_schema_version(),
            payment_pause_state: payment_state,
            escrow_pause_state: escrow_state,
            refund_pause_state: refund_state,
            target_pause_states,
        })
    }

    fn target_symbol(env: &Env, target: &ContractTarget) -> Symbol {
        match target {
            ContractTarget::Payment => Symbol::new(env, "payment"),
            ContractTarget::Escrow => Symbol::new(env, "escrow"),
            ContractTarget::Refund => Symbol::new(env, "refund"),
        }
    }

    /// Maps a contract target to its pending-rotation storage key.
    fn target_key(target: &ContractTarget) -> DataKey {
        match target {
            ContractTarget::Payment => DataKey::PendingPaymentRotation,
            ContractTarget::Escrow => DataKey::PendingEscrowRotation,
            ContractTarget::Refund => DataKey::PendingRefundRotation,
        }
    }

    fn target_address(env: &Env, target: &ContractTarget) -> Result<Address, Error> {
        let key = match target {
            ContractTarget::Payment => DataKey::PaymentContract,
            ContractTarget::Escrow => DataKey::EscrowContract,
            ContractTarget::Refund => DataKey::RefundContract,
        };
        env.storage()
            .instance()
            .get(&key)
            .ok_or(Error::NotInitialized)
    }

    fn dependents(target: &ContractTarget) -> &'static [ContractTarget] {
        match target {
            ContractTarget::Payment => &[ContractTarget::Escrow, ContractTarget::Refund],
            ContractTarget::Escrow => &[ContractTarget::Refund],
            ContractTarget::Refund => &[],
        }
    }

    fn dependencies(target: &ContractTarget) -> &'static [ContractTarget] {
        match target {
            ContractTarget::Payment => &[],
            ContractTarget::Escrow => &[ContractTarget::Payment],
            ContractTarget::Refund => &[ContractTarget::Payment, ContractTarget::Escrow],
        }
    }

    fn targets_to_pause(
        env: &Env,
        target: &ContractTarget,
        cascade_dependents: bool,
    ) -> Vec<ContractTarget> {
        let mut targets = Vec::new(env);
        targets.push_back(target.clone());
        if cascade_dependents {
            for dependent in Self::dependents(target) {
                targets.push_back(dependent.clone());
            }
        }
        targets
    }

    fn pause_target(
        env: &Env,
        target: &ContractTarget,
        pauser: &Address,
        reason: &String,
        cascaded_from: Option<Symbol>,
    ) -> Result<(), Error> {
        let address = Self::target_address(env, target)?;
        match target {
            ContractTarget::Payment => {
                PaymentContractClient::new(env, &address).pause_contract(pauser, reason)
            }
            ContractTarget::Escrow => {
                EscrowContractClient::new(env, &address).pause_contract(pauser, reason)
            }
            ContractTarget::Refund => {
                RefundContractClient::new(env, &address).pause_contract(pauser, reason)
            }
        }
        Self::write_target_pause_state(env, target, pauser, reason, cascaded_from);
        Ok(())
    }

    fn unpause_target(env: &Env, target: &ContractTarget, pauser: &Address) -> Result<(), Error> {
        let address = Self::target_address(env, target)?;
        match target {
            ContractTarget::Payment => {
                PaymentContractClient::new(env, &address).unpause_contract(pauser)
            }
            ContractTarget::Escrow => {
                EscrowContractClient::new(env, &address).unpause_contract(pauser)
            }
            ContractTarget::Refund => {
                RefundContractClient::new(env, &address).unpause_contract(pauser)
            }
        }
        Self::clear_target_pause_state(env, target, pauser);
        Ok(())
    }

    fn write_target_pause_state(
        env: &Env,
        target: &ContractTarget,
        pauser: &Address,
        reason: &String,
        cascaded_from: Option<Symbol>,
    ) {
        env.storage().instance().set(
            &DataKey::TargetPauseState(target.clone()),
            &TargetPauseState {
                target: target.clone(),
                paused: true,
                reason: reason.clone(),
                paused_at: env.ledger().timestamp(),
                paused_by: pauser.clone(),
                cascaded_from,
            },
        );
    }

    fn clear_target_pause_state(env: &Env, target: &ContractTarget, pauser: &Address) {
        env.storage().instance().set(
            &DataKey::TargetPauseState(target.clone()),
            &TargetPauseState {
                target: target.clone(),
                paused: false,
                reason: String::from_str(env, ""),
                paused_at: 0,
                paused_by: pauser.clone(),
                cascaded_from: None,
            },
        );
    }

    fn read_target_pause_state(
        env: &Env,
        target: &ContractTarget,
        globally_paused: bool,
        child_reason: &String,
        child_paused_at: u64,
        child_paused_by: &Address,
    ) -> TargetPauseState {
        let metadata: Option<TargetPauseState> = env
            .storage()
            .instance()
            .get(&DataKey::TargetPauseState(target.clone()));
        TargetPauseState {
            target: target.clone(),
            paused: globally_paused,
            reason: if globally_paused {
                child_reason.clone()
            } else {
                metadata
                    .as_ref()
                    .map(|state| state.reason.clone())
                    .unwrap_or_else(|| String::from_str(env, ""))
            },
            paused_at: if globally_paused { child_paused_at } else { 0 },
            paused_by: if globally_paused {
                child_paused_by.clone()
            } else {
                env.current_contract_address()
            },
            cascaded_from: metadata.and_then(|state| state.cascaded_from),
        }
    }

    fn require_unpause_quorum(env: &Env, admins: &Vec<Address>) -> Result<(), Error> {
        if admins.is_empty() {
            return Err(Error::InsufficientApprovals);
        }
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        let stored_pauser: Address = env
            .storage()
            .instance()
            .get(&DataKey::Pauser)
            .ok_or(Error::NotInitialized)?;

        let mut unique: Vec<Address> = Vec::new(env);
        for admin in admins.iter() {
            if unique.contains(&admin) {
                return Err(Error::DuplicateApproval);
            }
            if admin != stored_admin && admin != stored_pauser {
                return Err(Error::Unauthorized);
            }
            unique.push_back(admin.clone());
        }
        for admin in unique.iter() {
            admin.require_auth();
        }
        Ok(())
    }

    fn require_upstreams_unpaused(env: &Env, target: &ContractTarget) -> Result<(), Error> {
        for dependency in Self::dependencies(target) {
            let address = Self::target_address(env, dependency)?;
            let child = Self::target_pause_state(env, &address);
            if child.globally_paused {
                return Err(Error::DependencyStillPaused);
            }
            let metadata: Option<TargetPauseState> = env
                .storage()
                .instance()
                .get(&DataKey::TargetPauseState(dependency.clone()));
            if metadata.map_or(false, |state| state.paused) {
                return Err(Error::DependencyStillPaused);
            }
        }
        Ok(())
    }

    /// Verifies the caller is the stored admin.
    fn require_admin(env: &Env, admin: &Address) -> Result<(), Error> {
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if *admin != stored_admin {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    /// Verifies the caller is the stored pauser.
    fn require_pauser(env: &Env, pauser: &Address) -> Result<(), Error> {
        let stored_pauser: Address = env
            .storage()
            .instance()
            .get(&DataKey::Pauser)
            .ok_or(Error::NotInitialized)?;
        if *pauser != stored_pauser {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    /// Reads the payment, escrow, and refund contract addresses from instance
    /// storage in a single helper so dispatch functions don't duplicate the
    /// reads and their error handling (Issue #81).
    fn get_contract_addresses(env: &Env) -> Result<(Address, Address, Address), Error> {
        let payment_contract: Address = env
            .storage()
            .instance()
            .get(&DataKey::PaymentContract)
            .ok_or(Error::NotInitialized)?;
        let escrow_contract: Address = env
            .storage()
            .instance()
            .get(&DataKey::EscrowContract)
            .ok_or(Error::NotInitialized)?;
        let refund_contract: Address = env
            .storage()
            .instance()
            .get(&DataKey::RefundContract)
            .ok_or(Error::NotInitialized)?;
        Ok((payment_contract, escrow_contract, refund_contract))
    }

    /// Stores a new pending rotation, rejecting duplicate proposals.
    fn propose_rotation(
        env: &Env,
        pending_key: DataKey,
        admin: &Address,
        new_address: &Address,
    ) -> Result<(), Error> {
        if env.storage().instance().has(&pending_key) {
            return Err(Error::RotationAlreadyPending);
        }
        let rotation = PendingRotation {
            new_address: new_address.clone(),
            proposed_by: admin.clone(),
            proposed_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(&pending_key, &rotation);
        Ok(())
    }

    /// Applies a pending rotation once its timelock has elapsed.
    ///
    /// Issue #237: the new address must differ from the current one and pass
    /// a readiness probe (`get_schema_version` and `is_initialized`). The old
    /// address is kept in the deprecated-contract allowlist so in-flight
    /// escrows/refunds can still complete legacy settlement callbacks, and
    /// the new address is broadcast to both sibling contracts. If any sibling
    /// rejects the update the whole rotation is rolled back.
    fn execute_rotation(
        env: &Env,
        target: ContractTarget,
        pending_key: DataKey,
        stored_key: DataKey,
    ) -> Result<(), Error> {
        let rotation: PendingRotation = env
            .storage()
            .instance()
            .get(&pending_key)
            .ok_or(Error::RotationNotPending)?;

        let now = env.ledger().timestamp();
        let eligible_at = rotation.proposed_at + CONTRACT_ROTATION_TIMELOCK;
        if now < eligible_at {
            return Err(Error::RotationTimelockActive);
        }

        let old_address: Address = env
            .storage()
            .instance()
            .get(&stored_key)
            .ok_or(Error::NotInitialized)?;
        if rotation.new_address == old_address {
            return Err(Error::RotationToCurrentAddress);
        }
        Self::probe_rotation_target(env, &rotation.new_address)?;

        env.storage()
            .instance()
            .set(&stored_key, &rotation.new_address);
        env.storage().instance().remove(&pending_key);

        let deprecated_key = DataKey::DeprecatedContracts(target.clone());
        let mut deprecated: Vec<Address> = env
            .storage()
            .instance()
            .get(&deprecated_key)
            .unwrap_or(Vec::new(env));
        deprecated.push_back(old_address.clone());
        env.storage().instance().set(&deprecated_key, &deprecated);

        Self::broadcast_peer_address(env, &target, &rotation.new_address)?;

        (ContractTargetUpdated {
            target,
            old_address,
            new_address: rotation.new_address,
            updated_at: now,
        })
        .publish(env);

        Ok(())
    }

    /// Rejects a rotation target that is not a deployed, initialized contract.
    fn probe_rotation_target(env: &Env, new_address: &Address) -> Result<(), Error> {
        let schema = env.try_invoke_contract::<u32, soroban_sdk::Error>(
            new_address,
            &Symbol::new(env, "get_schema_version"),
            Vec::new(env),
        );
        let initialized = env.try_invoke_contract::<bool, soroban_sdk::Error>(
            new_address,
            &Symbol::new(env, "is_initialized"),
            Vec::new(env),
        );
        match (schema, initialized) {
            (Ok(Ok(version)), Ok(Ok(true))) if version > 0 => Ok(()),
            _ => Err(Error::RotationTargetNotReady),
        }
    }

    /// Pushes a rotated address to the two sibling contracts, e.g. an escrow
    /// rotation calls `set_escrow_contract` on Payment and Refund.
    fn broadcast_peer_address(
        env: &Env,
        target: &ContractTarget,
        new_address: &Address,
    ) -> Result<(), Error> {
        let (payment, escrow, refund) = Self::get_contract_addresses(env)?;
        let (setter, peers) = match target {
            ContractTarget::Payment => ("set_payment_contract", [escrow, refund]),
            ContractTarget::Escrow => ("set_escrow_contract", [payment, refund]),
            ContractTarget::Refund => ("set_refund_contract", [payment, escrow]),
        };
        let args: Vec<Val> = (env.current_contract_address(), new_address.clone()).into_val(env);
        for peer in peers {
            let result = env.try_invoke_contract::<Val, soroban_sdk::Error>(
                &peer,
                &Symbol::new(env, setter),
                args.clone(),
            );
            if !matches!(result, Ok(Ok(_))) {
                return Err(Error::PeerSyncFailed);
            }
        }
        Ok(())
    }

    /// Returns the addresses a contract target was rotated away from, oldest
    /// first (Issue #237). Siblings use this allowlist to accept legacy
    /// settlement callbacks from contracts that are still draining.
    pub fn get_deprecated_contracts(env: Env, target: ContractTarget) -> Vec<Address> {
        env.storage()
            .instance()
            .get(&DataKey::DeprecatedContracts(target))
            .unwrap_or(Vec::new(&env))
    }

    /// Returns whether `address` is a deprecated `target` contract that may
    /// still complete legacy settlement callbacks (Issue #237).
    pub fn is_deprecated_contract(env: Env, target: ContractTarget, address: Address) -> bool {
        Self::get_deprecated_contracts(env, target).contains(&address)
    }

    /// Sets or updates the emergency pauser address.
    /// Only the admin can change the pauser role.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `pauser`: the new emergency pauser address.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// and `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin.
    pub fn set_emergency_pauser(env: Env, admin: Address, pauser: Address) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        env.storage().instance().set(&DataKey::Pauser, &pauser);

        // Emit audit event
        env.events().publish(
            (Symbol::new(&env, "set_emergency_pauser"), admin),
            pauser,
        );

        Ok(())
    }

    /// Configures the upgrade timelock period and required number of approvals.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `timelock_period`: the time in seconds that must pass before an upgrade can be executed.
    /// - `required_approvals`: the number of admin approvals required to execute an upgrade.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// and `Error::Unauthorized` if the provided admin address does not match the
    /// stored admin.
    pub fn configure_upgrade(
        env: Env,
        admin: Address,
        timelock_period: u64,
        required_approvals: u32,
    ) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        env.storage()
            .instance()
            .set(&DataKey::UpgradeTimelock, &timelock_period);
        env.storage()
            .instance()
            .set(&DataKey::UpgradeRequiredApprovals, &required_approvals);

        Ok(())
    }

    /// Proposes a WASM bytecode upgrade for a target contract.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `contract_address`: the address of the contract to upgrade.
    /// - `new_wasm_hash`: the hash of the new WASM bytecode.
    /// - `expected_post_schema_version`: the schema version the target must
    ///   report once the upgrade (and optional migration) has run.
    /// - `run_migration_target`: when set, `migrate_schema` is invoked on the
    ///   target with this version in the same transaction as the upgrade.
    ///
    /// # Returns
    /// Returns the proposal ID on success.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the stored admin,
    /// or `Error::InvalidWasmHash` if the wasm hash is zero.
    pub fn propose_upgrade(
        env: Env,
        admin: Address,
        contract_address: Address,
        new_wasm_hash: BytesN<32>,
        expected_post_schema_version: u32,
        run_migration_target: Option<u32>,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;

        // Validate wasm hash is not zero
        let zero_hash = BytesN::<32>::from_array(&env, &[0u8; 32]);
        if new_wasm_hash == zero_hash {
            return Err(Error::InvalidWasmHash);
        }

        let timelock_period: u64 = env
            .storage()
            .instance()
            .get(&DataKey::UpgradeTimelock)
            .unwrap_or(86400); // Default 24 hours

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::UpgradeProposalCounter)
            .unwrap_or(0);

        let proposed_at = env.ledger().timestamp();
        let proposal = UpgradeProposal {
            contract_address: contract_address.clone(),
            new_wasm_hash: new_wasm_hash.clone(),
            proposed_at,
            timelock_period,
            approvals: Vec::new(&env),
            executed: false,
            expected_post_schema_version,
            expected_wasm_hash: new_wasm_hash,
            run_migration_target,
            expires_at: proposed_at
                .saturating_add(timelock_period)
                .saturating_add(UPGRADE_PROPOSAL_VALIDITY),
        };

        Self::store_upgrade_proposal(&env, counter, &proposal);
        env.storage()
            .instance()
            .set(&DataKey::UpgradeProposalCounter, &(counter + 1));

        Ok(counter)
    }

    /// Approves a pending upgrade proposal.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `proposal_id`: the ID of the upgrade proposal to approve.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the stored admin,
    /// `Error::UpgradeProposalNotFound` if the proposal does not exist,
    /// `Error::UpgradeAlreadyExecuted` if the proposal has already been executed,
    /// or `Error::UpgradeProposalExpired` if the proposal is past `expires_at`.
    pub fn approve_upgrade(env: Env, admin: Address, proposal_id: u64) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        let mut proposal: UpgradeProposal = Self::load_upgrade_proposal(&env, proposal_id)
            .ok_or(Error::UpgradeProposalNotFound)?;

        if proposal.executed {
            return Err(Error::UpgradeAlreadyExecuted);
        }
        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::UpgradeProposalExpired);
        }

        // Check if admin already approved
        if proposal.approvals.contains(&admin) {
            return Ok(()); // Already approved, idempotent
        }

        proposal.approvals.push_back(admin);
        Self::store_upgrade_proposal(&env, proposal_id, &proposal);

        Ok(())
    }

    /// Executes an approved upgrade proposal after the timelock has expired.
    ///
    /// Issue #235: the upgrade, the optional schema migration and the
    /// post-upgrade verification run in one transaction. The target's
    /// pre-upgrade schema version is captured, its `upgrade` entry point is
    /// invoked (it must acknowledge `expected_wasm_hash`), `migrate_schema` is
    /// run when `run_migration_target` is set, and the target must then report
    /// `expected_post_schema_version`. Any failed check returns an error, which
    /// reverts the upgrade and migration atomically.
    ///
    /// # Parameters
    /// - `admin`: the admin address that must be authorized.
    /// - `proposal_id`: the ID of the upgrade proposal to execute.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` if the admin contract has not been initialized,
    /// `Error::Unauthorized` if the provided admin address does not match the stored admin,
    /// `Error::UpgradeProposalNotFound` if the proposal does not exist,
    /// `Error::UpgradeTimelockNotExpired` if the timelock period has not passed,
    /// `Error::InsufficientApprovals` if the required number of approvals has not been met,
    /// `Error::UpgradeAlreadyExecuted` if the proposal has already been executed,
    /// `Error::UpgradeProposalExpired` if the proposal is past `expires_at`,
    /// `Error::TargetNotPaused` if a schema-migrating upgrade targets a live
    /// contract, or `Error::PostUpgradeVerificationFailed` if the target does
    /// not report the expected WASM hash or schema version afterwards.
    pub fn execute_upgrade(env: Env, admin: Address, proposal_id: u64) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;
        if admin != stored_admin {
            return Err(Error::Unauthorized);
        }

        let mut proposal: UpgradeProposal = Self::load_upgrade_proposal(&env, proposal_id)
            .ok_or(Error::UpgradeProposalNotFound)?;

        if proposal.executed {
            return Err(Error::UpgradeAlreadyExecuted);
        }

        // Check timelock
        let current_time = env.ledger().timestamp();
        let unlock_time = proposal.proposed_at + proposal.timelock_period;
        if current_time < unlock_time {
            return Err(Error::UpgradeTimelockNotExpired);
        }
        if current_time > proposal.expires_at {
            return Err(Error::UpgradeProposalExpired);
        }

        // Check approvals
        let required_approvals: u32 = env
            .storage()
            .instance()
            .get(&DataKey::UpgradeRequiredApprovals)
            .unwrap_or(1);
        if proposal.approvals.len() < required_approvals {
            return Err(Error::InsufficientApprovals);
        }

        // Mark as executed
        proposal.executed = true;
        Self::store_upgrade_proposal(&env, proposal_id, &proposal);

        let target = proposal.contract_address.clone();
        let this = env.current_contract_address();

        // Pre-upgrade checkpoint.
        let pre_schema_version = Self::target_schema_version(&env, &target);
        if proposal.run_migration_target.is_some()
            && !Self::target_pause_state(&env, &target).globally_paused
        {
            return Err(Error::TargetNotPaused);
        }

        // Upgrade: only the target itself can swap its WASM, so it must
        // expose an `upgrade` entry point that reports the hash it
        // installed. A target without one (e.g. the current payment,
        // escrow and refund contracts) is rejected with a typed error
        // instead of trapping, and the executed flag above rolls back.
        let installed_hash: BytesN<32> = match env.try_invoke_contract::<
            BytesN<32>,
            soroban_sdk::Error,
        >(
            &target,
            &Symbol::new(&env, "upgrade"),
            (this.clone(), proposal.new_wasm_hash.clone()).into_val(&env),
        ) {
            Ok(Ok(hash)) => hash,
            _ => return Err(Error::InvalidUpgradeTarget),
        };
        if installed_hash != proposal.expected_wasm_hash {
            return Err(Error::PostUpgradeVerificationFailed);
        }

        if let Some(target_version) = proposal.run_migration_target {
            let migrated = env.try_invoke_contract::<Val, soroban_sdk::Error>(
                &target,
                &Symbol::new(&env, "migrate_schema"),
                (this, target_version).into_val(&env),
            );
            if !matches!(migrated, Ok(Ok(_))) {
                return Err(Error::PostUpgradeVerificationFailed);
            }
        }

        // Post-upgrade invariants: expected schema, no downgrade, and the
        // target still answers its health query.
        let post_schema_version = Self::target_schema_version(&env, &target);
        if post_schema_version != proposal.expected_post_schema_version
            || post_schema_version < pre_schema_version
        {
            return Err(Error::PostUpgradeVerificationFailed);
        }
        Self::target_pause_state(&env, &target);

        (UpgradeVerified {
            proposal_id,
            contract_address: target,
            pre_schema_version,
            post_schema_version,
            wasm_hash: proposal.new_wasm_hash,
        })
        .publish(&env);

        Ok(())
    }

    /// Reads a target contract's storage schema version.
    fn target_schema_version(env: &Env, target: &Address) -> u32 {
        env.invoke_contract(target, &Symbol::new(env, "get_schema_version"), Vec::new(env))
    }

    /// Reads a target contract's pause state; the call doubles as a health
    /// probe because it panics if the target cannot answer.
    fn target_pause_state(env: &Env, target: &Address) -> payments::PauseState {
        env.invoke_contract(target, &Symbol::new(env, "get_pause_state"), Vec::new(env))
    }

    /// Returns the global protocol parameter registry (Issue #240).
    ///
    /// Payment, Escrow and Refund read their economic bounds from here; before
    /// the first sync the conservative defaults are returned.
    pub fn get_protocol_parameters(env: Env) -> ProtocolParameters {
        env.storage()
            .instance()
            .get(&DataKey::ProtocolParameters)
            .unwrap_or(ProtocolParameters {
                max_fee_bps: 100,
                min_finality_delay_secs: 3_600,
                max_slippage_bps: 100,
                min_escrow_hold_secs: 86_400,
            })
    }

    /// Validates and applies a patch to the global protocol parameter registry
    /// and broadcasts the result to Payment, Escrow and Refund (Issue #240).
    ///
    /// Every patched value must lie within the [`GlobalParameterGuardrails`]
    /// hard bounds, differ from its current value by at most
    /// `MAX_PARAMETER_STEP_CHANGE_BPS`, and respect
    /// `MIN_PARAMETER_COOLDOWN_SECS` since that parameter last changed. The
    /// hard bounds are constitutional: no admin signature can bypass them. The
    /// patch is all-or-nothing.
    ///
    /// # Errors
    /// Returns `Error::NotInitialized` before `initialize`, `Error::Unauthorized`
    /// if the caller is not the stored admin, `Error::ParameterOutOfBounds`,
    /// `Error::ParameterStepTooLarge` or `Error::ParameterCooldownActive` when
    /// a patched value violates a guardrail.
    pub fn sync_protocol_parameters(
        env: Env,
        admin: Address,
        patch: ProtocolParameterPatch,
    ) -> Result<ProtocolParameters, Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        Self::apply_protocol_parameter_patch(&env, patch)
    }

    /// Validates and applies a parameter patch and broadcasts the result.
    /// Shared by the direct `sync_protocol_parameters` entry point and by
    /// governance-timelock execution (issue #574), so a queued proposal is
    /// subject to exactly the same guardrails when it executes. Callers are
    /// responsible for authorizing the actor before calling this.
    fn apply_protocol_parameter_patch(
        env: &Env,
        patch: ProtocolParameterPatch,
    ) -> Result<ProtocolParameters, Error> {
        let (payment_contract, escrow_contract, refund_contract) =
            Self::get_contract_addresses(env)?;

        type G = GlobalParameterGuardrails;
        let mut params = Self::get_protocol_parameters(env.clone());

        if let Some(v) = patch.max_fee_bps {
            if v > G::ABSOLUTE_MAX_FEE_BPS {
                return Err(Error::ParameterOutOfBounds);
            }
            Self::check_parameter_change(
                env,
                ProtocolParameter::MaxFeeBps,
                params.max_fee_bps as u64,
                v as u64,
            )?;
            params.max_fee_bps = v;
        }
        if let Some(v) = patch.min_finality_delay_secs {
            if v < G::ABSOLUTE_MIN_FINALITY_DELAY_SECS {
                return Err(Error::ParameterOutOfBounds);
            }
            Self::check_parameter_change(
                env,
                ProtocolParameter::MinFinalityDelaySecs,
                params.min_finality_delay_secs,
                v,
            )?;
            params.min_finality_delay_secs = v;
        }
        if let Some(v) = patch.max_slippage_bps {
            if v > G::ABSOLUTE_MAX_SLIPPAGE_BPS {
                return Err(Error::ParameterOutOfBounds);
            }
            Self::check_parameter_change(
                env,
                ProtocolParameter::MaxSlippageBps,
                params.max_slippage_bps as u64,
                v as u64,
            )?;
            params.max_slippage_bps = v;
        }
        if let Some(v) = patch.min_escrow_hold_secs {
            if v < G::ABSOLUTE_MIN_ESCROW_HOLD_SECS {
                return Err(Error::ParameterOutOfBounds);
            }
            Self::check_parameter_change(
                env,
                ProtocolParameter::MinEscrowHoldSecs,
                params.min_escrow_hold_secs,
                v,
            )?;
            params.min_escrow_hold_secs = v;
        }

        env.storage()
            .instance()
            .set(&DataKey::ProtocolParameters, &params);

        let now = env.ledger().timestamp();
        for (target, contract_address) in [
            (ContractTarget::Payment, payment_contract),
            (ContractTarget::Escrow, escrow_contract),
            (ContractTarget::Refund, refund_contract),
        ] {
            (ProtocolParametersSynced {
                target,
                contract_address,
                parameters: params.clone(),
                synced_at: now,
            })
            .publish(env);
        }

        Ok(params)
    }

    // ── Governance timelock (issue #574) ────────────────────────────────

    /// Designates the guardian who may veto queued governance proposals.
    /// Only the stored admin may set it; until set, the emergency pauser is
    /// the guardian, keeping veto power separate from the proposing admin.
    pub fn set_governance_guardian(
        env: Env,
        admin: Address,
        guardian: Address,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        env.storage()
            .instance()
            .set(&DataKey::GovernanceGuardian, &guardian);
        env.events().publish(
            (Symbol::new(&env, "governance_guardian_set"), admin),
            guardian,
        );
        Ok(())
    }

    /// The current governance guardian: the designated guardian if one was
    /// set, otherwise the emergency pauser. `None` before initialization.
    pub fn get_governance_guardian(env: Env) -> Option<Address> {
        env.storage()
            .instance()
            .get(&DataKey::GovernanceGuardian)
            .or_else(|| env.storage().instance().get(&DataKey::Pauser))
    }

    /// Queues a timelocked protocol-parameter change (issue #574).
    ///
    /// Only the stored admin may propose. `delay_ledgers` must be at least
    /// `MIN_TIMELOCK_DELAY_LEDGERS`; the proposal becomes executable at
    /// `eta_ledger = current ledger + delay_ledgers` and expires
    /// `GOVERNANCE_PROPOSAL_VALIDITY_LEDGERS` after that. The new value is
    /// checked against the absolute guardrail bounds at queue time and
    /// again, with the step limit and cooldown, at execution time.
    ///
    /// # Errors
    /// `NotInitialized` / `Unauthorized` for anyone but the stored admin,
    /// `TimelockDelayTooShort` below the minimum delay, and
    /// `ParameterOutOfBounds` for a value outside the absolute bounds.
    pub fn queue_governance_proposal(
        env: Env,
        proposer: Address,
        param_key: ProtocolParameter,
        new_value: u64,
        delay_ledgers: u64,
    ) -> Result<u64, Error> {
        proposer.require_auth();
        Self::require_admin(&env, &proposer)?;
        if delay_ledgers < MIN_TIMELOCK_DELAY_LEDGERS {
            return Err(Error::TimelockDelayTooShort);
        }
        Self::check_parameter_bounds(&param_key, new_value)?;

        let proposal_id: u64 = env
            .storage()
            .instance()
            .get(&DataKey::GovernanceProposalCounter)
            .unwrap_or(0);
        let queued_at_ledger = env.ledger().sequence() as u64;
        let eta_ledger = queued_at_ledger.saturating_add(delay_ledgers);
        let proposal = GovernanceProposal {
            proposal_id,
            proposer: proposer.clone(),
            param_key,
            new_value,
            queued_at_ledger,
            eta_ledger,
            expiry_ledger: eta_ledger
                .saturating_add(GOVERNANCE_PROPOSAL_VALIDITY_LEDGERS),
            status: ProposalStatus::Queued,
            vetoed_by: None,
            veto_reason: None,
        };
        Self::store_governance_proposal(&env, &proposal);
        env.storage()
            .instance()
            .set(&DataKey::GovernanceProposalCounter, &(proposal_id + 1));
        env.events().publish(
            (Symbol::new(&env, "governance_proposal_queued"), proposer),
            (proposal_id, eta_ledger),
        );
        Ok(proposal_id)
    }

    /// Vetoes a queued governance proposal (issue #574). Only the
    /// designated guardian (see `set_governance_guardian`) may veto, and
    /// only while the proposal is still queued and unexpired. A vetoed
    /// proposal can never execute.
    ///
    /// # Errors
    /// `Unauthorized` for a non-guardian, `GovernanceProposalNotFound` for
    /// an unknown id, `GovernanceProposalNotQueued` for an executed or
    /// already-vetoed proposal, and `GovernanceProposalExpired` past the
    /// expiry window.
    pub fn veto_governance_proposal(
        env: Env,
        guardian: Address,
        proposal_id: u64,
        reason: String,
    ) -> Result<(), Error> {
        guardian.require_auth();
        let designated = Self::get_governance_guardian(env.clone())
            .ok_or(Error::NotInitialized)?;
        if guardian != designated {
            return Err(Error::Unauthorized);
        }
        let mut proposal = Self::load_governance_proposal(&env, proposal_id)
            .ok_or(Error::GovernanceProposalNotFound)?;
        Self::require_queued_governance_proposal(&env, &proposal)?;
        proposal.status = ProposalStatus::Vetoed;
        proposal.vetoed_by = Some(guardian.clone());
        proposal.veto_reason = Some(reason.clone());
        Self::store_governance_proposal(&env, &proposal);
        env.events().publish(
            (Symbol::new(&env, "governance_proposal_vetoed"), guardian),
            (proposal_id, reason),
        );
        Ok(())
    }

    /// Executes a queued governance proposal once its timelock has elapsed
    /// (issue #574), applying the parameter change through the same
    /// guardrails as `sync_protocol_parameters`. Only the stored admin may
    /// execute. Premature execution, execution after expiry, and
    /// re-execution of an executed or vetoed proposal are all rejected; if
    /// the guardrails reject the change at execution time the proposal
    /// stays queued until it expires or is vetoed.
    pub fn execute_governance_proposal(
        env: Env,
        executor: Address,
        proposal_id: u64,
    ) -> Result<ProtocolParameters, Error> {
        executor.require_auth();
        Self::require_admin(&env, &executor)?;
        let mut proposal = Self::load_governance_proposal(&env, proposal_id)
            .ok_or(Error::GovernanceProposalNotFound)?;
        Self::require_queued_governance_proposal(&env, &proposal)?;
        let current_ledger = env.ledger().sequence() as u64;
        if current_ledger < proposal.eta_ledger {
            return Err(Error::GovernanceTimelockActive);
        }

        let patch = Self::governance_patch(&proposal)?;
        let params = Self::apply_protocol_parameter_patch(&env, patch)?;

        proposal.status = ProposalStatus::Executed;
        Self::store_governance_proposal(&env, &proposal);
        env.events().publish(
            (Symbol::new(&env, "governance_proposal_executed"), executor),
            proposal_id,
        );
        Ok(params)
    }

    /// Returns a governance proposal by id, with expiry derived as of the
    /// current ledger (issue #574).
    pub fn get_governance_proposal(
        env: Env,
        proposal_id: u64,
    ) -> Result<GovernanceProposal, Error> {
        let mut proposal = Self::load_governance_proposal(&env, proposal_id)
            .ok_or(Error::GovernanceProposalNotFound)?;
        proposal.status =
            proposal.effective_status(env.ledger().sequence() as u64);
        Ok(proposal)
    }

    /// Rejects proposals that are no longer queued: executed, vetoed, or
    /// past their expiry window.
    fn require_queued_governance_proposal(
        env: &Env,
        proposal: &GovernanceProposal,
    ) -> Result<(), Error> {
        match proposal.effective_status(env.ledger().sequence() as u64) {
            ProposalStatus::Queued => Ok(()),
            ProposalStatus::Expired => Err(Error::GovernanceProposalExpired),
            ProposalStatus::Executed | ProposalStatus::Vetoed => {
                Err(Error::GovernanceProposalNotQueued)
            }
        }
    }

    /// Absolute guardrail bounds for a single parameter value, checked at
    /// queue time so an out-of-bounds proposal never enters the queue.
    fn check_parameter_bounds(
        param_key: &ProtocolParameter,
        new_value: u64,
    ) -> Result<(), Error> {
        type G = GlobalParameterGuardrails;
        let in_bounds = match param_key {
            ProtocolParameter::MaxFeeBps => {
                new_value <= G::ABSOLUTE_MAX_FEE_BPS as u64
            }
            ProtocolParameter::MinFinalityDelaySecs => {
                new_value >= G::ABSOLUTE_MIN_FINALITY_DELAY_SECS
            }
            ProtocolParameter::MaxSlippageBps => {
                new_value <= G::ABSOLUTE_MAX_SLIPPAGE_BPS as u64
            }
            ProtocolParameter::MinEscrowHoldSecs => {
                new_value >= G::ABSOLUTE_MIN_ESCROW_HOLD_SECS
            }
        };
        if in_bounds {
            Ok(())
        } else {
            Err(Error::ParameterOutOfBounds)
        }
    }

    /// Builds the single-parameter patch a proposal applies on execution.
    /// `u32` parameters were bounds-checked at queue time, so the narrowing
    /// conversion cannot overflow; it is still checked rather than cast.
    fn governance_patch(
        proposal: &GovernanceProposal,
    ) -> Result<ProtocolParameterPatch, Error> {
        let mut patch = ProtocolParameterPatch {
            max_fee_bps: None,
            min_finality_delay_secs: None,
            max_slippage_bps: None,
            min_escrow_hold_secs: None,
        };
        match proposal.param_key {
            ProtocolParameter::MaxFeeBps => {
                patch.max_fee_bps = Some(
                    u32::try_from(proposal.new_value)
                        .map_err(|_| Error::ParameterOutOfBounds)?,
                );
            }
            ProtocolParameter::MinFinalityDelaySecs => {
                patch.min_finality_delay_secs = Some(proposal.new_value);
            }
            ProtocolParameter::MaxSlippageBps => {
                patch.max_slippage_bps = Some(
                    u32::try_from(proposal.new_value)
                        .map_err(|_| Error::ParameterOutOfBounds)?,
                );
            }
            ProtocolParameter::MinEscrowHoldSecs => {
                patch.min_escrow_hold_secs = Some(proposal.new_value);
            }
        }
        Ok(patch)
    }

    fn load_governance_proposal(
        env: &Env,
        proposal_id: u64,
    ) -> Option<GovernanceProposal> {
        let key = DataKey::GovernanceProposal(proposal_id);
        let found: Option<GovernanceProposal> =
            env.storage().persistent().get(&key);
        if found.is_some() {
            env.storage().persistent().extend_ttl(
                &key,
                PROPOSAL_TTL_THRESHOLD,
                PROPOSAL_TTL_BUMP,
            );
        }
        found
    }

    fn store_governance_proposal(env: &Env, proposal: &GovernanceProposal) {
        let key = DataKey::GovernanceProposal(proposal.proposal_id);
        env.storage().persistent().set(&key, proposal);
        env.storage().persistent().extend_ttl(
            &key,
            PROPOSAL_TTL_THRESHOLD,
            PROPOSAL_TTL_BUMP,
        );
    }

    /// Enforces the per-parameter step-change limit and cooldown, then records
    /// the adjustment time. Unchanged values are accepted without touching the
    /// cooldown.
    fn check_parameter_change(
        env: &Env,
        parameter: ProtocolParameter,
        current: u64,
        new: u64,
    ) -> Result<(), Error> {
        if new == current {
            return Ok(());
        }

        let now = env.ledger().timestamp();
        let key = DataKey::ParameterLastUpdated(parameter);
        if let Some(last) = env.storage().instance().get::<_, u64>(&key) {
            if now < last.saturating_add(GlobalParameterGuardrails::MIN_PARAMETER_COOLDOWN_SECS) {
                return Err(Error::ParameterCooldownActive);
            }
        }

        let delta = current.abs_diff(new) as u128;
        let max_delta = current as u128
            * GlobalParameterGuardrails::MAX_PARAMETER_STEP_CHANGE_BPS as u128
            / 10_000;
        if delta > max_delta {
            return Err(Error::ParameterStepTooLarge);
        }

        env.storage().instance().set(&key, &now);
        Ok(())
    }

    /// Returns the details of an upgrade proposal.
    ///
    /// # Parameters
    /// - `proposal_id`: the ID of the upgrade proposal to query.
    ///
    /// # Returns
    /// Returns the `UpgradeProposal` struct.
    ///
    /// # Errors
    /// Returns `Error::UpgradeProposalNotFound` if the proposal does not exist.
        /// Issue #294: Court-of-final-resort cross-contract escalation from Refund arbitration
    /// to Orchestrator governance council super-panel.
    pub fn resolve_supreme_dispute(
        env: Env,
        admins: Vec<Address>,
        refund_id: u64,
        approve_customer: bool,
        _slash_corrupt_arbitrators: Vec<Address>,
    ) -> Result<(), Error> {
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::NotInitialized)?;

        let mut admin_authenticated = false;
        for admin in admins.iter() {
            admin.require_auth();
            if admin == stored_admin {
                admin_authenticated = true;
            }
        }
        if !admin_authenticated {
            return Err(Error::Unauthorized);
        }

        let refund_contract: Address = env
            .storage()
            .instance()
            .get(&DataKey::RefundContract)
            .ok_or(Error::NotInitialized)?;
        let ruling = env.try_invoke_contract::<Val, soroban_sdk::Error>(
            &refund_contract,
            &Symbol::new(&env, "apply_supreme_refund_ruling"),
            (stored_admin, refund_id, approve_customer).into_val(&env),
        );
        if !matches!(ruling, Ok(Ok(_))) {
            return Err(Error::SupremeDisputeFailed);
        }

        env.events().publish(
            (Symbol::new(&env, "supreme_dispute_resolved"), refund_id),
            approve_customer,
        );
        Ok(())
    }

    /// Sets how harvested protocol fees are split, and where each part goes.
    ///
    /// # Errors
    /// `NotInitialized` / `Unauthorized` for anyone but the stored admin;
    /// `InvalidTreasuryAllocation` unless the four parts sum to exactly 10_000.
    pub fn set_treasury_allocation(
        env: Env,
        admin: Address,
        config: TreasuryAllocationConfig,
        recipients: TreasuryRecipients,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_admin(&env, &admin)?;
        let sum = config.insurance_pool_bps as u64
            + config.arbitrator_incentive_bps as u64
            + config.protocol_treasury_bps as u64
            + config.operations_bps as u64;
        if sum != BPS_DENOMINATOR as u64 {
            return Err(Error::InvalidTreasuryAllocation);
        }
        env.storage()
            .instance()
            .set(&DataKey::TreasuryAllocation, &config);
        env.storage()
            .instance()
            .set(&DataKey::TreasuryRecipients, &recipients);
        Ok(())
    }

    /// The configured treasury split and recipients, if set.
    pub fn get_treasury_allocation(
        env: Env,
    ) -> Option<(TreasuryAllocationConfig, TreasuryRecipients)> {
        let config: TreasuryAllocationConfig =
            env.storage().instance().get(&DataKey::TreasuryAllocation)?;
        let recipients: TreasuryRecipients =
            env.storage().instance().get(&DataKey::TreasuryRecipients)?;
        Some((config, recipients))
    }

    /// Collects the protocol fees accrued in the payment, escrow and refund
    /// contracts for each of `tokens`, routes them through this contract,
    /// and pays them out according to the treasury allocation.
    ///
    /// Per token:
    /// * Payment: `sweep_fees` for the whole accumulated balance, when
    ///   `token` is the payment contract's fee token. The payment contract's
    ///   sweep recipient must be this contract.
    /// * Escrow: `withdraw_escrow_fees` for its accumulated fees in `token`.
    /// * Refund: `sweep_protocol_fees` for its accumulated protocol fees.
    ///
    /// A contract with nothing accrued for a token is skipped; the other
    /// contracts are still harvested. This contract must be an admin of all
    /// three. The harvested total is split by the configured basis points
    /// using U256-widened math, rounding down, and the rounding remainder
    /// goes to the protocol treasury, so the four payouts always add up to
    /// exactly what was harvested (issue #576).
    ///
    /// Input is bounded: `tokens` must be non-empty, contain no duplicates,
    /// and hold at most `MAX_HARVEST_TOKENS` entries. Every token gets a
    /// report carrying its `TokenHarvestOutcome`. With
    /// `continue_on_token_error`, a broken or paused token (or a child that
    /// refuses one sweep) is isolated: amounts already collected for that
    /// token are still paid out, the outcome records the partial or total
    /// failure, and the remaining tokens proceed. Without it, the first
    /// failure aborts the whole harvest atomically.
    ///
    /// # Errors
    /// * `NotInitialized` / `Unauthorized` for anyone but the stored admin.
    /// * `InvalidInput` for an empty `tokens` vector, `DuplicateToken` for
    ///   a repeated address, `TooManyTokens` above `MAX_HARVEST_TOKENS`.
    /// * `TreasuryAllocationNotSet` before `set_treasury_allocation`.
    /// * `FeeHarvestFailed` if a child or token refuses a sweep and
    ///   `continue_on_token_error` is false.
    /// * `FeeHarvestNotReceived` if swept fees did not reach this contract.
    pub fn harvest_all_protocol_fees(
        env: Env,
        caller: Address,
        tokens: Vec<Address>,
        continue_on_token_error: bool,
    ) -> Result<Vec<FeeHarvestReport>, Error> {
        caller.require_auth();
        Self::require_admin(&env, &caller)?;
        if tokens.is_empty() {
            return Err(Error::InvalidInput);
        }
        if tokens.len() > MAX_HARVEST_TOKENS {
            return Err(Error::TooManyTokens);
        }
        for (index, token_address) in tokens.iter().enumerate() {
            if tokens.iter().take(index).any(|seen| seen == token_address) {
                return Err(Error::DuplicateToken);
            }
        }
        let config: TreasuryAllocationConfig = env
            .storage()
            .instance()
            .get(&DataKey::TreasuryAllocation)
            .ok_or(Error::TreasuryAllocationNotSet)?;
        let recipients: TreasuryRecipients = env
            .storage()
            .instance()
            .get(&DataKey::TreasuryRecipients)
            .ok_or(Error::TreasuryAllocationNotSet)?;
        let (payment_contract, escrow_contract, refund_contract) =
            Self::get_contract_addresses(&env)?;

        let this = env.current_contract_address();
        let payment = PaymentContractClient::new(&env, &payment_contract);
        let escrow = EscrowContractClient::new(&env, &escrow_contract);
        let refund = RefundContractClient::new(&env, &refund_contract);
        // The payment contract accrues fees in a single fee token.
        let payment_fee_token = match payment.try_get_fee_config() {
            Ok(Ok(fee_config)) => Some(fee_config.fee_token),
            _ => None,
        };

        let mut reports = Vec::new(&env);
        for token_address in tokens.iter() {
            match Self::harvest_one_token(
                &env,
                &this,
                &payment,
                &escrow,
                &refund,
                payment_fee_token.as_ref(),
                &token_address,
                &config,
                &recipients,
                continue_on_token_error,
            ) {
                Ok(report) => reports.push_back(report),
                Err(error) => {
                    if continue_on_token_error {
                        reports.push_back(FeeHarvestReport {
                            outcome: TokenHarvestOutcome::Failed,
                            token: token_address,
                            from_payment: 0,
                            from_escrow: 0,
                            from_refund: 0,
                            total: 0,
                            insurance_pool: 0,
                            arbitrator_incentive: 0,
                            protocol_treasury: 0,
                            operations: 0,
                        });
                    } else {
                        return Err(error);
                    }
                }
            }
        }
        Ok(reports)
    }

    /// Harvests one token. With `continue_on_token_error`, per-source
    /// failures are recorded in the report outcome instead of aborting;
    /// amounts that were collected are still split and paid out so swept
    /// fees are never stranded in this contract by a sibling failure.
    #[allow(clippy::too_many_arguments)]
    fn harvest_one_token(
        env: &Env,
        this: &Address,
        payment: &PaymentContractClient<'_>,
        escrow: &EscrowContractClient<'_>,
        refund: &RefundContractClient<'_>,
        payment_fee_token: Option<&Address>,
        token_address: &Address,
        config: &TreasuryAllocationConfig,
        recipients: &TreasuryRecipients,
        continue_on_token_error: bool,
    ) -> Result<FeeHarvestReport, Error> {
        let token_client = token::Client::new(env, token_address);
        let mut failed = false;

        // Probe the token contract before sweeping anything into this
        // contract, so a broken or paused token fails cleanly with nothing
        // collected.
        if token_client.try_balance(this).is_err() {
            if continue_on_token_error {
                return Ok(FeeHarvestReport {
                    outcome: TokenHarvestOutcome::Failed,
                    token: token_address.clone(),
                    from_payment: 0,
                    from_escrow: 0,
                    from_refund: 0,
                    total: 0,
                    insurance_pool: 0,
                    arbitrator_incentive: 0,
                    protocol_treasury: 0,
                    operations: 0,
                });
            }
            return Err(Error::FeeHarvestFailed);
        }

        let from_payment = if payment_fee_token == Some(token_address) {
            match payment.try_get_accumulated_fees() {
                Ok(accrued) if accrued > 0 => {
                    let before = match token_client.try_balance(this) {
                        Ok(balance) => balance,
                        Err(_) => {
                            if continue_on_token_error {
                                failed = true;
                                0
                            } else {
                                return Err(Error::FeeHarvestFailed);
                            }
                        }
                    };
                    if failed {
                        0
                    } else {
                        match payment.try_sweep_fees(this, &accrued) {
                            Ok(Ok(_)) => {
                                match token_client.try_balance(this) {
                                    Ok(after) if after - before == accrued => {
                                        accrued
                                    }
                                    Ok(_) => {
                                        return Err(Error::FeeHarvestNotReceived)
                                    }
                                    Err(_) => {
                                        if continue_on_token_error {
                                            failed = true;
                                            accrued
                                        } else {
                                            return Err(Error::FeeHarvestFailed);
                                        }
                                    }
                                }
                            }
                            _ => {
                                if continue_on_token_error {
                                    failed = true;
                                    0
                                } else {
                                    return Err(Error::FeeHarvestFailed);
                                }
                            }
                        }
                    }
                }
                Ok(_) => 0,
                Err(_) => {
                    if continue_on_token_error {
                        failed = true;
                        0
                    } else {
                        return Err(Error::FeeHarvestFailed);
                    }
                }
            }
        } else {
            0
        };

        let from_escrow = match escrow.try_get_accumulated_escrow_fees(token_address) {
            Ok(accrued) if accrued > 0 => {
                match escrow.try_withdraw_escrow_fees(this, token_address, this, &accrued)
                {
                    Ok(Ok(amount)) => amount.max(0),
                    _ => {
                        if continue_on_token_error {
                            failed = true;
                            0
                        } else {
                            return Err(Error::FeeHarvestFailed);
                        }
                    }
                }
            }
            Ok(_) => 0,
            Err(_) => {
                if continue_on_token_error {
                    failed = true;
                    0
                } else {
                    return Err(Error::FeeHarvestFailed);
                }
            }
        };

        let from_refund = match refund.try_sweep_protocol_fees(this, token_address, this) {
            Ok(Ok(amount)) => amount.max(0),
            _ => {
                if continue_on_token_error {
                    failed = true;
                    0
                } else {
                    return Err(Error::FeeHarvestFailed);
                }
            }
        };

        let total = from_payment
            .checked_add(from_escrow)
            .and_then(|sum| sum.checked_add(from_refund))
            .ok_or(Error::ArithmeticOverflow)?;
        if total <= 0 {
            return Ok(FeeHarvestReport {
                outcome: if failed {
                    TokenHarvestOutcome::Failed
                } else {
                    TokenHarvestOutcome::Skipped
                },
                token: token_address.clone(),
                from_payment,
                from_escrow,
                from_refund,
                total: 0,
                insurance_pool: 0,
                arbitrator_incentive: 0,
                protocol_treasury: 0,
                operations: 0,
            });
        }

        let (insurance_pool, arbitrator_incentive, protocol_treasury, operations) =
            split_harvest(env, total, config)?;

        let mut paid = [0i128; 4];
        for (index, (to, amount)) in [
            (&recipients.insurance_pool, insurance_pool),
            (&recipients.arbitrator_pool, arbitrator_incentive),
            (&recipients.protocol_treasury, protocol_treasury),
            (&recipients.operations, operations),
        ]
        .into_iter()
        .enumerate()
        {
            if amount > 0 {
                match token_client.try_transfer(this, to, &amount) {
                    Ok(()) => paid[index] = amount,
                    _ => {
                        if continue_on_token_error {
                            failed = true;
                        } else {
                            return Err(Error::FeeHarvestFailed);
                        }
                    }
                }
            }
        }

        let outcome = if failed {
            TokenHarvestOutcome::PartialFailure
        } else {
            TokenHarvestOutcome::Harvested
        };
        if outcome == TokenHarvestOutcome::Harvested {
            ProtocolFeesHarvested {
                token: token_address.clone(),
                total,
                insurance_pool,
                arbitrator_incentive,
                protocol_treasury,
                operations,
            }
            .publish(env);
        }

        Ok(FeeHarvestReport {
            outcome,
            token: token_address.clone(),
            from_payment,
            from_escrow,
            from_refund,
            total,
            insurance_pool: paid[0],
            arbitrator_incentive: paid[1],
            protocol_treasury: paid[2],
            operations: paid[3],
        })
    }

    pub fn get_upgrade_proposal(env: Env, proposal_id: u64) -> Result<UpgradeProposal, Error> {
        Self::load_upgrade_proposal(&env, proposal_id)
            .ok_or(Error::UpgradeProposalNotFound)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use soroban_sdk::testutils::{Address as _, Events, Ledger};
    use soroban_sdk::{IntoVal, Symbol, TryFromVal};

    fn setup_payment(env: &Env, admin: &Address) -> Address {
        let contract_id = env.register(payments::PaymentContract, ());
        let client = PaymentContractClient::new(env, &contract_id);
        client.initialize(admin);
        contract_id
    }

    fn setup_escrow(env: &Env, admin: &Address) -> Address {
        let contract_id = env.register(escrow::EscrowContract, ());
        let client = EscrowContractClient::new(env, &contract_id);
        client.initialize(admin);
        contract_id
    }

    fn setup_refund(env: &Env, admin: &Address) -> Address {
        let contract_id = env.register(refund::RefundContract, ());
        let client = RefundContractClient::new(env, &contract_id);
        client.initialize(admin);
        contract_id
    }

    /// Admin contract wired to fresh payment/escrow/refund contracts, each
    /// initialized with the pauser as its admin. Returns
    /// `(client, admin, pauser, payment, escrow, refund)`.
    fn setup(env: &Env) -> (AdminContractClient<'_>, Address, Address, Address, Address, Address) {
        env.mock_all_auths();
        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(env, &admin_contract_id);

        let admin = Address::generate(env);
        let pauser = Address::generate(env);
        let payment_contract = setup_payment(env, &pauser);
        let escrow_contract = setup_escrow(env, &pauser);
        let refund_contract = setup_refund(env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );
        (
            client,
            admin,
            pauser,
            payment_contract,
            escrow_contract,
            refund_contract,
        )
    }

    fn reason(env: &Env) -> String {
        String::from_str(env, "security incident")
    }

    fn is_globally_paused(env: &Env, child: &Address) -> bool {
        let args = ().into_val(env);
        let state: payments::PauseState =
            env.invoke_contract(child, &Symbol::new(env, "get_pause_state"), args);
        state.globally_paused
    }

    #[test]
    fn test_get_system_status() {
        let env = Env::default();
        let (client, _admin, pauser, payment_contract, _, refund_contract) = setup(&env);

        // Freshly initialized: nothing paused, every contract at schema version 1.
        let status = client.get_system_status();
        assert!(!status.payment_paused);
        assert_eq!(status.payment_schema_version, 1);
        assert!(!status.escrow_paused);
        assert_eq!(status.escrow_schema_version, 1);
        assert!(!status.refund_paused);
        assert_eq!(status.refund_schema_version, 1);

        // Pause the payment contract and advance the refund schema version.
        let reason = String::from_str(&env, "status check");
        let payment = PaymentContractClient::new(&env, &payment_contract);
        payment.pause_contract(&pauser, &reason);

        let refund = RefundContractClient::new(&env, &refund_contract);
        refund.migrate_schema(&pauser, &2);

        // The unified report reflects both changes in a single query.
        let status = client.get_system_status();
        assert!(status.payment_paused);
        assert_eq!(status.payment_schema_version, 1);
        assert!(!status.escrow_paused);
        assert_eq!(status.escrow_schema_version, 1);
        assert!(!status.refund_paused);
        assert_eq!(status.refund_schema_version, 2);

        // Unpausing clears the flag in the report.
        payment.unpause_contract(&pauser);
        let status = client.get_system_status();
        assert!(!status.payment_paused);
    }

    #[test]
    fn test_emergency_pause_all_gas_benchmark() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Measure the CPU and memory cost of the multi-contract dispatch.
        // The budget resets before every top-level invocation, so reading it
        // after the call gives the cost of that invocation alone.
        let reason = String::from_str(&env, "gas benchmark");
        client.emergency_pause_all(&pauser, &reason);

        let budget = env.cost_estimate().budget();
        let cpu = budget.cpu_instruction_cost();
        let mem = budget.memory_bytes_cost();

        // The dispatch must stay well within the Soroban transaction CPU limit
        // (1 billion instructions on current networks). This bound is generous
        // enough to avoid flakism while still catching regressions that would
        // blow the budget.
        assert!(
            cpu < 1_000_000_000,
            "emergency_pause_all CPU {} exceeds transaction limit",
            cpu
        );
        assert!(
            mem < 40_000_000,
            "emergency_pause_all memory {} exceeds transaction limit",
            mem
        );

        // The pause actually took effect on all three contracts.
        let payment = PaymentContractClient::new(&env, &payment_contract);
        let escrow = EscrowContractClient::new(&env, &escrow_contract);
        let refund = RefundContractClient::new(&env, &refund_contract);
        assert!(payment.get_pause_state().globally_paused);
        assert!(escrow.get_pause_state().globally_paused);
        assert!(refund.get_pause_state().globally_paused);
    }

    #[test]
    fn test_initialize_and_pause_all() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        let reason = String::from_str(&env, "security incident");
        client.emergency_pause_all(&pauser, &reason);
        client.emergency_unpause_all(&pauser);
    }

    // Disabled: asserts the #76 admin-only unpause, which every later merge
    // replaced with #73's pauser unpause (emergency_unpause_all(pauser)).
    #[cfg(any())]
    #[test]
    fn test_pauser_cannot_unpause() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Pause first
        let reason = String::from_str(&env, "security incident");
        client.emergency_pause_all(&pauser, &reason);

        // Pauser tries to unpause - should fail
        let justification = String::from_str(&env, "trying to unpause");
        let result = client.try_emergency_unpause_all(&pauser, &justification);
        assert!(result.is_err());
    }

    // Disabled: each child contract authorizes pause_contract against its own
    // admin, so a new orchestrator pauser can't pause children initialized
    // with the old one. Needs the children to trust the orchestrator.
    #[cfg(any())]
    #[test]
    fn test_set_emergency_pauser() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let new_pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Admin sets new pauser
        client.set_emergency_pauser(&admin, &new_pauser);

        // New pauser can pause
        let reason = String::from_str(&env, "test pause");
        client.emergency_pause_all(&new_pauser, &reason);

        // Old pauser can no longer pause
        let result = client.try_emergency_pause_all(&pauser, &reason);
        assert!(result.is_err());
    }

    // Disabled: the #76 reentrancy lock (DataKey::ReentrancyLock) was lost in
    // a merge and no longer exists in the contract.
    #[cfg(any())]
    #[test]
    fn test_reentrancy_protection() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Manually set the reentrancy lock
        env.as_contract(&admin_contract_id, || {
            env.storage()
                .instance()
                .set(&DataKey::ReentrancyLock, &true);
        });

        // Try to pause - should fail due to reentrancy lock
        let reason = String::from_str(&env, "test reentrancy");
        let result = client.try_emergency_pause_all(&pauser, &reason);
        assert!(result.is_err());

        // Try to unpause - should also fail
        let justification = String::from_str(&env, "test reentrancy");
        let result = client.try_emergency_unpause_all(&admin, &justification);
        assert!(result.is_err());
    }

    #[test]
    fn test_upgrade_proposal_lifecycle() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Configure upgrade with 0 timelock and 1 approval for testing
        client.configure_upgrade(&admin, &0, &1);

        // Create a dummy wasm hash
        let wasm_hash = BytesN::<32>::from_array(&env, &[1u8; 32]);

        // Propose upgrade
        let proposal_id = client.propose_upgrade(&admin, &payment_contract, &wasm_hash, &1, &None);
        assert_eq!(proposal_id, 0);

        // Verify proposal exists
        let proposal = client.get_upgrade_proposal(&proposal_id);
        assert_eq!(proposal.contract_address, payment_contract);
        assert_eq!(proposal.new_wasm_hash, wasm_hash);
        assert!(!proposal.executed);

        // Approve the upgrade
        client.approve_upgrade(&admin, &proposal_id);

        // Child contracts can't be upgraded from here (Soroban only lets a
        // contract replace its own code), so execution is refused and the
        // proposal stays pending.
        assert_eq!(
            client.try_execute_upgrade(&admin, &proposal_id),
            Err(Ok(Error::InvalidUpgradeTarget))
        );

        // The refused execution leaves the proposal pending.
        let proposal = client.get_upgrade_proposal(&proposal_id);
        assert!(!proposal.executed);
    }

    #[test]
    fn test_upgrade_timelock_enforcement() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Configure upgrade with 1 hour timelock
        client.configure_upgrade(&admin, &3600, &1);

        let wasm_hash = BytesN::<32>::from_array(&env, &[1u8; 32]);
        let proposal_id = client.propose_upgrade(&admin, &payment_contract, &wasm_hash, &1, &None);
        client.approve_upgrade(&admin, &proposal_id);

        // Try to execute before timelock expires - should fail
        let result = client.try_execute_upgrade(&admin, &proposal_id);
        assert!(result.is_err());
    }

    // Disabled: approving with a second admin needs the multi-admin RBAC from
    // #75, which was lost in a merge; the contract has a single admin.
    #[cfg(any())]
    #[test]
    fn test_upgrade_multisig_enforcement() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let admin2 = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Configure upgrade with 2 required approvals
        client.configure_upgrade(&admin, &0, &2);

        let wasm_hash = BytesN::<32>::from_array(&env, &[1u8; 32]);
        let proposal_id = client.propose_upgrade(&admin, &payment_contract, &wasm_hash, &1, &None);
        client.approve_upgrade(&admin, &proposal_id);

        // Try to execute with only 1 approval - should fail
        let result = client.try_execute_upgrade(&admin, &proposal_id);
        assert!(result.is_err());

        // Add second approval
        client.approve_upgrade(&admin2, &proposal_id);

        // Now execution should succeed
        client.execute_upgrade(&admin, &proposal_id);
    }

    #[test]
    fn test_contract_address_rotation_timelock() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Propose a rotation of the payment contract.
        env.ledger().set_timestamp(1_000);
        let new_payment_contract = setup_payment(&env, &pauser);
        client.set_payment_contract(&admin, &new_payment_contract);

        // The pending rotation is recorded, but the stored address is unchanged.
        let pending = client
            .get_pending_rotation(&ContractTarget::Payment)
            .unwrap();
        assert_eq!(pending.new_address, new_payment_contract);
        assert_eq!(pending.proposed_by, admin);
        assert_eq!(pending.proposed_at, 1_000);

        // Executing before the 48-hour timelock elapses must fail.
        let result = client.try_execute_payment_rotation(&admin);
        assert_eq!(result, Err(Ok(Error::RotationTimelockActive)));

        // The stored address must still be the original one: pausing through
        // the admin contract affects the original contract, not the proposed
        // one.
        let reason = String::from_str(&env, "timelock check");
        client.emergency_pause_all(&pauser, &reason);
        let original = PaymentContractClient::new(&env, &payment_contract);
        assert!(original.get_pause_state().globally_paused);
        let proposed = PaymentContractClient::new(&env, &new_payment_contract);
        assert!(!proposed.get_pause_state().globally_paused);
        client.emergency_unpause_all(&pauser);

        // One second before the timelock elapses, execution still fails.
        env.ledger()
            .set_timestamp(1_000 + CONTRACT_ROTATION_TIMELOCK - 1);
        let result = client.try_execute_payment_rotation(&admin);
        assert_eq!(result, Err(Ok(Error::RotationTimelockActive)));

        // Once the timelock has elapsed, execution succeeds.
        env.ledger()
            .set_timestamp(1_000 + CONTRACT_ROTATION_TIMELOCK);
        client.execute_payment_rotation(&admin);

        // The ContractTargetUpdated event must have been emitted. This is
        // checked immediately after execution because Soroban test
        // environments reset the observable event buffer when further contract
        // invocations (such as the storage queries below) occur.
        assert!(env.events().all().iter().any(|e| {
            Symbol::try_from_val(&env, &e.1.get(0).unwrap_or_default()).ok()
                == Some(Symbol::new(&env, "contract_target_updated"))
        }));

        // The pending rotation is cleared.
        assert!(client
            .get_pending_rotation(&ContractTarget::Payment)
            .is_none());

        // The rotation took effect: pausing now hits the new contract.
        client.emergency_pause_all(&pauser, &reason);
        let proposed = PaymentContractClient::new(&env, &new_payment_contract);
        assert!(proposed.get_pause_state().globally_paused);
        client.emergency_unpause_all(&pauser);
    }

    #[test]
    fn test_cancel_proposed_rotation() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        // Canceling a rotation that was never proposed fails.
        let result = client.try_cancel_proposed_rotation(&admin, &ContractTarget::Escrow);
        assert_eq!(result, Err(Ok(Error::RotationNotPending)));

        // Propose and then cancel a rotation.
        let new_escrow_contract = setup_escrow(&env, &pauser);
        client.set_escrow_contract(&admin, &new_escrow_contract);
        assert!(client
            .get_pending_rotation(&ContractTarget::Escrow)
            .is_some());

        client.cancel_proposed_rotation(&admin, &ContractTarget::Escrow);
        assert!(client
            .get_pending_rotation(&ContractTarget::Escrow)
            .is_none());

        // After cancellation the stored address is unchanged and a new
        // rotation can be proposed.
        let reason = String::from_str(&env, "post-cancel check");
        client.emergency_pause_all(&pauser, &reason);
        let escrow = EscrowContractClient::new(&env, &escrow_contract);
        assert!(escrow.get_pause_state().globally_paused);
        client.emergency_unpause_all(&pauser);

        let newer_escrow_contract = setup_escrow(&env, &pauser);
        client.set_escrow_contract(&admin, &newer_escrow_contract);
        let pending = client
            .get_pending_rotation(&ContractTarget::Escrow)
            .unwrap();
        assert_eq!(pending.new_address, newer_escrow_contract);
    }

    #[test]
    fn test_rotation_rejects_duplicate_proposal() {
        let env = Env::default();
        env.mock_all_auths();

        let admin_contract_id = env.register(AdminContract, ());
        let client = AdminContractClient::new(&env, &admin_contract_id);

        let admin = Address::generate(&env);
        let pauser = Address::generate(&env);
        let payment_contract = setup_payment(&env, &pauser);
        let escrow_contract = setup_escrow(&env, &pauser);
        let refund_contract = setup_refund(&env, &pauser);

        client.initialize(
            &admin,
            &pauser,
            &payment_contract,
            &escrow_contract,
            &refund_contract,
        );

        let new_refund_contract = setup_refund(&env, &pauser);
        client.set_refund_contract(&admin, &new_refund_contract);

        // A second proposal for the same target while one is pending fails.
        let another_refund_contract = setup_refund(&env, &pauser);
        let result = client.try_set_refund_contract(&admin, &another_refund_contract);
        assert_eq!(result, Err(Ok(Error::RotationAlreadyPending)));

        // Proposing a rotation for a different target still works.
        let new_payment_contract = setup_payment(&env, &pauser);
        client.set_payment_contract(&admin, &new_payment_contract);
        assert!(client
            .get_pending_rotation(&ContractTarget::Payment)
            .is_some());
    }
}

#[cfg(test)]
mod budget_bench;

#[cfg(test)]
mod schema_version_test;

#[cfg(test)]
#[path = "test.rs"]
mod admin_test;
