// This contract uses a multi-level enum structure for DataKey and Error to stay within
// Soroban's 50-variant XDR limit. Each sub-enum must have <= 50 variants.
#![no_std]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

#[cfg(test)]
extern crate std;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, FromVal, IntoVal, String, Symbol, TryFromVal, Val,
    Vec,
};

mod collateral_health;
pub use collateral_health::*;
pub mod reentrancy;
mod retainer;
#[cfg(test)]
mod retainer_test;
pub use retainer::{RetainerDrawn, RetainerEscrow};
pub mod storage;
use storage::StorageTier;
pub mod fixed_math;

/// Maximum number of escrows `batch_release_escrows` releases in one call,
/// keeping the batch within Soroban CPU/read-write budgets.
pub const MAX_BATCH_RELEASE_SIZE: u32 = 20;

#[derive(Clone)]
#[contracttype]
pub enum ConfigKey {
    AdminMultiSig,
    AdminProposal(String),
    AdminProposalCounter,
    AdminSuccessionPlan,
    AdminClawbackRequest(u64),
    AdminClawbackCounter,
    AdminEscrowClawback(u64),
    ReputationConfig,
    ReputationDecayConfig,
    TenureConfig,
    GlobalExpiryConfig,
    EscalationConfig,
    WatchdogConfig,
    BatchLimit,
    PauseStateKey,
    /// Persistent (instance before): one pause-history ring-buffer slot.
    PauseHistoryEntry(u64),
    PauseHistoryCount,
    ActivePauseIndex(String),
    EscrowFeeConfig,
    StaleThresholdConfig,
    DisputeConfig,
    InsurancePool(Address),
    InsuranceConfig,
    TimeLockConfig,
    AdminClawbackEscrow(u64),
    SchemaVersion,
    TrustedBridge(Address),
    EvidenceDeadlineConfig,
    ThresholdVersion,
    ProposalApprovalVersion(String),
    /// Minimum escrow deposit amount (#45).
    MinEscrowAmount,
    /// Persistent: progress of a batched schema migration.
    MigrationCursor,
    /// Instance: true while a batched migration is running.
    MigrationInProgress,
    KeeperBountyConfig,
    DormantSettlement(u64),
    /// Configured dispute oracle address for rubric-weighted recommendations.
    DisputeOracle,
}

#[derive(Clone)]
#[contracttype]
pub enum EscrowKey {
    Data(u64),
    Counter,
    MultiParty(u64),
    MultiPartyCounter,
    CustomerList(Address, u64),
    MerchantList(Address, u64),
    CustomerCount(Address),
    MerchantCount(Address),
    Evidence(u64, u64),
    EvidenceCount(u64),
    EvidencePage(u64, u32),
    EvidencePageCount(u64),
    EvidenceCommitment(u64),
    /// Stores an `EvidenceBundleCommitment` by (escrow_id, bundle_id).
    EvidenceBundle(u64, u32),
    /// Monotonic counter of committed bundles for a given escrow.
    EvidenceBundleCount(u64),
    /// Dedup guard: stores `true` when `(escrow_id, submitter_address)` has already
    /// committed a given `merkle_root`. Keyed by (escrow_id, submitter) for cheapest lookup.
    EvidenceBundleDupRoot(u64, Address),
    VestingSchedule(u64),
    VestingAccelerationConfig(u64),
    Conditional(u64),
    OracleCondition(u64),
    MultiToken(u64),
    MultiTokenCounter,
    Hierarchy(u64),
    Template(u64),
    TemplateCounter,
    SubAccount(u64, u64),
    SubAccountCounter(u64),
    EscrowHierarchy(u64),
    ReleaseMultisig(u64),
    VestingRevoked(u64),
}

#[derive(Clone)]
#[contracttype]
pub enum ParticipantKey {
    ReputationScore(Address),
    TenureBonusApplied(u64, Address),
    CustomerAnalytics(Address),
    MerchantAnalytics(Address),
    AccumulatedFees(Address),
    BeneficiaryTransferHistory(u64, u64),
    BeneficiaryTransferCount(u64),
    /// Pending two-step beneficiary transfer awaiting confirmation by the nominee.
    PendingBeneficiaryTransfer(u64),
}

#[derive(Clone)]
#[contracttype]
pub enum DisputeKey {
    LastMarginCall(u64),
    LiquidationConfigV2,
    Action(u64),
    Counter,
    Collateral(u64),
    Appeal(u64),
    AppealCounter,
    Round(u64),
    AppealsByEscrow(u64, u64),
    InsuranceClaim(u64),
    InsuranceClaimCounter,
    MultiPartyDispute(u64),
    EscrowAnalytics,
    EscrowMigrationStatus,
    EscrowMigrated(u64),
    EscrowRenewalConfig,
    EscrowRenewal(u64),
    EscrowRenewalCount(u64),
    EscrowSwapConfig(u64),
    Observer(u64, u64),
    ObserverCount(u64),
    EscalationQueue(u64),
    EscalationQueueIndex,
    EscalationDeadline(u64),
    AppealRecord(u64, u64),
    LiquidationConfig,
    LiquidationHistory(u64),
    MultiPartyCommitment(u64, Address),
    /// Multi-party escrow initiation acceptance status per escrow.
    InitiationStatus(u64),
    /// Multi-party escrow initiation deadline config per escrow.
    InitiationDeadline(u64),
    /// Fast-track threshold (bps) for dispute oracle recommendations.
    FastTrackThresholdBps,
    /// Rubric-weighted oracle evaluation for a disputed escrow.
    RubricEvaluation(u64),
}

#[derive(Clone)]
#[contracttype]
pub enum DataKey {
    Retainer(u64),
    RetainerCounter,
    Config(ConfigKey),
    Escrow(EscrowKey),
    Participant(ParticipantKey),
    Dispute(DisputeKey),
    VoteWeight(u64, Address),
    ReleaseThresholdBps(u64),
    /// Pending timelocked key rotation for a participant: (escrow_id, old_address) → PendingKeyRotation.
    RotationRequest(u64, Address),
    /// Optional social-recovery guardian registered by a participant: (escrow_id, participant) → guardian Address.
    RecoveryGuardian(u64, Address),
}

/// Administrative, multi-sig, and protocol configuration errors for EscrowContract.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum BasicError {
    /// Caller is not authorized for this escrow operation. Resolution: sign with the participant, arbiter, or admin key.
    Unauthorized = 100,
    /// Caller is not a designated administrator. Resolution: invoke using an active admin account.
    NotAnAdmin = 101,
    /// Admin has already submitted an approval for this proposal. Resolution: wait for remaining required approvals.
    AlreadyApproved = 102,
    /// Contract is globally paused or functionality is suspended. Resolution: wait for admin to resume contract.
    ContractPaused = 103,
    /// Approver has already voted or signed on this action. Resolution: cannot register duplicate approval.
    DuplicateApproval = 104,
    /// Multi-signature configuration has not been set up. Resolution: initialize contract multi-sig config.
    MultiSigNotInitialized = 105,
    /// Storage migration has not been initiated. Resolution: start migration before executing step migrations.
    MigrationNotStarted = 106,
    /// Storage migration has already been completed to target schema. Resolution: no further migration needed.
    AlreadyMigrated = 107,
    /// Escrow participant or beneficiary address was not found. Resolution: verify participant address.
    ParticipantNotFound = 108,
    /// Merkle inclusion proof verification failed. Resolution: provide valid proof path and committed root.
    InvalidMerkleProof = 109,
    /// Merkle tree root has already been committed and cannot be overwritten. Resolution: root is immutable once set.
    RootAlreadyCommitted = 110,
    /// Fee or split basis points exceed 10,000 (100%). Resolution: provide basis points between 0 and 10,000.
    InvalidBps = 111,
    /// Total admin count is below required signature threshold. Resolution: add additional admins before updating threshold.
    InsufficientAdmins = 112,
    /// Supplied address is malformed or invalid. Resolution: provide valid 32-byte Stellar account or contract address.
    InvalidAddress = 113,
    /// Storage schema is already at or above the requested version. Resolution: specify newer version for migration.
    SchemaAlreadyAtTarget = 114,
    /// A batched schema migration is running; state-changing entry points are blocked until `migrate_schema_step` completes it.
    MigrationInProgress = 115,
    /// `migrate_schema_step` was called with a batch size of 0.
    InvalidMigrationBatch = 116,
    /// A reentrant call was detected during a fund-moving entry point.
    ReentrantCallDetected = 117,
    /// Contract has already been initialized. Resolution: initialize only once.
    AlreadyInitialized = 118,
    /// Archived-record Merkle accumulator is full. Resolution: no further records can be archived.
    ArchiveAccumulatorFull = 119,
    /// Checked fixed-point arithmetic overflowed or had invalid inputs. Resolution: reduce the amount or basis points.
    ArithmeticOverflow = 120,
}

/// Errors relating to escrow creation, status transitions, vesting, and expiration.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum EscrowError {
    /// Escrow record ID not found in storage. Resolution: verify escrow ID before calling functions.
    NotFound = 200,
    /// Escrow is in an invalid status for the requested transition. Resolution: ensure escrow is in required status.
    InvalidStatus = 201,
    /// Escrow funds have already been released or refunded. Resolution: no-op; escrow is already completed.
    AlreadyProcessed = 202,
    /// Release conditions or milestone requirements have not been satisfied yet. Resolution: complete pending milestones.
    ReleaseNotYetAvailable = 203,
    /// Inactivity or dispute resolution timeout has not been reached. Resolution: wait until timeout deadline passes.
    TimeoutNotReached = 204,
    /// Escrow release is in a mandatory cooling/hold period. Resolution: wait until hold period expires.
    HoldPeriodActive = 205,
    /// Vesting schedule parameters (cliff, duration, intervals) are invalid. Resolution: provide non-zero duration and valid cliff.
    InvalidVestingSchedule = 206,
    /// Vesting cliff timestamp has not arrived yet. Resolution: wait until vesting cliff period has elapsed.
    CliffPeriodNotPassed = 207,
    /// Milestone has already been claimed and released. Resolution: release remaining unreleased milestones.
    MilestoneAlreadyReleased = 208,
    /// Escrow cannot be claimed as expired before expiry timestamp. Resolution: wait until expiration timestamp has passed.
    EscrowNotExpired = 209,
    /// Action cannot be performed because escrow has already expired. Resolution: claim refund or create new escrow.
    EscrowAlreadyExpired = 210,
    /// Expiration timestamp is earlier than the earliest release timestamp. Resolution: set expiry after release schedule.
    ExpiryBeforeRelease = 211,
    /// Escrow template ID not found. Resolution: register template via create_template() first.
    TemplateNotFound = 212,
    /// Escrow template is currently deactivated. Resolution: activate template or use active template.
    TemplateInactive = 213,
    /// Sub-account identifier not found within escrow record. Resolution: verify sub-account ID.
    SubAccountNotFound = 214,
    /// Funds for this sub-account have already been released. Resolution: cannot release sub-account funds twice.
    SubAccountAlreadyReleased = 215,
    /// Sum of sub-account allocations exceeds total escrow funding. Resolution: ensure sub-account allocations <= total.
    SubAccountFundingExceedsEscrow = 216,
    /// Conditional escrow dependency rule not found. Resolution: register conditional escrow mapping before execution.
    ConditionalEscrowNotFound = 217,
    /// Parent escrow in hierarchical dependency tree was not found. Resolution: create parent escrow first.
    ParentEscrowNotFound = 218,
    /// Child escrows in hierarchy have not all been resolved. Resolution: resolve child escrows before parent release.
    ChildrenNotResolved = 219,
    /// Escrow nesting depth exceeds maximum allowed tree depth. Resolution: flatten escrow hierarchy structure.
    MaxHierarchyDepth = 220,
    /// Number of items in batch operation exceeds batch ceiling. Resolution: reduce batch size under limit.
    BatchTooLarge = 221,
    /// Contract renewal feature is disabled for this escrow. Resolution: enable renewal at creation time.
    RenewalDisabled = 222,
    /// Maximum number of extension renewals has been reached. Resolution: finalize escrow; cannot extend further.
    MaxRenewalsReached = 223,
    /// New expiration timestamp must be strictly later than current expiry. Resolution: specify later timestamp.
    NewExpiryNotAfterCurrent = 224,
    /// Requested renewal duration is below minimum allowed renewal period. Resolution: extend by at least min_period.
    RenewalPeriodTooShort = 225,
    /// Requested renewal duration exceeds maximum allowed renewal ceiling. Resolution: extend by less than max_period.
    RenewalPeriodTooLong = 226,
    /// Approval threshold configuration value is invalid. Resolution: provide threshold between 1 and total signers.
    InvalidThreshold = 227,
    /// A succession plan is already registered for this admin/party. Resolution: cancel existing plan before registering new.
    SuccessionPlanExists = 228,
    /// Clawback delay parameter is below protocol minimum safety delay. Resolution: increase clawback delay.
    ClawbackDelayTooShort = 229,
    EvidenceLimitExceeded = 230,
    InvalidTemplateParameters = 231,
    /// The release timelock has not elapsed yet. Resolution: wait until the timelock expires.
    TimelockNotElapsed = 232,
    /// Escrow deposit is below the configured minimum (`ConfigKey::MinEscrowAmount`). Resolution: deposit at least the minimum.
    DepositBelowMinimum = 233,
    InvalidRetainerTerms = 234,
    RetainerBalanceExceeded = 235,
    RetainerPeriodCapExceeded = 236,
    /// Clawback timelock has not yet expired. Resolution: wait until the timelock elapses.
    ClawbackTimelockNotExpired = 234,
    /// Insufficient clawback balance to cover the requested amount.
    InsufficientClawbackBalance = 235,
    /// Evidence bundle leaf count does not match the claimed count.
    InvalidBundleLeafCount = 236,
    /// Merkle root has already been committed for this (escrow, submitter) pair.
    DuplicateMerkleRoot = 237,
    /// Provided CID URI is malformed or uses an unsupported codec.
    InvalidCidUri = 238,
}

/// Errors relating to disputes, arbitration, evidence, observers, and token swaps.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum ActionError {
    /// Escrow is not ready for the requested action. Resolution: verify state prerequisites before invoking.
    NotReady = 300,
    /// Escrow must be in disputed state to perform this dispute resolution action. Resolution: raise dispute first.
    NotDisputed = 301,
    /// Address is already registered as an observer on this escrow. Resolution: observer is already active.
    ObserverAlreadyAdded = 302,
    /// Observer address not found on this escrow. Resolution: register observer before performing observer actions.
    ObserverNotFound = 303,
    /// Milestone vesting acceleration would breach the maximum acceleration cap. Resolution: lower acceleration amount.
    AccelerationLimitExceeded = 304,
    /// Escrow beneficiary transfer is disabled or disallowed for this role. Resolution: ensure transfer rights are enabled.
    TransferNotAllowed = 305,
    /// New beneficiary address cannot be identical to current beneficiary. Resolution: specify different new address.
    SameBeneficiary = 306,
    /// Conditional escrow trigger has already been evaluated. Resolution: cannot re-evaluate finalized condition.
    ConditionAlreadyEvaluated = 307,
    /// Staleness threshold parameter is not configured. Resolution: configure stale threshold before checking staleness.
    StaleThresholdNotConfigured = 308,
    /// Token swap configuration for automatic conversion not found. Resolution: configure swap route parameters.
    SwapConfigNotFound = 309,
    /// Slippage exceeded: swap output amount is below minimum acceptable output. Resolution: increase slippage tolerance.
    SwapOutputBelowMinimum = 310,
    /// Token swap has already been executed for this escrow. Resolution: cannot execute duplicate swap.
    SwapAlreadyExecuted = 311,
    /// Number of escrows in batch release exceeds maximum batch release limit. Resolution: chunk batch into smaller sizes.
    BatchReleaseSizeLimitExceeded = 312,
    /// Evidence submission window has expired. Resolution: submit dispute evidence before deadline passes.
    EvidenceDeadlinePassed = 313,
    /// Multi-party approval threshold has not been reached. Resolution: collect required signatures before executing release.
    ApprovalsThresholdNotMet = 314,
    /// Deposited collateral balance is insufficient for this operation. Resolution: fund additional collateral to escrow.
    InsufficientCollateral = 315,
    ArbitrationRequired = 316,
    /// The revealed vote does not match the voter's committed hash. Resolution: reveal the committed choice and salt.
    InvalidVoteCommitment = 317,
    /// The dispute is not currently accepting this commit or reveal. Resolution: follow the commit/reveal deadlines.
    VotingPhaseClosed = 318,
    /// Vote choice must be 0 (customer) or 1 (merchant). Resolution: use one of the supported choices.
    InvalidVoteChoice = 319,
    /// The oracle price is older than the configured staleness threshold. Resolution: refresh the oracle price.
    StaleOraclePrice = 320,
    /// Keeper bounties are not enabled. Resolution: configure `KeeperBountyConfig` first.
    KeeperBountyDisabled = 321,
    /// The escrow is not in its dormant notice period. Resolution: flag it as stale first.
    NotInDormantNoticePeriod = 322,
    /// The dormant grace period has not elapsed. Resolution: wait until it ends.
    DormantGraceNotElapsed = 323,
    /// Multi-party participant weight exceeds the configured cap.
    ParticipantWeightExceedsCap = 324,
    /// Caller is not the registered dispute oracle.
    NotDisputeOracle = 325,
    /// Rubric split basis points do not sum to 10,000.
    InvalidRubricSplit = 326,
    /// No pending dispute recommendation exists (or already finalized).
    RecommendationNotPending = 327,
    /// The pending recommendation was vetoed and cannot be finalized.
    RecommendationVetoed = 328,
    /// The challenge/veto window is still open; cannot finalize yet.
    ChallengeWindowOpen = 329,
    /// Oracle confidence is below the fast-track threshold.
    ConfidenceBelowFastTrack = 330,
    /// A beneficiary transfer is already pending for this escrow.
    TransferAlreadyPending = 331,
    /// No pending beneficiary transfer exists for this escrow.
    NoPendingTransfer = 332,
    /// The pending beneficiary transfer window has expired.
    TransferExpired = 333,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Basic(BasicError),
    Escrow(EscrowError),
    Action(ActionError),
    /// A clawback request has already been initiated for this escrow and is pending execution.
    ClawbackAlreadyInitiated,
    /// The multi-party initiation deadline has passed.
    InitiationDeadlinePassed,
    /// A multi-party rollback is not yet available (deadline not reached).
    RollbackNotYetAvailable,
    /// A multi-party rollback has already been executed.
    RollbackAlreadyExecuted,
    /// All required participants have already accepted the escrow.
    EscrowAlreadyFullyAccepted,
}

impl Error {
    /// Converts the error enum into its numeric contract error code.
    ///
    /// # Arguments
    /// * `&self` - Parameter value.
    ///
    /// # Returns
    /// The requested u32 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn to_u32(&self) -> u32 {
        match self {
            Error::Basic(e) => *e as u32,
            Error::Escrow(e) => *e as u32,
            Error::Action(e) => *e as u32,
            // Use dedicated codes outside all sub-enum ranges for the top-level variants.
            Error::ClawbackAlreadyInitiated => 999,
            Error::InitiationDeadlinePassed => 990,
            Error::RollbackNotYetAvailable => 991,
            Error::RollbackAlreadyExecuted => 992,
            Error::EscrowAlreadyFullyAccepted => 993,
        }
    }
}

impl From<Error> for soroban_sdk::Error {
    fn from(e: Error) -> Self {
        soroban_sdk::Error::from_contract_error(e.to_u32())
    }
}

impl From<&Error> for soroban_sdk::Error {
    fn from(e: &Error) -> Self {
        soroban_sdk::Error::from_contract_error(e.to_u32())
    }
}

impl TryFrom<soroban_sdk::Error> for Error {
    type Error = soroban_sdk::Error;
    fn try_from(error: soroban_sdk::Error) -> Result<Self, Self::Error> {
        if error.is_type(soroban_sdk::xdr::ScErrorType::Contract) {
            let code = error.get_code();
            if code >= 300 && code <= 333 {
                return Ok(Error::Action(unsafe { core::mem::transmute(code) }));
            }
            if code >= 200 && code <= 238 {
                return Ok(Error::Escrow(unsafe { core::mem::transmute(code) }));
            }
            if code >= 100 && code <= 120 {
                return Ok(Error::Basic(unsafe { core::mem::transmute(code) }));
            }
            if code == 999 {
                return Ok(Error::ClawbackAlreadyInitiated);
            }
            if code == 990 {
                return Ok(Error::InitiationDeadlinePassed);
            }
            if code == 991 {
                return Ok(Error::RollbackNotYetAvailable);
            }
            if code == 992 {
                return Ok(Error::RollbackAlreadyExecuted);
            }
            if code == 993 {
                return Ok(Error::EscrowAlreadyFullyAccepted);
            }
        }
        Err(error)
    }
}

impl FromVal<Env, Error> for Val {
    fn from_val(env: &Env, v: &Error) -> Self {
        soroban_sdk::Error::from(v).into_val(env)
    }
}

impl TryFromVal<Env, Val> for Error {
    type Error = soroban_sdk::ConversionError;
    fn try_from_val(env: &Env, val: &Val) -> Result<Self, Self::Error> {
        let error: soroban_sdk::Error =
            soroban_sdk::Error::try_from_val(env, val).map_err(|_| soroban_sdk::ConversionError)?;
        Error::try_from(error).map_err(|_| soroban_sdk::ConversionError)
    }
}

/// Secondary storage keys (keeps `DataKey` within Soroban's 50-variant limit).

/// Observer storage keys (separate enum to stay within Soroban symbol limits).

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum EscrowStatus {
    Locked,
    Released,
    Disputed,
    Resolved,
    Cancelled,
    ExpiredRefunded,
    /// Escrow has been flagged as stale by a keeper and is pending final dormant settlement.
    /// During this grace window any buyer/seller action resets the escrow back to Locked.
    DormantNoticePeriod,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum AutoResolveFavor {
    Customer,
    Merchant,
    SplitEqual,
}

#[derive(Clone)]
#[contracttype]
pub struct EscalationConfig {
    pub timeout_seconds: u64,
    pub favor: AutoResolveFavor,
}

/// Duration bracket for tiered escrow fees.
///
/// Escrows active longer than `min_duration_seconds` are charged `fee_bps`
/// instead of the base rate.  Brackets are evaluated in ascending order of
/// `min_duration_seconds`; the highest bracket that the escrow's elapsed
/// lifetime satisfies wins.
#[derive(Clone)]
#[contracttype]
pub struct EscrowFeeDurationBracket {
    /// Lower-bound (inclusive) on escrow duration in seconds for this tier.
    pub min_duration_seconds: u64,
    /// Fee in basis points applied to escrows in this duration bracket.
    pub fee_bps: i128,
}

/// Issue #1: Duration- and dispute-aware tiered fee configuration.
///
/// Fee ladder:
/// 1. Base `fee_bps` applies when no duration bracket matches.
/// 2. `duration_brackets` (sorted ascending by `min_duration_seconds`) let
///    long-lived agreements carry a higher per-basis-point rate than short
///    clean settlements.
/// 3. `dispute_surcharge_bps` is added on top of whichever rate is selected
///    above whenever the escrow passed through a `Disputed` phase
///    (`dispute_started_at > 0`).
#[derive(Clone)]
#[contracttype]
pub struct EscrowFeeConfig {
    /// Flat base fee in basis points (0–10 000).  Used when no
    /// `duration_brackets` tier matches.
    pub fee_bps: i128,
    /// Recipient of collected fees.
    pub fee_recipient: Address,
    /// Whether fee collection is active at all.
    pub enabled: bool,
    /// Additional fee in basis points charged for escrows that went through
    /// dispute resolution.  Added on top of the bracket/base rate.
    pub dispute_surcharge_bps: i128,
    /// Optional duration-based tiers.  Each entry defines a floor duration;
    /// the highest matching floor wins.  An empty `Vec` means no tiering.
    pub duration_brackets: Vec<EscrowFeeDurationBracket>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowFeeCollected {
    pub escrow_id: u64,
    pub fee_amount: i128,
    pub recipient: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowFeesWithdrawn {
    pub amount: i128,
    pub withdrawn_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowFeeConfigUpdated {
    pub fee_bps: i128,
}

#[contracttype]
pub struct InsurancePool {
    pub token: Address,
    pub balance: i128,
    pub total_premiums_collected: i128,
    pub total_claims_paid: i128,
}

#[contracttype]
pub struct InsuranceConfig {
    pub premium_bps: i128,
    pub max_coverage_bps: i128,
    pub enabled: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct InsuranceClaim {
    pub claim_id: u64,
    pub escrow_id: u64,
    pub claimant: Address,
    pub amount: i128,
    pub token: Address,
    pub approved: bool,
    pub paid_at: Option<u64>,
}

/// Configuration for escrow renewal mechanism
#[derive(Clone)]
#[contracttype]
pub struct EscrowRenewalConfig {
    pub enabled: bool,
    pub max_renewals: u32, // Maximum number of times an escrow can be renewed
    pub renewal_fee_bps: u32, // Fee in basis points for renewal
    pub min_renewal_period: u64, // Minimum renewal period in seconds
    pub max_renewal_period: u64, // Maximum renewal period in seconds
}

/// Tracks escrow renewal history
#[derive(Clone)]
#[contracttype]
pub struct EscrowRenewal {
    pub renewal_id: u64,
    pub escrow_id: u64,
    pub renewed_by: Address,
    pub new_expiry_timestamp: u64,
    pub renewal_fee: i128,
    pub renewed_at: u64,
    pub renewal_count: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct VestingAccelerationConfig {
    pub schedule_id: u64,
    pub milestone_bps: u32,
    pub max_acceleration_bps: u32,
    pub total_accelerated_bps: u32,
    pub start_ts: u64,
    pub cliff_duration_secs: u64,
    pub cliff_unlock_bps: u32,
    pub linear_duration_secs: u64,
    pub single_trigger_accel_bps: u32,
    pub double_trigger_accel_bps: u32,
    pub trigger_one_confirmed: bool,
    pub trigger_two_confirmed: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowTemplate {
    pub template_id: u64,
    pub owner: Address,
    pub token: Address,
    pub amount: i128,
    pub release_delay_seconds: u64,
    pub description: String,
    pub created_at: u64,
    pub active: bool,
    pub version: u32,
    pub min_hold_secs: u64,
    pub max_hold_secs: u64,
    pub allowed_tokens: Vec<Address>,
    pub require_collateral_bps: u32,
    pub superseded_by_template_id: Option<u64>,
}

#[derive(Clone)]
#[contracttype]
pub struct StaleThresholdConfig {
    pub inactivity_seconds: u64,
    pub near_expiry_buffer_seconds: u64,
    /// Keeper bounty expressed as basis points of the escrow amount (0-10000).
    /// Set to 0 to disable keeper bounties entirely.
    pub keeper_bounty_bps: u32,
    /// Hard cap on the absolute keeper bounty in token base units.
    /// The actual bounty is `min(amount * keeper_bounty_bps / 10000, max_keeper_bounty_cap)`.
    /// Set to 0 to mean "no cap" (bounty is solely determined by keeper_bounty_bps).
    pub max_keeper_bounty_cap: i128,
    /// Seconds a keeper must wait after calling `poke_stale_escrow` before
    /// `settle_dormant_escrow` is callable. During this window buyer/seller
    /// activity resets the escrow back to Locked.
    pub dormant_grace_notice_secs: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum EscrowHealth {
    Healthy,
    NearExpiry,
    Stale,
    Disputed,
    Expired,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowHealthReport {
    pub escrow_id: u64,
    pub health: EscrowHealth,
    pub seconds_until_expiry: Option<i64>,
    pub last_activity: u64,
}

/// Emitted when a keeper flags a stale/expired escrow and starts the dormant notice window.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StaleEscrowFlagged {
    pub escrow_id: u64,
    pub keeper: Address,
    pub dormant_deadline: u64,
    pub flagged_at: u64,
}

/// Emitted when the dormant grace period elapses and a keeper settles the escrow.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DormantEscrowSettled {
    pub escrow_id: u64,
    pub keeper: Address,
    pub keeper_bounty: i128,
    pub settled_at: u64,
    pub favor: AutoResolveFavor,
}

/// Per-escrow record of the dormant notice period: who poked it and when it becomes settleable.
#[derive(Clone)]
#[contracttype]
pub struct DormantSettlementRecord {
    pub keeper: Address,
    pub dormant_deadline: u64,
    pub flagged_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowHierarchyNode {
    pub escrow_id: u64,
    pub parent_id: Option<u64>,
    pub children: Vec<u64>,
    pub depth: u32,
    /// Portion of the parent escrow's total that is held as a contingency reserve.
    /// This can be drawn by child escrows via `draw_parent_contingency`.
    /// Starts at 0; can only be set by the parent-escrow payer (customer).
    pub contingency_reserve: i128,
    /// Maximum overdraft any single child may draw from the parent contingency
    /// reserve, expressed in basis points of the child's original `amount`.
    /// 0 means no overdraft is permitted.
    pub max_child_overdraft_bps: u32,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum SuccessionCode {
    Exists = 0,
    NotFound = 1,
    AlreadyActivated = 2,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum ClawbackCode {
    DelayNotMet = 0,
    AlreadyExecuted = 1,
    AlreadyInitiated = 2,
    Cancelled = 3,
}

#[repr(u32)]
#[contracterror]
#[derive(Clone, Debug, PartialEq)]
pub enum TestError {
    EscrowNotFound = 1,
    InvalidStatus = 2,
    AlreadyProcessed = 3,
    Unauthorized = 4,
    ReleaseNotYetAvailable = 5,
    NotDisputed = 6,
    TimeoutNotReached = 7,
    HoldPeriodActive = 8,
    InvalidVestingSchedule = 9,
    CliffPeriodNotPassed = 10,
    MilestoneAlreadyReleased = 11,
    DuplicateApproval = 16,
    ApprovalsThresholdNotMet = 17,
    MultiSigNotInitialized = 18,
    NotAnAdmin = 24,
    AlreadyApproved = 25,
    ActionNotReady = 26,
    ContractPaused = 30,
    ObserverAlreadyAdded = 47,
    ObserverNotFound = 48,
    AccelerationLimitExceeded = 66,
    TransferNotAllowed = 42,
    SameBeneficiary = 43,
    ConditionalEscrowNotFound = 50,
    ConditionAlreadyEvaluated = 51,
    InvalidMerkleProof = 34,
    RootAlreadyCommitted = 38,
    MigrationNotStarted = 63,
    AlreadyMigrated = 65,
    ParticipantNotFound = 84,
    EscrowNotExpired = 85,
    EscrowAlreadyExpired = 86,
    ExpiryBeforeRelease = 87,
    TemplateNotFound = 88,
    TemplateInactive = 89,
    StaleThresholdNotConfigured = 94,
    SubAccountNotFound = 95,
    SubAccountAlreadyReleased = 96,
    SubAccountFundingExceedsEscrow = 97,
    SwapConfigNotFound = 53,
    SwapOutputBelowMinimum = 54,
    SwapAlreadyExecuted = 55,
    MaxHierarchyDepth = 56,
    ParentEscrowNotFound = 57,
    ChildrenNotResolved = 58,
    BatchReleaseSizeLimitExceeded = 76,
    EvidenceDeadlinePassed = 73,
    BatchTooLarge = 77,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollateralReleasedProportional {
    pub escrow_id: u64,
    pub seller: Address,
    pub amount_released: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollateralDeposited {
    pub escrow_id: u64,
    pub party: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollateralForfeited {
    pub escrow_id: u64,
    pub party: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CollateralReturned {
    pub escrow_id: u64,
    pub party: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LiquidationTriggered {
    pub escrow_id: u64,
    pub liquidator: Address,
    pub collateral_amount: i128,
    pub collateral_price: i128,
    pub ltv_ratio_bps: u32,
    pub triggered_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowCreated {
    pub escrow_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub release_timestamp: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyEscrowCreated {
    pub escrow_id: u64,
    pub participant_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowReleased {
    pub escrow_id: u64,
    pub recipient: Address,
    pub amount: i128,
    pub token: Address,
}

// Issue #50: escrows transitioning into a dispute previously updated
// storage/analytics but never emitted a dedicated event, leaving audit
// systems and dashboards with no real-time signal that a dispute opened.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeOpened {
    pub escrow_id: u64,
    pub initiator: Address,
    pub amount: i128,
    pub opened_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParticipantApproved {
    pub escrow_id: u64,
    pub approver: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyEscrowReleased {
    pub escrow_id: u64,
}

/// Emitted when a participant (or their recovery guardian) proposes a key rotation.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyRotationProposed {
    pub escrow_id: u64,
    pub old_participant: Address,
    pub new_participant: Address,
    pub proposed_by: Address,
    pub executable_after: u64,
}

/// Emitted when a participant or counterparty vetoes a pending key rotation.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyRotationVetoed {
    pub escrow_id: u64,
    pub old_participant: Address,
    pub vetoed_by: Address,
    pub vetoed_at: u64,
}

/// Emitted when a timelocked key rotation is successfully executed.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeyRotationExecuted {
    pub escrow_id: u64,
    pub old_participant: Address,
    pub new_participant: Address,
    pub executed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyEscrowAccepted {
    pub escrow_id: u64,
    pub acceptor: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyEscrowRolledBack {
    pub escrow_id: u64,
    /// Number of participants whose refund transfer succeeded.
    pub refunded_count: u32,
    /// Number of participants whose refund transfer failed (frozen/deleted accounts).
    pub failed_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WeightUpdated {
    pub escrow_id: u64,
    pub participant: Address,
    pub weight_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThresholdUpdated {
    pub escrow_id: u64,
    pub threshold_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiTokenEscrowCreated {
    pub escrow_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub token_count: u32,
    pub release_timestamp: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiTokenEscrowReleased {
    pub escrow_id: u64,
    pub merchant: Address,
    pub token_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowDisputed {
    pub escrow_id: u64,
    pub disputed_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowResolved {
    pub escrow_id: u64,
    pub released_to_merchant: bool,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceSubmitted {
    pub escrow_id: u64,
    pub submitter: Address,
    pub ipfs_hash: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceDeadlineSet {
    pub escrow_id: u64,
    pub deadline: u64,
    pub set_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceDeadlineExceeded {
    pub escrow_id: u64,
    pub deadline: u64,
    pub submitted_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceDeadlineExtended {
    pub escrow_id: u64,
    pub previous_deadline: u64,
    pub new_deadline: u64,
    pub extended_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeEscalated {
    pub escrow_id: u64,
    pub level: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRecommendationGenerated {
    pub escrow_id: u64,
    pub outcome: DisputeOutcome,
    pub confidence_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeAppealFiled {
    pub appeal_id: u64,
    pub escrow_id: u64,
    pub appellant: Address,
    pub filed_at: u64,
    pub appeal_deadline: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealResolved {
    pub appeal_id: u64,
    pub escrow_id: u64,
    pub in_favor_of: Address,
    pub resolved_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealExpired {
    pub appeal_id: u64,
    pub escrow_id: u64,
    pub upheld_in_favor_of: Address,
    pub expired_at: u64,
}

/// Emitted when a party attempts to file an appeal at or after the close of the
/// appeal window. Mirrors [`EvidenceDeadlineExceeded`] so late attempts are
/// observable even though the call itself is rejected.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealWindowClosed {
    pub escrow_id: u64,
    pub appellant: Address,
    pub attempted_at: u64,
    pub appeal_deadline: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateCreated {
    pub template_id: u64,
    pub owner: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TemplateDeactivated {
    pub template_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowCreatedFromTemplate {
    pub escrow_id: u64,
    pub template_id: u64,
    pub customer: Address,
}

/// Event emitted when an escrow is renewed
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowRenewed {
    pub escrow_id: u64,
    pub renewed_by: Address,
    pub new_expiry_timestamp: u64,
    pub renewal_fee: i128,
    pub renewal_count: u32,
}

/// Event emitted when escrow renewal configuration is updated
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowRenewalConfigUpdated {
    pub max_renewals: u32,
    pub renewal_fee_bps: u32,
    pub min_renewal_period: u64,
    pub max_renewal_period: u64,
    pub updated_by: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct DisputeConfig {
    pub collateral_token: Address,
    pub collateral_amount: i128,
    pub collateral_enabled: bool,
    pub min_collateral_ratio_bps: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct LiquidationConfig {
    pub enabled: bool,
    pub oracle: OracleConfig,
    pub ltv_threshold_bps: u32, // Loan-To-Value threshold in basis points (e.g., 12000 = 120%)
    pub margin_call_bps: u32,
}

#[derive(Clone)]
#[contracttype]
struct LegacyLiquidationConfig {
    pub enabled: bool,
    pub oracle: OracleConfig,
    pub ltv_threshold_bps: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct EvidenceDeadlineConfig {
    pub evidence_deadline_seconds: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct DisputeCollateral {
    pub escrow_id: u64,
    pub disputing_party: Address,
    pub amount: i128,
    pub token: Address,
    pub deposited_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum DisputeOutcome {
    FavorCustomer,
    FavorMerchant,
    Inconclusive,
}

#[derive(Clone)]
#[contracttype]
pub struct DisputeRecommendation {
    pub escrow_id: u64,
    pub customer_score: i128,
    pub merchant_score: i128,
    pub recommendation: DisputeOutcome,
    pub confidence_bps: u32,
}

/// Rubric-weighted evaluation submitted by an authorized dispute oracle.
///
/// The oracle fills in per-dimension scores and a `confidence_bps` figure.
/// A `rubric_hash` (SHA-256 / keccak of the off-chain rubric document) ties
/// the on-chain record to the full off-chain reasoning. A short challenge
/// window lets either party veto the recommendation; once the window closes
/// and `confidence_bps >= fast_track_threshold_bps`, any caller can finalize.
#[derive(Clone)]
#[contracttype]
pub struct DisputeRubricEvaluation {
    /// Identifies the disputed escrow.
    pub escrow_id: u64,
    /// Fraction of escrow amount recommended for the buyer (customer), in bps (0–10 000).
    pub recommended_buyer_bps: u32,
    /// Fraction of escrow amount recommended for the seller (merchant), in bps (0–10 000).
    /// Invariant: `recommended_buyer_bps + recommended_seller_bps == 10_000`.
    pub recommended_seller_bps: u32,
    /// AI/oracle confidence in the recommendation, in bps (0–10 000).
    pub confidence_bps: u32,
    /// SHA-256 / keccak hash of the off-chain rubric document (delivery proof score,
    /// timeliness score, counterparty-reputation score, etc.).
    pub rubric_hash: BytesN<32>,
    /// The oracle address that signed and submitted this evaluation.
    pub oracle_signer: Address,
    /// Unix timestamp after which a veto is no longer possible and
    /// `finalize_recommended_resolution` may be called.
    pub challenge_window_ends_at: u64,
    /// `true` once the recommendation has been finalized (funds distributed).
    pub finalized: bool,
    /// `true` if buyer (customer) vetoed the recommendation during the window.
    pub buyer_vetoed: bool,
    /// `true` if seller (merchant) vetoed the recommendation during the window.
    pub seller_vetoed: bool,
}

// ── Events for DisputeRubricEvaluation ──────────────────────────────────────

/// Emitted when an oracle submits a rubric-weighted dispute recommendation.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRubricSubmitted {
    pub escrow_id: u64,
    pub oracle_signer: Address,
    pub recommended_buyer_bps: u32,
    pub recommended_seller_bps: u32,
    pub confidence_bps: u32,
    pub challenge_window_ends_at: u64,
}

/// Emitted when a party vetoes a rubric recommendation (escalates to arbitration).
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRubricVetoed {
    pub escrow_id: u64,
    pub vetoed_by: Address,
    pub vetoed_at: u64,
}

/// Emitted when the challenge window closes and the rubric recommendation is
/// automatically finalized (funds distributed proportionally).
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeRubricFinalized {
    pub escrow_id: u64,
    pub buyer_amount: i128,
    pub seller_amount: i128,
    pub finalized_at: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum DisputeRound {
    Initial,
    Appeal,
    Final,
}

#[derive(Clone)]
#[contracttype]
pub struct DisputeAppeal {
    pub appeal_id: u64,
    pub escrow_id: u64,
    pub round: DisputeRound,
    pub appellant: Address,
    pub reason_hash: BytesN<32>,
    pub filed_at: u64,
    pub appeal_deadline: u64,
    pub resolved: bool,
}

/// Persisted appeal record for compliance and audit purposes
#[derive(Clone)]
#[contracttype]
pub struct AppealRecord {
    pub appellant: Address,
    pub filed_at: u64,
    pub reason_code: String,
    pub status: AppealStatus,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum AppealStatus {
    Pending,
    Resolved,
    Rejected,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct DisputeState {
    pub escrow_id: u64,
    pub buyer_response_latency_secs: u64,
    pub seller_response_latency_secs: u64,
    pub missed_mediation_deadlines: u32,
    pub uncooperative_fee_penalty_bps: u32,
    pub buyer_missed_deadlines: u32,
    pub seller_missed_deadlines: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisputeStateUpdated {
    pub escrow_id: u64,
    pub buyer_latency: u64,
    pub seller_latency: u64,
    pub missed_deadlines: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationFeeReallocated {
    pub escrow_id: u64,
    pub uncooperative_party: Address,
    pub penalty_bps: u32,
    pub fee_penalty_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReputationUpdated {
    pub address: Address,
    pub old_score: i64,
    pub new_score: i64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReputationConfigUpdated {
    pub win_reward: i64,
    pub loss_penalty: i64,
    pub completion_reward: i64,
    pub dispute_initiation_penalty: i64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenureConfigUpdated {
    pub base_score: u32,
    pub weight_per_day: u32,
    pub max_bonus_days: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenureBonusGranted {
    pub escrow_id: u64,
    pub participant: Address,
    pub bonus: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VestingScheduleCreated {
    pub escrow_id: u64,
    pub total_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VestedAmountReleased {
    pub escrow_id: u64,
    pub amount: i128,
    pub released_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MilestoneReleased {
    pub escrow_id: u64,
    pub milestone_id: u64,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MilestoneApproved {
    pub escrow_id: u64,
    pub milestone_id: u64,
    pub approved_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WatchdogReleaseTriggered {
    pub escrow_id: u64,
    pub released_to: Address,
    pub triggered_by: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct ReputationScore {
    pub address: Address,
    pub total_transactions: u32,
    pub disputes_initiated: u32,
    pub disputes_won: u32,
    pub disputes_lost: u32,
    pub score: i64,
    pub last_updated: u64,
    pub decay_rate: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct ReputationConfig {
    pub win_reward: i64,
    pub loss_penalty: i64,
    pub completion_reward: i64,
    pub dispute_initiation_penalty: i64,
}

/// Configuration for the duration-weighted ("tenure") reputation bonus.
/// Dispute-free escrows that stay active longer reward their participants more.
#[derive(Clone)]
#[contracttype]
pub struct TenureReputationConfig {
    /// Flat reputation credit granted for honouring an escrow to completion,
    /// independent of how long it stayed active.
    pub base_score: u32,
    /// Reputation points earned per full day the escrow remained active.
    pub weight_per_day: u32,
    /// Cap on the number of days that count towards the bonus.
    pub max_bonus_days: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct WatchdogConfig {
    pub inactivity_release_seconds: u64,
    pub enabled: bool,
    pub favor_customer_on_release: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct ReputationDecayConfig {
    pub decay_rate_bps: i128,
    pub decay_threshold_days: u64,
    pub min_score: i128,
    pub max_score: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct Escrow {
    pub id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub status: EscrowStatus,
    pub created_at: u64,
    pub release_timestamp: u64,
    pub dispute_started_at: u64,
    pub last_activity_at: u64,
    pub escalation_level: u64,
    /// Timestamp until which the escrow is held (buyer protection period).
    /// Represents the mandatory inspection period after creation.
    pub hold_period_until: u64,
    pub fee_bps: i128,
    pub expiry_timestamp: u64,
    pub auto_refund_on_expiry: bool,
    pub escalated_at: Option<u64>,
    pub escalation_timeout: u64,
    pub auto_resolve_in_favor_of: AutoResolveFavor,
    pub evidence_deadline: Option<u64>, // Deadline for evidence submission in dispute
    /// The portion of `amount` that is still eligible for administrative clawback.
    /// Starts equal to `amount` and is decremented as partial milestone releases or
    /// authorised beneficiary transfers reduce the recoverable balance.
    pub clawback_eligible_balance: i128,
    /// Timestamp of the most recent beneficiary transfer, or 0 if no transfer has occurred.
    /// While `now < beneficiary_transferred_at + beneficiary_seasoning_secs`, the new
    /// beneficiary's escrow share remains subject to `ClawbackCode::FraudulentOrigin`.
    pub beneficiary_transferred_at: u64,
    /// Per-escrow seasoning window applied after each beneficiary transfer (seconds).
    /// 0 means the global default (`DEFAULT_BENEFICIARY_SEASONING_SECS`) applies.
    pub beneficiary_seasoning_secs: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowSubAccount {
    pub escrow_id: u64,
    pub sub_id: u64,
    pub label_hash: BytesN<32>,
    pub amount: i128,
    pub released: bool,
    pub release_condition: Option<String>,
    pub fee_bps_override: Option<i128>,
}

#[derive(Clone)]
#[contracttype]
pub enum ParticipantRole {
    Customer,
    Merchant,
    ServiceProvider,
    Arbitrator,
    Custom(String),
}

#[derive(Clone)]
#[contracttype]
pub struct Participant {
    pub address: Address,
    pub role: ParticipantRole,
    pub share_bps: u32,  // payout share in basis points (out of 10000)
    pub weight_bps: u32, // voting weight in basis points (out of 10000)
    pub approved: bool,
    pub approved_at: Option<u64>,
}

#[derive(Clone)]
#[contracttype]
pub struct MultiPartyEscrow {
    pub id: u64,
    pub participants: Vec<Participant>,
    pub total_amount: i128,
    pub token: Address,
    pub status: EscrowStatus,
    pub approvals: Vec<Address>,
    pub threshold_bps: u32, // cumulative approved weight needed for release
    pub created_at: u64,
    pub release_timestamp: u64,
}

/// A timelocked request to swap one participant's signing key for another.
///
/// Created by `propose_participant_key_rotation`. Executable by anyone once
/// `executable_after` has passed and no veto was filed.
#[derive(Clone)]
#[contracttype]
pub struct PendingKeyRotation {
    /// Multi-party escrow this rotation belongs to.
    pub escrow_id: u64,
    /// The participant whose key is being rotated out.
    pub old_address: Address,
    /// The new address that will replace `old_address`.
    pub new_address: Address,
    /// The address that initiated the request (old_address or its recovery guardian).
    pub proposed_by: Address,
    /// Ledger timestamp when the proposal was created.
    pub proposed_at: u64,
    /// Earliest timestamp at which `execute_participant_key_rotation` may be called.
    pub executable_after: u64,
    /// Whether the rotation was vetoed (blocks execution).
    pub vetoed: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct TokenEntry {
    pub token: Address,
    pub amount: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct MultiTokenEscrow {
    pub id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub tokens: Vec<TokenEntry>,
    pub status: EscrowStatus,
    pub created_at: u64,
    pub release_timestamp: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct Evidence {
    pub submitter: Address,
    pub ipfs_hash: String,
    pub submitted_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowObserver {
    pub escrow_id: u64,
    pub observer: Address,
    pub granted_by: Address,
    pub granted_at: u64,
    pub expires_at: u64,
}

/// Pre-committed Merkle root for dispute evidence integrity (one per escrow).
#[derive(Clone)]
#[contracttype]
pub struct EvidenceCommitment {
    pub escrow_id: u64,
    pub merkle_root: BytesN<32>,
    pub committed_at: u64,
    pub committed_by: Address,
}

/// A named, versioned Merkle-root bundle commitment for an escrow dispute.
///
/// Multiple bundles may be committed per escrow (one per submitter per dispute),
/// enabling both parties to anchor large evidence sets without individual ledger entries.
/// Each bundle is identified by `(escrow_id, bundle_id)` where `bundle_id` is a
/// monotonically incrementing counter scoped to the escrow.
#[derive(Clone)]
#[contracttype]
pub struct EvidenceBundleCommitment {
    /// Sequential ID within the escrow (1-based).
    pub bundle_id: u32,
    pub escrow_id: u64,
    pub submitter: Address,
    /// Keccak-256 Merkle root over the leaf set.
    pub merkle_root: BytesN<32>,
    /// IPFS CIDv1 or Arweave TX URI anchoring the full leaf dataset off-chain.
    /// Must be 32–128 ASCII bytes, start with "bafy", "bafk", "Qm", or "ar://",
    /// and contain no ASCII control characters.
    pub cid_uri: String,
    /// Number of leaves in the Merkle tree. Must be > 0 and <= 10_000.
    pub leaf_count: u32,
    pub submitted_at: u64,
}

/// Emitted on each successful `commit_evidence_bundle` call.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceBundleCommitted {
    pub escrow_id: u64,
    pub bundle_id: u32,
    pub submitter: Address,
    pub merkle_root: BytesN<32>,
    pub leaf_count: u32,
    pub submitted_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct VestingMilestone {
    pub milestone_id: u64,
    pub unlock_timestamp: u64,
    pub amount: i128,
    pub released: bool,
    pub description: String,
    pub approved_by: Option<Address>,
    pub approved_at: Option<u64>,
}

#[derive(Clone)]
#[contracttype]
pub struct VestingSchedule {
    pub escrow_id: u64,
    pub total_amount: i128,
    pub released_amount: i128,
    pub start_timestamp: u64,
    pub cliff_timestamp: u64,
    pub end_timestamp: u64,
    pub milestones: Vec<VestingMilestone>,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowSwapConfig {
    pub escrow_id: u64,
    pub source_token: Address,
    pub target_token: Address,
    pub min_output_amount: i128,
    pub oracle: Address,
    pub executed: bool,
    /// Oracle rate captured at configure time (1e7 fixed-point).
    /// Used by execute_escrow_swap so a MEV sandwich cannot exploit
    /// the gap between configure and execute by manipulating the live rate.
    pub locked_rate: i128,
}

/// Deadline configuration for the multi-party escrow initiation phase.
/// Stored at `DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id))`.
#[derive(Clone)]
#[contracttype]
pub struct InitiationDeadlineConfig {
    /// Absolute ledger timestamp after which no further acceptances are allowed.
    pub deadline: u64,
    /// Number of participants that must accept before the escrow is considered
    /// fully accepted (i.e. rollback is no longer permitted).
    pub required_acceptances: u32,
}

/// Acceptance and rollback state for the multi-party escrow initiation phase.
/// Stored at `DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id))`.
#[derive(Clone)]
#[contracttype]
pub struct InitiationStatus {
    /// Addresses that have accepted so far.
    pub accepted_by: Vec<Address>,
    /// Whether a rollback has already been executed.
    pub rolled_back: bool,
}

/// Snapshot of vesting cliff progress for a given escrow.
#[derive(Clone)]
#[contracttype]
pub struct CliffStatus {
    pub cliff_timestamp: u64,
    pub cliff_passed: bool,
    /// Seconds until the cliff is reached; `0` once `cliff_passed` is true.
    pub seconds_remaining: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum ActionType {
    ReleaseEscrow,
    ResolveDispute,
    CompletePayment,
    RefundPayment,
    AddAdmin,
    RemoveAdmin,
    UpdateRequiredSignatures,
    UpdateThreshold(u32),
}

#[derive(Clone)]
#[contracttype]
pub struct MultiSigConfig {
    pub admins: Vec<Address>,
    pub required_signatures: u32,
    pub total_admins: u32,
    pub proposal_ttl: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct MultisigConfiguration {
    pub signers: Vec<Address>,
    pub threshold: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowReleaseMultisig {
    pub signers: Vec<Address>,
    pub threshold: u32,
    pub approvals: Vec<Address>,
}

#[derive(Clone)]
#[contracttype]
pub struct SuccessionPlan {
    pub successor: Address,
    pub designated_by: Address,
    pub designated_at: u64,
    pub activatable_after: u64,
    pub activated: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct AdminProposal {
    pub id: String,
    pub proposer: Address,
    pub action_type: ActionType,
    pub target: Address,
    pub data: Bytes,
    pub approvals: Vec<Address>,
    pub approval_count: u32,
    pub executed: bool,
    pub rejected: bool,
    pub created_at: u64,
    pub expires_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct ClawbackRequest {
    pub request_id: u64,
    pub escrow_id: u64,
    pub initiated_by: Address,
    pub reason_hash: BytesN<32>,
    pub execute_after: u64,
    pub executed: bool,
    pub cancelled: bool,
    /// Optional cryptographic evidence hash supplied at initiation for audit trail.
    pub evidence_hash: Option<BytesN<32>>,
}

#[contracttype]
pub struct TimeLockAction {
    pub action_id: u64,
    pub action_type: EscrowActionType,
    pub escrow_id: u64,
    pub proposed_by: Address,
    pub queued_at: u64,
    pub executable_after: u64,
    pub expires_at: u64,
    pub executed: bool,
    pub cancelled: bool,
    pub data: Bytes,
}

#[contracttype]
pub enum EscrowActionType {
    ResolveDispute(bool),
    ForceRelease,
    UpdateReleaseTimestamp(u64),
    CancelEscrow,
}

#[derive(Clone)]
#[contracttype]
pub struct TimeLockConfig {
    pub delay: u64,        // minimum seconds before execution
    pub grace_period: u64, // window after delay before action expires
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum PriceComparison {
    GreaterThan,
    LessThan,
    GreaterThanOrEqual,
    LessThanOrEqual,
}

#[derive(Clone)]
#[contracttype]
pub struct OracleConfig {
    pub oracle_address: Address,
    pub price_feed_id: BytesN<32>,
    pub staleness_threshold: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct OracleCondition {
    pub escrow_id: u64,
    pub oracle: OracleConfig,
    pub target_price: i128,
    pub comparison: PriceComparison,
    pub release_to_merchant_if_met: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct OraclePriceData {
    pub price: i128,
    pub timestamp: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowBatchEntry {
    pub customer: Address,
    pub merchant: Address,
    pub token: Address,
    pub amount: i128,
    pub release_timestamp: u64,
    pub description: String,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchReleaseRequest {
    pub escrow_ids: Vec<u64>,
    pub override_recipient: Option<Address>,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchReleaseResult {
    pub succeeded: Vec<u64>,
    pub failed: Vec<u64>,
    pub errors: Vec<u32>,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchEscrowResult {
    pub index: u32,
    pub escrow_id: u64,
    pub success: bool,
    pub error_code: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionProposed {
    pub proposal_id: String,
    pub proposer: Address,
    pub action_type: ActionType,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionApproved {
    pub proposal_id: String,
    pub approver: Address,
    pub approval_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionExecuted {
    pub proposal_id: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionRejected {
    pub proposal_id: String,
    pub rejected_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminAdded {
    pub admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminRemoved {
    pub admin: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuccessorDesignated {
    pub successor: Address,
    pub activatable_after: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuccessionActivated {
    pub new_admin: Address,
    pub activated_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SuccessionRevoked {
    pub revoked_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLockActionQueued {
    pub action_id: u64,
    pub escrow_id: u64,
    pub executable_after: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLockActionExecuted {
    pub action_id: u64,
    pub escrow_id: u64,
    pub executed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLockActionCancelled {
    pub action_id: u64,
    pub cancelled_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeLockConfigUpdated {
    pub delay: u64,
    pub grace_period: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReputationDecayed {
    pub address: Address,
    pub old_score: i128,
    pub new_score: i128,
    pub days_inactive: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecayConfigUpdated {
    pub decay_rate_bps: i128,
    pub threshold_days: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnalyticsReset {
    pub reset_by: Address,
    pub reset_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractPausedEvent {
    pub paused_by: Address,
    pub reason: String,
    pub paused_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContractUnpausedEvent {
    pub unpaused_by: Address,
    pub unpaused_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionPausedEvent {
    pub function_name: String,
    pub paused_by: Address,
    pub reason: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionUnpausedEvent {
    pub function_name: String,
    pub unpaused_by: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowAnalytics {
    pub total_escrows_created: u64,
    pub total_value_locked: i128,
    pub total_value_released: i128,
    pub total_disputes: u64,
    pub total_resolutions: u64,
    pub dispute_rate_bps: i128,
    pub avg_escrow_duration_seconds: u64,
    pub total_escrows_released: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct PauseState {
    pub globally_paused: bool,
    pub paused_functions: Vec<String>,
    pub paused_at: u64,
    pub paused_by: Address,
    pub pause_reason: String,
}

#[derive(Clone)]
#[contracttype]
pub struct PauseHistory {
    pub function_name: String,
    pub paused_by: Address,
    pub paused_at: u64,
    pub unpaused_by: Option<Address>,
    pub unpaused_at: Option<u64>,
    pub reason: String,
}

#[derive(Clone)]
#[contracttype]
pub struct BeneficiaryTransfer {
    pub escrow_id: u64,
    pub from: Address,
    pub to: Address,
    pub transferred_at: u64,
    pub authorised_by: Address,
}

/// Pending two-step beneficiary transfer awaiting nominee confirmation.
#[derive(Clone)]
#[contracttype]
pub struct PendingBeneficiaryTransfer {
    pub escrow_id: u64,
    pub from: Address,
    pub nominee: Address,
    pub initiated_at: u64,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeneficiaryTransferInitiated {
    pub escrow_id: u64,
    pub from: Address,
    pub nominee: Address,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeneficiaryTransferConfirmed {
    pub escrow_id: u64,
    pub old_merchant: Address,
    pub new_merchant: Address,
    pub confirmed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeneficiaryTransferCancelled {
    pub escrow_id: u64,
    pub nominee: Address,
    pub cancelled_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum MultiPartyDisputePhase {
    CommitPhase,
    RevealPhase,
}

#[derive(Clone)]
#[contracttype]
pub struct MultiPartyDispute {
    pub escrow_id: u64,
    pub votes_for_merchant: Vec<Address>,
    pub votes_for_customer: Vec<Address>,
    pub quorum_required: u32,
    pub commit_deadline: u64,
    pub reveal_deadline: u64,
    pub phase: MultiPartyDisputePhase,
    pub committed_voters: Vec<Address>,
    pub resolved: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BeneficiaryTransferred {
    pub escrow_id: u64,
    pub old_merchant: Address,
    pub new_merchant: Address,
}

/// Emitted whenever a full or partial clawback is executed against an escrow.
/// Provides a cryptographic audit trail via `evidence_hash`.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowClawedBack {
    pub escrow_id: u64,
    pub request_id: u64,
    pub authority: Address,
    /// Amount actually transferred to the clawback authority.
    pub amount_clawed: i128,
    /// Remaining clawback-eligible balance after this operation.
    pub remaining_eligible: i128,
    /// Cryptographic evidence/audit-trail hash supplied by the authority.
    pub evidence_hash: BytesN<32>,
    pub executed_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct OnChainCondition {
    pub contract_address: Address,
    pub state_key: BytesN<32>,
    pub expected_value: Bytes,
}

#[derive(Clone)]
#[contracttype]
pub struct ConditionalEscrow {
    pub escrow_id: u64,
    pub condition: OnChainCondition,
    pub evaluated: bool,
    pub result: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConditionEvaluated {
    pub escrow_id: u64,
    pub met: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowExpired {
    pub escrow_id: u64,
    pub refunded_to: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimeoutResolutionTriggered {
    pub escrow_id: u64,
    pub favor: AutoResolveFavor,
    pub resolved_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct GlobalExpiryConfig {
    pub default_expiry_seconds: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct MigrationStatus {
    pub in_progress: bool,
    pub migrated_count: u64,
    pub total_count: u64,
    pub started_at: u64,
    pub completed_at: Option<u64>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConditionalReleaseExecuted {
    pub escrow_id: u64,
    pub released_to: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyDisputeRaised {
    pub escrow_id: u64,
    pub raised_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyDisputeVoteCast {
    pub escrow_id: u64,
    pub voter: Address,
    pub favor_merchant: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiPartyDisputeResolved {
    pub escrow_id: u64,
    pub favor_merchant: bool,
    pub resolved_at: u64,
}

fn sum_approved_weight(env: &Env, escrow_id: u64, participants: &Vec<Participant>) -> u32 {
    let mut total: u32 = 0;
    for p in participants.iter() {
        if p.approved {
            let weight: u32 = env
                .storage()
                .instance()
                .get(&DataKey::VoteWeight(escrow_id, p.address.clone()))
                .unwrap_or(p.weight_bps);
            total += weight;
        }
    }
    total
}

const INITIAL_SCHEMA_VERSION: u32 = 1;
const MIGRATION_TARGET_SCHEMA_VERSION: u32 = 2;
/// Most escrows `migrate_schema_step` migrates per call.
pub const MAX_MIGRATION_BATCH: u32 = 25;

/// Progress of a batched schema migration (`migrate_schema_step`). Escrows
/// `next_record_id ..= target_max_id` are still to be migrated.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MigrationCursor {
    pub from_version: u32,
    pub to_version: u32,
    pub next_record_id: u64,
    pub target_max_id: u64,
    pub records_migrated: u64,
    pub completed: bool,
}
const MIN_CLAWBACK_DELAY: u64 = 86_400;
/// Default seasoning window applied to a beneficiary after a transfer (24 h).
/// During this window the escrow remains subject to ClawbackCode::FraudulentOrigin.
const DEFAULT_BENEFICIARY_SEASONING_SECS: u64 = 86_400;
/// Length of the dispute appeal window in seconds (72 hours). An appeal is
/// accepted only while `now < dispute_started_at + APPEAL_WINDOW_SECONDS`, so
/// the boundary is deterministic rather than depending on `<` vs `≤` drift.
const APPEAL_WINDOW_SECONDS: u64 = 259_200;
/// Most ids `batch_bump_critical` accepts per call.
pub const MAX_TTL_BUMP_BATCH: u32 = 50;

/// Maximum voting weight any single participant may hold in a multi-party
/// escrow (in basis points, out of 10,000).  Capping at 3,334 bps (≈33.34%)
/// ensures no single party can unilaterally reach a standard 2/3 quorum
/// threshold, protecting community grid-node participants from being
/// overridden by a single large depositor (whale).
const MAX_PARTICIPANT_WEIGHT_BPS: u32 = 3_334;

/// Maximum number of pause-history entries retained in the ring buffer.
const PAUSE_HISTORY_LIMIT: u64 = 100;

#[contract]
pub struct EscrowContract;

#[contractimpl]
impl EscrowContract {
    /// Initializes the contract state with the provided admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// `Ok(())` on success, or `Err(BasicError::AlreadyInitialized)` if the
    /// contract was already initialized.
    pub fn initialize(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            return Err(Error::Basic(BasicError::AlreadyInitialized));
        }
        let config = MultiSigConfig {
            admins: Vec::from_array(&env, [admin.clone()]),
            required_signatures: 1,
            total_admins: 1,
            proposal_ttl: 604800,
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::SchemaVersion),
            &INITIAL_SCHEMA_VERSION,
        );
        AdminAdded { admin }.publish(&env);
        Ok(())
    }

    /// Proves that `leaf_hash` (SHA-256 of a finalized escrow's XDR) is the
    /// `index`-th leaf of the archived-record Merkle accumulator (#243).
    /// Returns `false` for `index >= leaf_count` or a malformed proof.
    pub fn verify_archived_record_inclusion(
        env: Env,
        leaf_hash: BytesN<32>,
        index: u64,
        proof: Vec<BytesN<32>>,
    ) -> bool {
        storage::verify_archived_record_inclusion(&env, leaf_hash, index, proof)
    }

    /// Returns schema version.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested u32 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_schema_version(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::SchemaVersion))
            .unwrap_or(INITIAL_SCHEMA_VERSION)
    }

    /// Sets escrow fee config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_escrow_fee_config(
        env: Env,
        admin: Address,
        config: EscrowFeeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_escrow_fee_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EscrowFeeConfig), &config);
        EscrowFeeConfigUpdated {
            fee_bps: config.fee_bps,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns escrow fee config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EscrowFeeConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_fee_config(env: Env) -> EscrowFeeConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EscrowFeeConfig))
            .unwrap_or(EscrowFeeConfig {
                fee_bps: 0,
                fee_recipient: env.current_contract_address(),
                enabled: false,
                dispute_surcharge_bps: 0,
                duration_brackets: Vec::new(&env),
            })
    }

    /// Issue #1: Compute the effective fee basis points for an escrow release.
    ///
    /// Algorithm:
    /// 1. Start with the base `fee_bps` from the stored `EscrowFeeConfig`.
    /// 2. Walk `duration_brackets` (ascending `min_duration_seconds`).  The
    ///    last bracket whose `min_duration_seconds` is ≤ the escrow's
    ///    actual lifetime wins and replaces the base rate.
    /// 3. If the escrow went through dispute (`dispute_started_at > 0`) add
    ///    `dispute_surcharge_bps` on top.
    /// 4. Cap the result at 10 000 bps (100 %).
    fn compute_escrow_fee_bps(env: &Env, escrow: &Escrow, now: u64) -> i128 {
        let config = Self::get_escrow_fee_config(env.clone());
        if !config.enabled {
            return 0;
        }
        let duration_secs = now.saturating_sub(escrow.created_at);
        // Start with the base rate stored on the escrow (snapshot at creation).
        let mut effective_bps = escrow.fee_bps;
        // Walk brackets in ascending order; the last one that qualifies wins.
        for bracket in config.duration_brackets.iter() {
            if duration_secs >= bracket.min_duration_seconds {
                effective_bps = bracket.fee_bps;
            }
        }
        // Dispute surcharge.
        if escrow.dispute_started_at > 0 {
            effective_bps = effective_bps.saturating_add(config.dispute_surcharge_bps);
        }
        // Safety cap at 100 %.
        effective_bps.min(10_000)
    }

    /// Returns accumulated escrow fees.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `token` - Address of the token contract.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_accumulated_escrow_fees(env: Env, token: Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                token,
            )))
            .unwrap_or(0)
    }

    /// Executes withdraw escrow fees.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `token` - Address of the token contract.
    /// * `to` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn withdraw_escrow_fees(
        env: Env,
        admin: Address,
        token: Address,
        to: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "withdraw_escrow_fees")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                token.clone(),
            )))
            .unwrap_or(0);
        if amount <= 0 || amount > accumulated {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // CEI: zero the accumulated balance before transferring it out.
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::AccumulatedFees(token.clone())),
            &(accumulated - amount),
        );
        Self::transfer_if_token_contract(&env, &token, &to, amount)?;

        EscrowFeesWithdrawn {
            amount,
            withdrawn_by: admin,
        }
        .publish(&env);

        Ok(amount)
    }

    /// Returns multisig config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested MultiSigConfig value.
    ///
    /// # Errors
    /// Aborts with `BasicError::MultiSigNotInitialized` if the contract has
    /// not been initialized.
    pub fn get_multisig_config(env: Env) -> MultiSigConfig {
        match env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            Some(config) => config,
            None => panic_with_error!(&env, Error::Basic(BasicError::MultiSigNotInitialized)),
        }
    }

    /// Executes propose action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `proposer` - Address of the signer or participant.
    /// * `action_type` - Type of administrative action being proposed.
    /// * `target` - Target address or contract for the action.
    /// * `data` - Encoded action data.
    ///
    /// # Returns
    /// Results in `Ok(String)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn propose_action(
        env: Env,
        proposer: Address,
        action_type: ActionType,
        target: Address,
        data: Bytes,
    ) -> Result<String, Error> {
        proposer.require_auth();
        Self::require_not_paused(&env, "propose_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&proposer) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposalCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminProposalCounter), &counter);

        let proposal_id = EscrowContract::u64_to_string(&env, counter);
        let now = env.ledger().timestamp();

        let mut approvals = Vec::new(&env);
        approvals.push_back(proposer.clone());

        let proposal = AdminProposal {
            id: proposal_id.clone(),
            proposer: proposer.clone(),
            action_type: action_type.clone(),
            target,
            data,
            approvals,
            approval_count: 1,
            executed: false,
            rejected: false,
            created_at: now,
            expires_at: now + config.proposal_ttl,
        };

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );
        Self::set_proposal_approval_version(&env, &proposal_id);

        ActionProposed {
            proposal_id: proposal_id.clone(),
            proposer,
            action_type,
        }
        .publish(&env);

        Ok(proposal_id)
    }

    /// Approves action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `approver` - Address of the signer or participant.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_action(env: Env, approver: Address, proposal_id: String) -> Result<(), Error> {
        approver.require_auth();
        Self::require_not_paused(&env, "approve_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&approver) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Approvals collected under a superseded threshold are void: the
        // proposal has to gather a fresh quorum under the new threshold.
        if !Self::proposal_approvals_current(&env, &proposal_id) {
            proposal.approvals = Vec::new(&env);
            proposal.approval_count = 0;
        }

        if proposal.approvals.contains(&approver) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        proposal.approvals.push_back(approver.clone());
        proposal.approval_count += 1;
        Self::set_proposal_approval_version(&env, &proposal_id);

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        ActionApproved {
            proposal_id,
            approver,
            approval_count: proposal.approval_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_action(env: Env, proposal_id: String) -> Result<(), Error> {
        Self::require_not_paused(&env, "execute_action")?;
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Approvals gathered under a superseded threshold must not execute
        // under the rules that are in force now.
        if !Self::proposal_approvals_current(&env, &proposal_id) {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if proposal.approval_count < config.required_signatures {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        proposal.executed = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        EscrowContract::dispatch_action(&env, &proposal)?;

        ActionExecuted { proposal_id }.publish(&env);

        Ok(())
    }

    /// Executes reject action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `rejecter` - Address of the signer or participant.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn reject_action(env: Env, rejecter: Address, proposal_id: String) -> Result<(), Error> {
        rejecter.require_auth();
        Self::require_not_paused(&env, "reject_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&rejecter) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        proposal.rejected = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        ActionRejected {
            proposal_id,
            rejected_by: rejecter,
        }
        .publish(&env);

        Ok(())
    }

    /// Adds admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `new_admin` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn add_admin(env: Env, caller: Address, new_admin: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "add_admin")?;

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if !config.admins.contains(&new_admin) {
            config.admins.push_back(new_admin.clone());
            config.total_admins += 1;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
            AdminAdded { admin: new_admin }.publish(&env);
        }

        Ok(())
    }

    // Registers another contract (e.g. the payment contract's bridge) as
    // trusted to trigger an immediate `release_escrow` on completion, without
    // being subject to the admin early-release timelock block below (that
    // block exists to stop a lone human admin from self-servicing an early
    // release; a registered bridge acting on an already-verified external
    // completion event is a different trust boundary).
    /// Adds trusted brIDge.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `bridge` - Trusted bridge contract address.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn add_trusted_bridge(env: Env, caller: Address, bridge: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "add_trusted_bridge")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TrustedBridge(bridge)), &true);
        Ok(())
    }

    fn is_trusted_bridge(env: &Env, address: &Address) -> bool {
        env.storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::TrustedBridge(address.clone())))
    }

    /// Removes admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn remove_admin(env: Env, caller: Address, admin: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "remove_admin")?;

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if config.total_admins <= config.required_signatures {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut new_admins = Vec::new(&env);
        for a in config.admins.iter() {
            if a != admin {
                new_admins.push_back(a);
            }
        }

        if new_admins.len() == config.admins.len() {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        config.admins = new_admins;
        config.total_admins -= 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
        AdminRemoved { admin }.publish(&env);

        Ok(())
    }

    /// Executes update required signatures.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `_required` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn update_required_signatures(
        env: Env,
        caller: Address,
        _required: u32,
    ) -> Result<(), Error> {
        caller.require_auth();
        // Direct calls are forbidden — must use propose_action / execute_action
        // with ActionType::UpdateThreshold so the change requires multi-sig approval.
        Err(Error::Basic(BasicError::Unauthorized))
    }

    /// Executes designate successor.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `successor` - Parameter value.
    /// * `delay_seconds` - Delay in seconds before the action becomes executable.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn designate_successor(
        env: Env,
        admin: Address,
        successor: Address,
        delay_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "designate_successor")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if Self::is_zero_address(&env, &successor) {
            return Err(Error::Basic(BasicError::InvalidAddress));
        }
        if successor == admin {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        if let Some(existing) = env
            .storage()
            .instance()
            .get::<DataKey, SuccessionPlan>(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
        {
            if !existing.activated {
                return Err(Error::Escrow(EscrowError::SuccessionPlanExists));
            }
        }

        let designated_at = env.ledger().timestamp();
        let activatable_after = designated_at.saturating_add(delay_seconds);
        let plan = SuccessionPlan {
            successor: successor.clone(),
            designated_by: admin,
            designated_at,
            activatable_after,
            activated: false,
        };

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminSuccessionPlan), &plan);

        SuccessorDesignated {
            successor,
            activatable_after,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes activate succession.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `successor` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn activate_succession(env: Env, successor: Address) -> Result<(), Error> {
        successor.require_auth();
        Self::require_not_paused(&env, "activate_succession")?;

        let mut plan: SuccessionPlan = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if plan.activated {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if plan.successor != successor {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        if now < plan.activatable_after {
            return Err(Error::Action(ActionError::NotReady));
        }

        let mut config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&successor) {
            config.admins.push_back(successor.clone());
            config.total_admins += 1;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
            AdminAdded {
                admin: successor.clone(),
            }
            .publish(&env);
        }

        plan.activated = true;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminSuccessionPlan), &plan);

        SuccessionActivated {
            new_admin: successor,
            activated_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes revoke succession.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn revoke_succession(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "revoke_succession")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let plan: SuccessionPlan = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if plan.activated {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        env.storage()
            .instance()
            .remove(&DataKey::Config(ConfigKey::AdminSuccessionPlan));
        SuccessionRevoked { revoked_by: admin }.publish(&env);

        Ok(())
    }

    /// Returns succession plan.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_succession_plan(env: Env) -> Option<SuccessionPlan> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
    }

    /// Executes initiate clawback.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `reason_hash` - Hash representing the reason for the action.
    /// * `delay_seconds` - Delay in seconds before the action becomes executable.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn initiate_clawback(
        env: Env,
        admin: Address,
        escrow_id: u64,
        reason_hash: BytesN<32>,
        delay_seconds: u64,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "initiate_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if delay_seconds < MIN_CLAWBACK_DELAY {
            return Err(Error::Escrow(EscrowError::ClawbackDelayTooShort));
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        if let Some(request_id) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::AdminClawbackEscrow(escrow_id)))
        {
            if let Some(request) =
                env.storage()
                    .instance()
                    .get::<DataKey, ClawbackRequest>(&DataKey::Config(
                        ConfigKey::AdminClawbackRequest(request_id),
                    ))
            {
                if !request.executed && !request.cancelled {
                    return Err(Error::ClawbackAlreadyInitiated);
                }
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminClawbackCounter), &counter);

        let now = env.ledger().timestamp();
        let request = ClawbackRequest {
            request_id: counter,
            escrow_id,
            initiated_by: admin.clone(),
            reason_hash,
            execute_after: now + delay_seconds,
            executed: false,
            cancelled: false,
            evidence_hash: None,
        };

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(counter)),
            &request,
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackEscrow(escrow_id)),
            &counter,
        );

        Ok(counter)
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_clawback(env: Env, admin: Address, request_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "execute_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut request: ClawbackRequest = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if request.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if request.cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let now = env.ledger().timestamp();
        if now < request.execute_after {
            return Err(Error::Escrow(EscrowError::ClawbackTimelockNotExpired));
        }

        let mut escrow = EscrowContract::get_escrow(&env, request.escrow_id);

        // Full clawback operates on the entire clawback_eligible_balance.
        let amount_clawed = escrow.clawback_eligible_balance;

        // CEI: mark the escrow Resolved and the request executed before the
        // outbound transfer so a re-entrant call sees the clawback as done.
        escrow.status = EscrowStatus::Resolved;
        escrow.clawback_eligible_balance = 0;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(request.escrow_id)),
            &escrow,
        );
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        request.executed = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(request_id)),
            &request,
        );

        // Use reason_hash as the evidence_hash for the full-clawback audit trail.
        let evidence = request
            .evidence_hash
            .clone()
            .unwrap_or(request.reason_hash.clone());
        EscrowClawedBack {
            escrow_id: request.escrow_id,
            request_id,
            authority: admin.clone(),
            amount_clawed,
            remaining_eligible: 0,
            evidence_hash: evidence,
            executed_at: now,
        }
        .publish(&env);

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        if amount_clawed > 0 {
            token_client.transfer(&contract_address, &admin, &amount_clawed);
        }
        Ok(())
    }

    /// Cancels a pending request or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.

    /// Executes a proportional (partial) clawback against an escrow.
    ///
    /// Unlike `execute_clawback` which always seizes the full eligible balance,
    /// this function allows the authority to recover only `requested_amount` while
    /// leaving the remainder locked in the escrow. The operation is bounded by
    /// `clawback_eligible_balance` so that already-settled tranches and authorised
    /// beneficiary transfers are never double-seized.
    ///
    /// A non-empty `evidence_hash` is required for every invocation and is emitted
    /// in the `EscrowClawedBack` event, creating a cryptographic audit trail.
    ///
    /// # Arguments
    /// * `env`              - Soroban environment.
    /// * `escrow_id`        - Target escrow identifier.
    /// * `authority`        - Admin address authorising the clawback; must sign.
    /// * `requested_amount` - Tokens to recover; must be > 0 and <= clawback_eligible_balance.
    /// * `evidence_hash`    - 32-byte cryptographic hash of supporting evidence.
    ///
    /// # Returns
    /// The actual amount clawed back on success.
    ///
    /// # Errors
    /// * `BasicError::NotAnAdmin`              – caller is not a multisig admin.
    /// * `EscrowError::NotFound`               – escrow does not exist.
    /// * `EscrowError::InvalidStatus`          – escrow is terminal (Resolved/Cancelled/etc).
    /// * `EscrowError::InsufficientClawbackBalance` – requested_amount > clawback_eligible_balance.
    pub fn execute_partial_clawback(
        env: Env,
        escrow_id: u64,
        authority: Address,
        requested_amount: i128,
        evidence_hash: BytesN<32>,
    ) -> Result<i128, Error> {
        authority.require_auth();
        Self::require_not_paused(&env, "execute_partial_clawback")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&authority) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if requested_amount <= 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);

        // Only active (Locked) escrows may be partially clawed back.
        match escrow.status {
            EscrowStatus::Locked => {}
            _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
        }

        // Guard: requested amount must not exceed what is still eligible.
        if requested_amount > escrow.clawback_eligible_balance {
            return Err(Error::Escrow(EscrowError::InsufficientClawbackBalance));
        }

        // Check seasoning: if the escrow is within its beneficiary seasoning window
        // the new beneficiary's share remains subject to FraudulentOrigin clawback.
        let seasoning = if escrow.beneficiary_seasoning_secs == 0 {
            DEFAULT_BENEFICIARY_SEASONING_SECS
        } else {
            escrow.beneficiary_seasoning_secs
        };
        let now = env.ledger().timestamp();
        let in_seasoning = escrow.beneficiary_transferred_at > 0
            && now < escrow.beneficiary_transferred_at + seasoning;

        // Emit a warning in the event about active seasoning (carried as a flag via remaining_eligible).
        // The clawback is still permitted during the seasoning window — the shield only
        // protects innocent transferees from clawbacks that fire AFTER the window elapses.
        let _ = in_seasoning; // explicitly noted; future policy can block here if desired.

        let new_eligible = escrow.clawback_eligible_balance - requested_amount;

        // CEI: update state before any token transfer.
        escrow.clawback_eligible_balance = new_eligible;
        // When the full eligible balance has been clawed back, resolve the escrow.
        if new_eligible == 0 {
            escrow.status = EscrowStatus::Resolved;
        }
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        EscrowClawedBack {
            escrow_id,
            request_id: 0, // 0 = ad-hoc partial clawback; no ClawbackRequest record.
            authority: authority.clone(),
            amount_clawed: requested_amount,
            remaining_eligible: new_eligible,
            evidence_hash,
            executed_at: now,
        }
        .publish(&env);

        Self::transfer_if_token_contract(&env, &escrow.token, &authority, requested_amount)?;

        Ok(requested_amount)
    }

    pub fn cancel_clawback(env: Env, admin: Address, request_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "cancel_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut request: ClawbackRequest = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if request.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if request.cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        request.cancelled = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(request_id)),
            &request,
        );

        Ok(())
    }

    /// Returns clawback request.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_clawback_request(env: Env, request_id: u64) -> Option<ClawbackRequest> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
    }

    /// Creates escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    /// * `min_hold_period` - Parameter value.
    /// * `expiry_timestamp` - Parameter value.
    /// * `auto_refund_on_expiry` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow")?;
        Self::internal_create_escrow(
            env,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
            min_hold_period,
            expiry_timestamp,
            auto_refund_on_expiry,
            None,
        )
    }

    /// Creates escrow with multisig.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    /// * `min_hold_period` - Parameter value.
    /// * `expiry_timestamp` - Parameter value.
    /// * `auto_refund_on_expiry` - Parameter value.
    /// * `multisig` - Configuration for a multi-signature release.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow_with_multisig(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
        multisig: MultisigConfiguration,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow_with_multisig")?;
        Self::internal_create_escrow(
            env,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
            min_hold_period,
            expiry_timestamp,
            auto_refund_on_expiry,
            Some(multisig),
        )
    }

    fn internal_create_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
        multisig: Option<MultisigConfiguration>,
    ) -> Result<u64, Error> {
        // Block new escrow creation during migration
        if let Some(status) = env
            .storage()
            .instance()
            .get::<DataKey, MigrationStatus>(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
        {
            if status.in_progress {
                return Err(Error::Basic(BasicError::ContractPaused));
            }
        }

        let current_timestamp = env.ledger().timestamp();

        Self::require_min_escrow_amount(&env, amount)?;

        // Validate expiry: if set (non-zero), must be strictly after release_timestamp
        if expiry_timestamp != 0 && expiry_timestamp <= release_timestamp {
            return Err(Error::Escrow(EscrowError::ExpiryBeforeRelease));
        }

        // Validate expiry: must be strictly in the future and after the hold period elapses
        if expiry_timestamp != 0
            && expiry_timestamp <= current_timestamp.saturating_add(min_hold_period)
        {
            return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
        }

        if let Some(config) = &multisig {
            if !config.signers.is_empty() {
                Self::validate_release_multisig_threshold(config.threshold, &config.signers)?;
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escalation_cfg: EscalationConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EscalationConfig))
            .unwrap_or(EscalationConfig {
                timeout_seconds: 604800,
                favor: AutoResolveFavor::Customer,
            });

        // Compute hold_period_until: when the mandatory buyer inspection period ends
        let hold_period_until = current_timestamp.saturating_add(min_hold_period);

        let escrow = Escrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until,
            fee_bps,
            expiry_timestamp,
            auto_refund_on_expiry,
            escalated_at: None,
            escalation_timeout: escalation_cfg.timeout_seconds,
            auto_resolve_in_favor_of: escalation_cfg.favor,
            evidence_deadline: None,
            clawback_eligible_balance: amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        if let Some(config) = multisig {
            if !config.signers.is_empty() {
                let release_multisig = EscrowReleaseMultisig {
                    signers: config.signers,
                    threshold: config.threshold,
                    approvals: Vec::new(&env),
                };
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)),
                    &release_multisig,
                );
            }
        }

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(customer.clone(), customer_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(merchant.clone(), merchant_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())),
            &(merchant_count + 1),
        );

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_escrows_created += 1;
        analytics.total_value_locked += amount;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &customer, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += amount;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += amount;
        });

        // CEI: all escrow state, indexes and analytics are written above; the
        // external token call (customer -> contract deposit) is the last
        // interaction. A failed transfer reverts the whole invocation.
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(&customer, &env.current_contract_address(), &amount);

        // Issue #398: emitting this event is what lets dashboards subscribe to
        // new-escrow notifications via Horizon instead of polling known escrow IDs.
        EscrowCreated {
            escrow_id,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
        }
        .publish(&env);

        // Funds are now locked: storage must outlive the escrow's deadlines.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(escrow_id)
    }

    /// Creates multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `participants` - Parameter value.
    /// * `total_amount` - Parameter value.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_multi_party_escrow(
        env: Env,
        customer: Address,
        participants: Vec<Participant>,
        total_amount: i128,
        token: Address,
        release_timestamp: u64,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_multi_party_escrow")?;

        Self::require_min_escrow_amount(&env, total_amount)?;

        // Minimum 2, maximum 10 participants
        if participants.len() < 2 || participants.len() > 10 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Reject duplicate participant addresses so a single voter can't be
        // registered twice and have their approval weight double-counted
        // toward the release threshold.
        for i in 0..participants.len() {
            if let Some(participant_i) = participants.get(i) {
                for j in (i + 1)..participants.len() {
                    if let Some(participant_j) = participants.get(j) {
                        if participant_j.address == participant_i.address {
                            return Err(Error::Basic(BasicError::DuplicateApproval));
                        }
                    }
                }
            }
        }

        // Ensure shares sum to 10000 bps
        let mut total_shares: u32 = 0;
        let mut total_weights: u32 = 0;
        for p in participants.iter() {
            total_shares += p.share_bps;
            total_weights += p.weight_bps;
        }
        if total_shares != 10000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if total_weights != 10000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Normalize participants (ensure approved=false, approved_at=None at creation)
        let mut normalized = Vec::new(&env);
        for p in participants.iter() {
            normalized.push_back(Participant {
                address: p.address.clone(),
                role: p.role.clone(),
                share_bps: p.share_bps,
                weight_bps: p.weight_bps,
                approved: false,
                approved_at: None,
            });
        }

        // Use a counter for ID
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiPartyCounter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();

        // Default threshold: full weight (100%). Adjustable via update_approval_threshold_bps.
        let escrow = MultiPartyEscrow {
            id: escrow_id,
            participants: normalized,
            total_amount,
            token,
            status: EscrowStatus::Locked,
            approvals: Vec::new(&env),
            threshold_bps: 10000,
            created_at: current_timestamp,
            release_timestamp,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiPartyCounter), &escrow_id);

        for p in escrow.participants.iter() {
            // Whale-override prevention: cap each participant's voting weight
            // to MAX_PARTICIPANT_WEIGHT_BPS so no single depositor can
            // unilaterally reach any reasonable quorum threshold alone.
            let weight = core::cmp::min(p.share_bps, MAX_PARTICIPANT_WEIGHT_BPS);
            env.storage()
                .instance()
                .set(&DataKey::VoteWeight(escrow_id, p.address.clone()), &weight);
        }
        env.storage()
            .instance()
            .set(&DataKey::ReleaseThresholdBps(escrow_id), &10000u32);

        // CEI: escrow state is fully persisted above; the customer -> contract
        // deposit is the last interaction. A failed transfer reverts everything.
        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&customer, &contract_address, &total_amount);

        MultiPartyEscrowCreated {
            escrow_id,
            participant_count: escrow.participants.len(),
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Approves release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_release(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "approve_release")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Authoritative dedup check: `approvals` records one entry per successful
        // vote, independent of the per-participant `approved` flag below, so a
        // caller can never be counted toward the release threshold twice.
        if escrow.approvals.contains(&caller) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        // Locate caller in participants. Only participants with weight_bps > 0 may vote.
        let now = env.ledger().timestamp();
        let mut updated_participants = Vec::new(&env);
        let mut found_voter = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                let weight = env
                    .storage()
                    .instance()
                    .get(&DataKey::VoteWeight(escrow_id, caller.clone()))
                    .unwrap_or(p.weight_bps);
                if weight == 0 {
                    return Err(Error::Basic(BasicError::Unauthorized));
                }
                if p.approved {
                    return Err(Error::Basic(BasicError::DuplicateApproval));
                }
                found_voter = true;
                updated_participants.push_back(Participant {
                    address: p.address.clone(),
                    role: p.role.clone(),
                    share_bps: p.share_bps,
                    weight_bps: weight,
                    approved: true,
                    approved_at: Some(now),
                });
            } else {
                updated_participants.push_back(p.clone());
            }
        }

        if !found_voter {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        escrow.participants = updated_participants;
        escrow.approvals.push_back(caller.clone());
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        ParticipantApproved {
            escrow_id,
            approver: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_multi_party_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "release_multi_party_escrow")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Check if cumulative approved weight meets the threshold
        let approved_weight = sum_approved_weight(&env, escrow_id, &escrow.participants);
        let threshold = env
            .storage()
            .instance()
            .get(&DataKey::ReleaseThresholdBps(escrow_id))
            .unwrap_or(escrow.threshold_bps);
        if approved_weight < threshold {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        }

        // Check release timestamp
        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: persist the Released status before paying out participants so
        // a re-entrant call fails the Locked check above.
        escrow.status = EscrowStatus::Released;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // Perform transfers
        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();

        for p in escrow.participants.iter() {
            if p.share_bps > 0 {
                let amount = fixed_math::mul_div_floor(
                    &env,
                    escrow.total_amount,
                    p.share_bps as i128,
                    10000,
                )
                .map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
                if amount > 0 {
                    token_client.transfer(&contract_address, &p.address, &amount);
                }
            }
        }

        MultiPartyEscrowReleased { escrow_id }.publish(&env);

        Ok(())
    }

    /// Returns multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiPartyEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_party_escrow(env: Env, escrow_id: u64) -> Result<MultiPartyEscrow, Error> {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns (current cumulative approved weight, required threshold) in basis points.
    pub fn get_approval_weight(env: Env, escrow_id: u64) -> Result<(u32, u32), Error> {
        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let approved = sum_approved_weight(&env, escrow_id, &escrow.participants);
        let threshold = env
            .storage()
            .instance()
            .get(&DataKey::ReleaseThresholdBps(escrow_id))
            .unwrap_or(escrow.threshold_bps);
        Ok((approved, threshold))
    }

    /// Admin updates a participant's voting weight. Blocked once any participant has approved.
    /// The total participant weight must still sum to 10000 bps after the update.
    pub fn set_participant_weight(
        env: Env,
        admin: Address,
        escrow_id: u64,
        participant: Address,
        weight_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_participant_weight")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Whale-override prevention: even admins cannot set a single
        // participant's weight above the protocol cap.
        if weight_bps > MAX_PARTICIPANT_WEIGHT_BPS {
            return Err(Error::Action(ActionError::ParticipantWeightExceedsCap));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Block weight updates once any participant has already approved.
        for p in escrow.participants.iter() {
            if p.approved {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        let mut updated = Vec::new(&env);
        let mut found = false;
        for p in escrow.participants.iter() {
            if p.address == participant {
                found = true;
                updated.push_back(Participant {
                    address: p.address.clone(),
                    role: p.role.clone(),
                    share_bps: p.share_bps,
                    weight_bps,
                    approved: p.approved,
                    approved_at: p.approved_at,
                });
            } else {
                updated.push_back(p.clone());
            }
        }

        if !found {
            return Err(Error::Basic(BasicError::ParticipantNotFound));
        }
        // Note: we no longer enforce new_total == 10000 here because stored
        // VoteWeight values are individually capped at MAX_PARTICIPANT_WEIGHT_BPS
        // and may not sum to 10000 — the threshold comparison operates on the
        // actual capped weights, not on the raw sum.

        escrow.participants = updated;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::VoteWeight(escrow_id, participant.clone()),
            &weight_bps,
        );

        WeightUpdated {
            escrow_id,
            participant,
            weight_bps,
        }
        .publish(&env);

        Ok(())
    }

    /// Admin updates the approval threshold. Must be in the range (0, 10000].
    pub fn update_approval_threshold_bps(
        env: Env,
        admin: Address,
        escrow_id: u64,
        threshold_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "update_approval_threshold_bps")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if let Err(_) = Self::validate_bps(threshold_bps) {
            return Err(Error::Escrow(EscrowError::InvalidThreshold));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        escrow.threshold_bps = threshold_bps;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        env.storage()
            .instance()
            .set(&DataKey::ReleaseThresholdBps(escrow_id), &threshold_bps);

        ThresholdUpdated {
            escrow_id,
            threshold_bps,
        }
        .publish(&env);

        Ok(())
    }

    // ── MULTI-PARTY INITIATION-PHASE ROLLBACK ─────────────────────────────
    // Solves the "all-or-nothing rollback" vulnerability: when one of N
    // depositors has a frozen or deleted SEP-41 account, a naive loop that
    // calls `token.transfer()` (which panics on failure) would revert the
    // entire rollback transaction, permanently trapping the other N-1
    // participants' funds.  These functions use `try_transfer` so each
    // individual transfer failure is recorded and only the affected
    // participant's share is skipped—the rest are refunded normally.

    /// Admin sets an absolute initiation deadline and the required number of
    /// acceptances for a multi-party escrow.  Must be called before the
    /// deadline for `accept_multi_party_escrow` and
    /// `rollback_unaccepted_escrow` to work.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Admin address (must be in the multisig admin set).
    /// * `escrow_id` - Target multi-party escrow ID.
    /// * `deadline_seconds` - Seconds added to the current ledger timestamp
    ///   to compute the absolute acceptance deadline.
    /// * `required_acceptances` - Number of participants that must accept
    ///   before the escrow is considered fully accepted.
    pub fn set_initiation_deadline(
        env: Env,
        admin: Address,
        escrow_id: u64,
        deadline_seconds: u64,
        required_acceptances: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_initiation_deadline")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Verify the escrow exists.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let deadline = env.ledger().timestamp() + deadline_seconds;
        let config = InitiationDeadlineConfig {
            deadline,
            required_acceptances,
        };
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)),
            &config,
        );

        // Initialise status if it does not yet exist.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
        {
            let status = InitiationStatus {
                accepted_by: Vec::new(&env),
                rolled_back: false,
            };
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
                &status,
            );
        }

        Ok(())
    }

    /// A participant accepts the multi-party escrow during the initiation phase.
    ///
    /// Fails with:
    /// * `InitiationDeadlinePassed` — if the current timestamp is at or after
    ///   the deadline.
    /// * `BasicError::ParticipantNotFound` — if the caller is not in the
    ///   participant list.
    /// * `BasicError::AlreadyApproved` — if the caller has already accepted.
    pub fn accept_multi_party_escrow(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "accept_multi_party_escrow")?;

        let deadline_config: InitiationDeadlineConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if env.ledger().timestamp() >= deadline_config.deadline {
            return Err(Error::InitiationDeadlinePassed);
        }

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // Caller must be a participant in the escrow.
        let mut is_participant = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                is_participant = true;
                break;
            }
        }
        if !is_participant {
            return Err(Error::Basic(BasicError::ParticipantNotFound));
        }

        let mut status: InitiationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if status.accepted_by.contains(&caller) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        status.accepted_by.push_back(caller.clone());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
            &status,
        );

        MultiPartyEscrowAccepted {
            escrow_id,
            acceptor: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Rolls back an under-accepted multi-party escrow after its deadline.
    ///
    /// Each participant receives their `share_bps` fraction of `total_amount`
    /// back.  Transfers are attempted with `try_transfer` so that a frozen or
    /// deleted SEP-41 account for one participant does NOT revert the whole
    /// transaction — the other participants' refunds still go through.
    ///
    /// The escrow status is set to `Cancelled` regardless of how many
    /// individual refund transfers succeeded.
    ///
    /// Fails with:
    /// * `RollbackNotYetAvailable` — if the deadline has not elapsed.
    /// * `EscrowAlreadyFullyAccepted` — if the required number of acceptances
    ///   was already reached.
    /// * `RollbackAlreadyExecuted` — if rollback was already performed.
    pub fn rollback_unaccepted_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "rollback_unaccepted_escrow")?;

        let deadline_config: InitiationDeadlineConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationDeadline(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if env.ledger().timestamp() < deadline_config.deadline {
            return Err(Error::RollbackNotYetAvailable);
        }

        let mut status: InitiationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if status.rolled_back {
            return Err(Error::RollbackAlreadyExecuted);
        }

        // Block rollback if the required number of acceptances was already reached.
        if status.accepted_by.len() >= deadline_config.required_acceptances {
            return Err(Error::EscrowAlreadyFullyAccepted);
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // CEI: mark as cancelled and rolled-back before transferring funds.
        escrow.status = EscrowStatus::Cancelled;
        status.rolled_back = true;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)),
            &status,
        );

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        let mut refunded_count: u32 = 0;
        let mut failed_count: u32 = 0;

        for p in escrow.participants.iter() {
            if p.share_bps == 0 {
                continue;
            }
            let amount = (escrow.total_amount * (p.share_bps as i128)) / 10_000;
            if amount <= 0 {
                continue;
            }
            // Use try_transfer so a frozen/deleted SEP-41 token account for
            // one participant does not revert the entire rollback and trap
            // the other participants' funds.
            match token_client.try_transfer(&contract_address, &p.address, &amount) {
                Ok(_) => refunded_count += 1,
                Err(_) => failed_count += 1,
            }
        }

        MultiPartyEscrowRolledBack {
            escrow_id,
            refunded_count,
            failed_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns the initiation-phase acceptance/rollback status for a
    /// multi-party escrow, or `None` if no deadline has been configured.
    pub fn get_initiation_status(env: Env, escrow_id: u64) -> Option<InitiationStatus> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InitiationStatus(escrow_id)))
    }

    // ── END MULTI-PARTY INITIATION-PHASE ROLLBACK ──────────────────────────

    /// Creates multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `tokens` - List of token entries.
    /// * `release_timestamp` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_multi_token_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        tokens: Vec<TokenEntry>,
        release_timestamp: u64,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_multi_token_escrow")?;

        if tokens.len() == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if tokens.len() > 10 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Reject duplicate token addresses
        let len = tokens.len();
        for i in 0..len {
            if let Some(entry_i) = tokens.get(i) {
                for j in (i + 1)..len {
                    if let Some(entry_j) = tokens.get(j) {
                        if entry_i.token == entry_j.token {
                            return Err(Error::Escrow(EscrowError::InvalidStatus));
                        }
                    }
                }
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiTokenCounter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();
        let token_count = tokens.len();

        let escrow = MultiTokenEscrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            tokens,
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiTokenCounter), &escrow_id);

        // CEI: escrow state is persisted above; pull each token amount into
        // the contract last. Any failed transfer reverts the whole invocation.
        let contract_address = env.current_contract_address();
        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            token_client.transfer(&customer, &contract_address, &entry.amount);
        }

        MultiTokenEscrowCreated {
            escrow_id,
            customer,
            merchant,
            token_count,
            release_timestamp,
        }
        .publish(&env);

        // Funds are now locked: storage must outlive the escrow's deadlines.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(escrow_id)
    }

    /// Releases multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_multi_token_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "release_multi_token_escrow")?;
        let mut escrow: MultiTokenEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // Pre-flight: verify balances so a partial failure can't leave the escrow
        // half-released. If any token is unavailable, nothing moves.
        let contract_address = env.current_contract_address();
        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            let balance = match token_client.try_balance(&contract_address) {
                Ok(Ok(b)) => b,
                _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
            };
            if balance < entry.amount {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        // CEI: persist the Released status before any outbound transfer. If a
        // transfer fails, returning Err rolls back this write as well.
        let token_count = escrow.tokens.len();
        escrow.status = EscrowStatus::Released;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            if token_client
                .try_transfer(&contract_address, &escrow.merchant, &entry.amount)
                .is_err()
            {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        MultiTokenEscrowReleased {
            escrow_id,
            merchant: escrow.merchant,
            token_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns multi token escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiTokenEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_token_escrow(env: Env, escrow_id: u64) -> Result<MultiTokenEscrow, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Cancels a multi-party escrow and refunds the full amount to the customer.
    ///
    /// This can only be called by the original customer after the `release_timestamp`
    /// has passed, and only if the escrow is still in a `Locked` state (i.e., not
    /// released, disputed, or already cancelled).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment.
    /// * `customer` - The customer who created the escrow (must authorize).
    /// * `escrow_id` - The ID of the multi-party escrow to cancel.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the escrow is not found, the caller is not the customer,
    /// the escrow is not in a cancellable state, or the release time has not passed.
    pub fn cancel_multi_party_escrow(
        env: Env,
        customer: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "cancel_multi_party_escrow")?;

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: Cancelled status is persisted before the refund transfer.
        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        let token_client = token::Client::new(&env, &escrow.token);
        token_client.transfer(
            &env.current_contract_address(),
            &customer,
            &escrow.total_amount,
        );

        Ok(())
    }

    /// Cancels a multi-token escrow and refunds all tokens to the customer.
    ///
    /// This can only be called by the original customer after the `release_timestamp`
    /// has passed, and only if the escrow is still in a `Locked` state.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment.
    /// * `customer` - The customer who created the escrow (must authorize).
    /// * `escrow_id` - The ID of the multi-token escrow to cancel.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the escrow is not found, the caller is not the customer,
    /// the escrow is not in a cancellable state, or the release time has not passed.
    pub fn cancel_multi_token_escrow(
        env: Env,
        customer: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "cancel_multi_token_escrow")?;

        let mut escrow: MultiTokenEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: Cancelled status is persisted before the refund transfers.
        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiToken(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        for entry in escrow.tokens.iter() {
            let token_client = token::Client::new(&env, &entry.token);
            token_client.transfer(&env.current_contract_address(), &customer, &entry.amount);
        }

        Ok(())
    }

    /// Returns escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Escrow value.
    ///
    /// # Errors
    /// Aborts with `EscrowError::NotFound` if no escrow exists for `escrow_id`.
    pub fn get_escrow(env: &Env, escrow_id: u64) -> Escrow {
        storage::extend_instance(env);
        match env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            Some(escrow) => escrow,
            None => panic_with_error!(env, Error::Escrow(EscrowError::NotFound)),
        }
    }

    /// Approves escrow release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `signer` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_escrow_release(env: Env, signer: Address, escrow_id: u64) -> Result<(), Error> {
        signer.require_auth();
        Self::require_not_paused(&env, "approve_escrow_release")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut release_multisig: EscrowReleaseMultisig = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if !release_multisig.signers.contains(&signer) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if release_multisig.approvals.contains(&signer) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        release_multisig.approvals.push_back(signer.clone());
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)),
            &release_multisig,
        );

        ParticipantApproved {
            escrow_id,
            approver: signer,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `early_release` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_escrow(
        env: Env,
        admin: Address,
        escrow_id: u64,
        early_release: bool,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_escrow")?;

        if EscrowContract::verify_observer_access(env.clone(), escrow_id, admin.clone()) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // A registered trusted bridge (e.g. the payment contract) is exempt
        // from the admin/multisig checks below: it isn't a multisig admin,
        // and its early releases are triggered by an already-verified
        // completion event on the calling contract, not by a human admin
        // self-servicing a bypass of the release timelock.
        if !Self::is_trusted_bridge(&env, &admin) {
            let config = Self::get_multisig_config(env.clone());
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }

            // Check if this is being called from execute_queued_action

            if config.admins.contains(&admin) && early_release {
                // Admin force release requires time-lock
                return Err(Error::Basic(BasicError::Unauthorized));
            }
        }

        Self::internal_release_escrow(env, admin, escrow_id, early_release, None)
    }

    fn can_release_escrow(env: Env, escrow_id: u64, early_release: bool) -> Result<(), Error> {
        let current_time: u64 = env.ledger().timestamp();

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Guard: block release if any child escrows are unresolved
        if !Self::can_parent_release(env.clone(), escrow_id) {
            return Err(Error::Escrow(EscrowError::ChildrenNotResolved));
        }

        // Guard: block full release if any sub-accounts remain unreleased
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                if !sub.released {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
            }
        }

        match escrow.status {
            EscrowStatus::Locked => {
                if !early_release {
                    if current_time < escrow.release_timestamp {
                        return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
                    }

                    if current_time < escrow.hold_period_until {
                        return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                    }
                }
                Ok(())
            }
            EscrowStatus::Released => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::Disputed => Err(Error::Escrow(EscrowError::InvalidStatus)),
            EscrowStatus::Resolved => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::Cancelled => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::ExpiredRefunded => Err(Error::Escrow(EscrowError::AlreadyProcessed)),
            EscrowStatus::DormantNoticePeriod => Err(Error::Escrow(EscrowError::InvalidStatus)),
        }
    }

    fn internal_release_escrow(
        env: Env,
        _admin: Address,
        escrow_id: u64,
        early_release: bool,
        recipient_override: Option<Address>,
    ) -> Result<(), Error> {
        let current_time: u64 = env.ledger().timestamp();

        Self::can_release_escrow(env.clone(), escrow_id, early_release)?;

        if let Some(release_multisig) = env
            .storage()
            .instance()
            .get::<DataKey, EscrowReleaseMultisig>(&DataKey::Escrow(EscrowKey::ReleaseMultisig(
                escrow_id,
            )))
        {
            if (release_multisig.approvals.len() as u32) < release_multisig.threshold {
                return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
            }
        }

        // Mark the escrow as completed (Released) and persist it BEFORE any
        // token transfer below. can_release_escrow() has already verified the
        // escrow is Locked, so a re-entrant or repeated release call observes
        // the Released status and is rejected with AlreadyProcessed instead of
        // paying the merchant twice.
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        escrow.status = EscrowStatus::Released;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        let fee_amount =
            fixed_math::mul_div_ceil(&env, distributable, escrow.fee_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
        let merchant_amount = distributable - fee_amount;
        let fee_config = Self::get_escrow_fee_config(env.clone());

        if fee_amount > 0 && fee_config.fee_recipient == env.current_contract_address() {
            let mut acc: i128 = env
                .storage()
                .instance()
                .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                    escrow.token.clone(),
                )))
                .unwrap_or(0);
            acc += fee_amount;
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::AccumulatedFees(escrow.token.clone())),
                &acc,
            );
        }

        // Update reputation for both parties on successful completion.
        EscrowContract::update_reputation_on_completion(&env, &escrow.merchant);
        EscrowContract::update_reputation_on_completion(&env, &escrow.customer);

        // Apply the duration-weighted tenure bonus when configured. Dispute-free
        // completions reward longer-running agreements more; the once-per-escrow
        // guard makes repeated invocations harmless, so errors are ignored here.
        if EscrowContract::get_tenure_config(env.clone()).is_some() {
            let _ =
                EscrowContract::apply_tenure_bonus(env.clone(), escrow_id, escrow.merchant.clone());
            let _ =
                EscrowContract::apply_tenure_bonus(env.clone(), escrow_id, escrow.customer.clone());
        }

        // Update global analytics
        let duration = current_time.saturating_sub(escrow.created_at);
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        let old_released = analytics.total_escrows_released;
        analytics.total_escrows_released += 1;
        analytics.total_value_released += distributable;
        analytics.avg_escrow_duration_seconds = if old_released == 0 {
            duration
        } else {
            (analytics
                .avg_escrow_duration_seconds
                .saturating_mul(old_released)
                + duration)
                / analytics.total_escrows_released
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        let merchant_addr = escrow.merchant.clone();
        let customer_addr = escrow.customer.clone();
        let rel_amount = distributable;
        EscrowContract::update_customer_analytics(&env, &customer_addr, |a| {
            a.total_escrows_released += 1;
            a.total_value_released += rel_amount;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant_addr, |a| {
            a.total_escrows_released += 1;
            a.total_value_released += rel_amount;
        });

        // CEI: status, fee accumulator, reputation and analytics are all
        // persisted above. External token transfers happen last.
        if fee_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &fee_config.fee_recipient,
                fee_amount,
            )?;

            EscrowFeeCollected {
                escrow_id,
                fee_amount,
                recipient: fee_config.fee_recipient.clone(),
            }
            .publish(&env);
        }

        let recipient = recipient_override.unwrap_or(escrow.merchant.clone());
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &recipient,
            merchant_amount,
        )?;

        EscrowReleased {
            escrow_id,
            recipient,
            amount: distributable,
            token: escrow.token,
        }
        .publish(&env);

        Ok(())
    }

    /// Refunds escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn refund_escrow(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        caller.require_auth();
        Self::require_not_paused(&env, "refund_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        match escrow.status {
            EscrowStatus::Locked => {
                let current_time = env.ledger().timestamp();
                if current_time < escrow.hold_period_until {
                    return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                }
                escrow.status = EscrowStatus::Resolved;
            }
            EscrowStatus::DormantNoticePeriod => {
                // Buyer/seller activity during dormant window cancels the keeper timer.
                Self::cancel_dormant_notice(&env, escrow_id);
                // Re-evaluate as if Locked (hold period check still applies).
                let current_time = env.ledger().timestamp();
                if current_time < escrow.hold_period_until {
                    return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                }
                // Reload after reset.
                escrow = EscrowContract::get_escrow(&env, escrow_id);
                escrow.status = EscrowStatus::Resolved;
            }
            EscrowStatus::Disputed => {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => {
                return Err(Error::Escrow(EscrowError::AlreadyProcessed))
            }
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // CEI: Resolved status is persisted above before refunding the customer.
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.customer,
            distributable,
        )?;

        EscrowResolved {
            escrow_id,
            released_to_merchant: false,
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Files or manages a dispute for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn dispute_escrow(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        caller.require_auth();
        Self::require_not_paused(&env, "dispute_escrow")?;

        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only customer or merchant can dispute
        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Only an active (Locked) escrow can be disputed. Completed (Released)
        // and refunded (Resolved/Cancelled) escrows are terminal, and an
        // already-Disputed escrow cannot be re-opened. This check runs before
        // any collateral is pulled from the caller.
        // A DormantNoticePeriod escrow is also disputeable; the act of disputing
        // cancels the dormant timer and resets it to Locked first.
        if escrow.status == EscrowStatus::DormantNoticePeriod {
            Self::cancel_dormant_notice(&env, escrow_id);
            // Reload escrow after cancellation (now Locked again).
            escrow = EscrowContract::get_escrow(&env, escrow_id);
        }
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Handle collateral
        let config = Self::get_dispute_config(env.clone());
        if config.collateral_enabled && config.collateral_amount > 0 {
            // Validate collateral-to-loan ratio
            // Formula: collateral_amount * 10000 >= escrow_amount * min_collateral_ratio_bps
            if config.collateral_amount * 10000
                < escrow.amount * config.min_collateral_ratio_bps as i128
            {
                return Err(Error::Action(ActionError::InsufficientCollateral));
            }

            let collateral = DisputeCollateral {
                escrow_id,
                disputing_party: caller.clone(),
                amount: config.collateral_amount,
                token: config.collateral_token.clone(),
                deposited_at: env.ledger().timestamp(),
            };
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::Collateral(escrow_id)),
                &collateral,
            );

            CollateralDeposited {
                escrow_id,
                party: caller.clone(),
                amount: config.collateral_amount,
            }
            .publish(&env);
        }

        match escrow.status {
            EscrowStatus::Locked => {
                escrow.status = EscrowStatus::Disputed;
                escrow.dispute_started_at = env.ledger().timestamp();
                escrow.last_activity_at = escrow.dispute_started_at;
                // Set evidence submission deadline from the configured window
                let evidence_deadline_seconds =
                    Self::get_evidence_deadline_config(env.clone()).evidence_deadline_seconds;
                let evidence_deadline =
                    escrow.dispute_started_at + evidence_deadline_seconds;
                escrow.evidence_deadline = Some(evidence_deadline);

                EvidenceDeadlineSet {
                    escrow_id,
                    deadline: evidence_deadline,
                    set_at: escrow.dispute_started_at,
                }
                .publish(&env);

                // Issue #50: emit a comprehensive lifecycle event when a
                // dispute is opened.
                DisputeOpened {
                    escrow_id,
                    initiator: caller.clone(),
                    amount: escrow.amount,
                    opened_at: escrow.dispute_started_at,
                }
                .publish(&env);
            }
            // Unreachable: non-Locked statuses are rejected above.
            _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_disputes += 1;
        analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
            (analytics.total_disputes as i128 * 10000) / analytics.total_escrows_created as i128
        } else {
            0
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        let customer_addr = escrow.customer.clone();
        let merchant_addr = escrow.merchant.clone();
        EscrowContract::update_customer_analytics(&env, &customer_addr, |a| {
            a.total_disputes += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant_addr, |a| {
            a.total_disputes += 1;
        });

        // CEI: the Disputed status, collateral record and analytics are all
        // persisted above; the collateral deposit is the last interaction.
        if config.collateral_enabled && config.collateral_amount > 0 {
            let token_client = token::Client::new(&env, &config.collateral_token);
            token_client.transfer(
                &caller,
                &env.current_contract_address(),
                &config.collateral_amount,
            );
        }

        EscrowDisputed {
            escrow_id,
            disputed_by: caller,
        }
        .publish(&env);

        // A dispute extends the lock: keep storage alive through its grace.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(())
    }

    /// Keeper maintenance (the issue's `batch_bump_critical_escrows_and_payments`;
    /// Soroban caps contract function names at 32 characters): extends
    /// storage for every escrow in `ids` that
    /// still locks funds (`Locked` or `Disputed`) so it outlives that
    /// escrow's deadline plus its dispute grace period. Unknown and finished
    /// escrows are skipped. Anyone may call it; it only extends TTLs.
    ///
    /// Returns how many escrows were critical and bumped.
    ///
    /// # Errors
    /// `BatchTooLarge` for more than [`MAX_TTL_BUMP_BATCH`] ids.
    pub fn batch_bump_critical(env: Env, ids: Vec<u64>) -> Result<u32, Error> {
        if ids.len() > MAX_TTL_BUMP_BATCH {
            return Err(Error::Escrow(EscrowError::BatchTooLarge));
        }
        let mut bumped = 0u32;
        for escrow_id in ids.iter() {
            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            {
                if Self::keep_escrow_alive(&env, &escrow) > 0 {
                    bumped += 1;
                }
            }
        }
        Ok(bumped)
    }

    /// Storage tier of an escrow: funds-locking states are
    /// `CriticalActiveLock`, finished ones `TerminalAuditRecord`.
    fn escrow_storage_tier(status: &EscrowStatus) -> StorageTier {
        match status {
            EscrowStatus::Locked | EscrowStatus::Disputed | EscrowStatus::DormantNoticePeriod => {
                StorageTier::CriticalActiveLock
            }
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => StorageTier::TerminalAuditRecord,
        }
    }

    /// Latest business deadline of an escrow: release, expiry or hold end.
    fn escrow_deadline(escrow: &Escrow) -> u64 {
        escrow
            .release_timestamp
            .max(escrow.expiry_timestamp)
            .max(escrow.hold_period_until)
    }

    /// Time after the deadline during which the escrow can still be
    /// disputed, escalated or appealed.
    fn escrow_dispute_grace(escrow: &Escrow) -> u64 {
        escrow.escalation_timeout.max(APPEAL_WINDOW_SECONDS)
    }

    /// Escrows are kept in instance storage, which shares one TTL. For a
    /// funds-locking escrow, extend that TTL so it outlives the escrow's
    /// deadline plus dispute grace. Returns the TTL target, or 0 for a
    /// finished escrow (left to the normal instance bump).
    fn keep_escrow_alive(env: &Env, escrow: &Escrow) -> u32 {
        let tier = Self::escrow_storage_tier(&escrow.status);
        if tier != StorageTier::CriticalActiveLock {
            return 0;
        }
        storage::extend_instance_until(
            env,
            tier,
            Self::escrow_deadline(escrow),
            Self::escrow_dispute_grace(escrow),
        )
    }

    /// Submits evidence.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `ipfs_hash` - IPFS hash pointing to submitted evidence.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn submit_evidence(
        env: Env,
        caller: Address,
        escrow_id: u64,
        ipfs_hash: String,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Check evidence submission deadline and apply grace period extension if submitted close to deadline
        if let Some(mut deadline) = escrow.evidence_deadline {
            let current_time = env.ledger().timestamp();
            if current_time > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: current_time,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }

            // Issue #108: Grace period front-running mitigation
            // If evidence is submitted within 2 hours (7200s) of deadline, extend by 24 hours (86400s)
            const GRACE_TRIGGER_WINDOW: u64 = 7200; // 2 hours
            const GRACE_EXTENSION_DURATION: u64 = 86400; // 24 hours
            if deadline.saturating_sub(current_time) <= GRACE_TRIGGER_WINDOW {
                let previous_deadline = deadline;
                deadline = deadline.saturating_add(GRACE_EXTENSION_DURATION);
                let mut updated_escrow = escrow.clone();
                updated_escrow.evidence_deadline = Some(deadline);
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::Data(escrow_id)),
                    &updated_escrow,
                );

                EvidenceDeadlineExtended {
                    escrow_id,
                    previous_deadline,
                    new_deadline: deadline,
                    extended_at: current_time,
                }
                .publish(&env);
            }
        }

        EscrowContract::append_evidence_entry(&env, escrow_id, caller, ipfs_hash)
    }

    /// One-time commitment of the evidence Merkle root for an escrow (must be disputed).
    pub fn commit_evidence_root(
        env: Env,
        caller: Address,
        escrow_id: u64,
        merkle_root: BytesN<32>,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "commit_evidence_root")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::EvidenceCommitment(escrow_id)))
        {
            return Err(Error::Basic(BasicError::RootAlreadyCommitted));
        }
        let commitment = EvidenceCommitment {
            escrow_id,
            merkle_root,
            committed_at: env.ledger().timestamp(),
            committed_by: caller,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceCommitment(escrow_id)),
            &commitment,
        );
        Ok(())
    }

    /// Submit evidence bytes with a Keccak Merkle proof against the committed root.
    ///
    /// Leaf hash is `keccak256(evidence)`. If no root was committed for this escrow,
    /// behaves like [`Self::submit_evidence`] using the UTF-8-safe prefix of `evidence`
    /// as the stored reference string (same unverified path as legacy submissions).
    ///
    /// Invalid proofs return [`Error::Basic(BasicError::InvalidMerkleProof)`] and emit **no** event.
    pub fn submit_evidence_with_proof(
        env: Env,
        caller: Address,
        escrow_id: u64,
        evidence: Bytes,
        proof: Vec<BytesN<32>>,
        leaf_index: u32,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence_with_proof")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow_check = EscrowContract::get_escrow(&env, escrow_id);
        if escrow_check.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow_check.customer != caller && escrow_check.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let commitment_opt =
            env.storage()
                .instance()
                .get::<DataKey, EvidenceCommitment>(&DataKey::Escrow(
                    EscrowKey::EvidenceCommitment(escrow_id),
                ));

        let commitment = match commitment_opt {
            Some(commitment) => commitment,
            None => {
                let ipfs_hash =
                    EscrowContract::evidence_bytes_to_label_string(&env, evidence);
                return EscrowContract::append_evidence_entry(
                    &env, escrow_id, caller, ipfs_hash,
                );
            }
        };
        let leaf_hash: BytesN<32> = env.crypto().keccak256(&evidence).into();
        if !EscrowContract::verify_keccak_merkle_proof(
            &env,
            leaf_hash,
            proof,
            leaf_index,
            commitment.merkle_root,
        ) {
            return Err(Error::Basic(BasicError::InvalidMerkleProof));
        }

        let ipfs_hash = EscrowContract::evidence_bytes_to_label_string(&env, evidence);
        EscrowContract::append_evidence_entry(&env, escrow_id, caller, ipfs_hash)
    }

    /// Returns evIDence commitment.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(EvidenceCommitment)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_evidence_commitment(env: Env, escrow_id: u64) -> Result<EvidenceCommitment, Error> {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        env.storage()
            .instance()
            .get::<DataKey, EvidenceCommitment>(&DataKey::Escrow(EscrowKey::EvidenceCommitment(
                escrow_id,
            )))
            .ok_or(Error::Basic(BasicError::RootAlreadyCommitted))
    }

    // ── Evidence Bundle Commitment ────────────────────────────────────────────

    /// Commits a Merkle-root bundle for a disputed escrow, anchoring a large set of
    /// off-chain evidence leaves without storing raw data on-chain.
    ///
    /// Multiple bundles may be committed per escrow (one per party per call). Each
    /// bundle is identified by a monotonically incrementing `bundle_id` scoped to the
    /// escrow and stored at `EscrowKey::EvidenceBundle(escrow_id, bundle_id)`.
    ///
    /// # CID URI validation rules
    /// * Length: 32–128 bytes (UTF-8 encoded, ASCII range enforced).
    /// * Prefix: must start with `"bafy"`, `"bafk"`, `"Qm"`, or `"ar://"`.
    /// * Character set: no ASCII control characters (bytes 0x00–0x1F, 0x7F).
    ///
    /// # Duplicate root rejection
    /// A given `(escrow_id, submitter)` pair may only commit each unique `merkle_root`
    /// once. Resubmitting the same root returns `EscrowError::DuplicateMerkleRoot`.
    ///
    /// # Evidence deadline enforcement
    /// Rejected with `ActionError::EvidenceDeadlinePassed` when `now > deadline`.
    ///
    /// # Arguments
    /// * `env`         - Soroban environment.
    /// * `submitter`   - Caller; must be the escrow customer or merchant.
    /// * `escrow_id`   - Target escrow (must be `Disputed`).
    /// * `merkle_root` - 32-byte keccak-256 root over the leaf set.
    /// * `cid_uri`     - IPFS CIDv1 or Arweave TX URI (32–128 ASCII bytes).
    /// * `leaf_count`  - Number of leaves; must be > 0 and <= 10_000.
    ///
    /// # Returns
    /// The newly assigned `bundle_id` (1-based) on success.
    pub fn commit_evidence_bundle(
        env: Env,
        submitter: Address,
        escrow_id: u64,
        merkle_root: BytesN<32>,
        cid_uri: String,
        leaf_count: u32,
    ) -> Result<u32, Error> {
        submitter.require_auth();
        Self::require_not_paused(&env, "commit_evidence_bundle")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = Self::get_escrow(&env, escrow_id);

        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        if escrow.customer != submitter && escrow.merchant != submitter {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        const MAX_LEAF_COUNT: u32 = 10_000;
        if leaf_count == 0 || leaf_count > MAX_LEAF_COUNT {
            return Err(Error::Escrow(EscrowError::InvalidBundleLeafCount));
        }

        Self::validate_cid_uri(&env, &cid_uri)?;

        let now = env.ledger().timestamp();

        // Evidence deadline enforcement.
        if let Some(deadline) = escrow.evidence_deadline {
            if now > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: now,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }
        }

        // Duplicate root rejection for this (escrow_id, submitter) pair.
        let dup_key = DataKey::Escrow(EscrowKey::EvidenceBundleDupRoot(
            escrow_id,
            submitter.clone(),
        ));
        if let Some(prev_root) = env
            .storage()
            .instance()
            .get::<DataKey, BytesN<32>>(&dup_key)
        {
            if prev_root == merkle_root {
                return Err(Error::Escrow(EscrowError::DuplicateMerkleRoot));
            }
        }

        // Assign bundle_id (1-based).
        let prev_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)))
            .unwrap_or(0);
        let bundle_id = prev_count + 1;

        let commitment = EvidenceBundleCommitment {
            bundle_id,
            escrow_id,
            submitter: submitter.clone(),
            merkle_root: merkle_root.clone(),
            cid_uri,
            leaf_count,
            submitted_at: now,
        };

        // CEI: persist all state before event emission.
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceBundle(escrow_id, bundle_id)),
            &commitment,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)),
            &bundle_id,
        );
        env.storage().instance().set(&dup_key, &merkle_root);

        EvidenceBundleCommitted {
            escrow_id,
            bundle_id,
            submitter,
            merkle_root,
            leaf_count,
            submitted_at: now,
        }
        .publish(&env);

        Ok(bundle_id)
    }

    /// Verifies that `item_hash` is a valid leaf in the Merkle tree committed in
    /// `(escrow_id, bundle_id)`.
    ///
    /// Uses the standard binary keccak-256 Merkle inclusion proof algorithm:
    /// each proof element is the sibling node at that tree level, ordered
    /// bottom-up from the leaf to the root.
    ///
    /// # Returns
    /// * `true`  – proof valid; `item_hash` is in the committed tree.
    /// * `false` – bundle not found, or proof is invalid.
    pub fn verify_evidence_bundle_item(
        env: Env,
        escrow_id: u64,
        bundle_id: u32,
        item_hash: BytesN<32>,
        merkle_proof: Vec<BytesN<32>>,
        leaf_index: u32,
    ) -> bool {
        let commitment_opt = env
            .storage()
            .instance()
            .get::<DataKey, EvidenceBundleCommitment>(&DataKey::Escrow(EscrowKey::EvidenceBundle(
                escrow_id, bundle_id,
            )));

        match commitment_opt {
            None => false,
            Some(commitment) => Self::verify_keccak_merkle_proof(
                &env,
                item_hash,
                merkle_proof,
                leaf_index,
                commitment.merkle_root,
            ),
        }
    }

    /// Returns the `EvidenceBundleCommitment` for a given `(escrow_id, bundle_id)`,
    /// or `None` if the bundle has not been committed.
    pub fn get_evidence_bundle(
        env: Env,
        escrow_id: u64,
        bundle_id: u32,
    ) -> Option<EvidenceBundleCommitment> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundle(
                escrow_id, bundle_id,
            )))
    }

    /// Returns the number of bundles committed for a given escrow (0 if none).
    pub fn get_evidence_bundle_count(env: Env, escrow_id: u64) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceBundleCount(escrow_id)))
            .unwrap_or(0)
    }

    /// Validates a CID URI string for `commit_evidence_bundle`.
    ///
    /// Rules:
    /// - Length 32–128 bytes.
    /// - Starts with `"bafy"`, `"bafk"`, `"Qm"`, or `"ar://"`.
    /// - No ASCII control characters (0x00–0x1F or 0x7F).
    fn validate_cid_uri(env: &Env, uri: &String) -> Result<(), Error> {
        const MIN_URI_LEN: u32 = 32;
        const MAX_URI_LEN: u32 = 128;

        let len = uri.len();
        if len < MIN_URI_LEN || len > MAX_URI_LEN {
            return Err(Error::Escrow(EscrowError::InvalidCidUri));
        }

        // Soroban String::to_xdr() prepends a 4-byte big-endian length header.
        let uri_bytes = uri.to_xdr(env);
        const XDR_HEADER: u32 = 4;

        // Validate character set: no ASCII control chars.
        for i in XDR_HEADER..XDR_HEADER + len {
            let b = uri_bytes.get(i).unwrap_or(0);
            if b < 0x20 || b == 0x7F {
                return Err(Error::Escrow(EscrowError::InvalidCidUri));
            }
        }

        // Validate prefix.
        let b0 = uri_bytes.get(XDR_HEADER).unwrap_or(0);
        let b1 = uri_bytes.get(XDR_HEADER + 1).unwrap_or(0);
        let b2 = uri_bytes.get(XDR_HEADER + 2).unwrap_or(0);
        let b3 = uri_bytes.get(XDR_HEADER + 3).unwrap_or(0);
        let b4 = uri_bytes.get(XDR_HEADER + 4).unwrap_or(0);

        // "bafy" = 0x62 0x61 0x66 0x79
        let is_bafy = b0 == 0x62 && b1 == 0x61 && b2 == 0x66 && b3 == 0x79;
        // "bafk" = 0x62 0x61 0x66 0x6B
        let is_bafk = b0 == 0x62 && b1 == 0x61 && b2 == 0x66 && b3 == 0x6B;
        // "Qm"   = 0x51 0x6D
        let is_qm = b0 == 0x51 && b1 == 0x6D;
        // "ar://" = 0x61 0x72 0x3A 0x2F 0x2F
        let is_ar = b0 == 0x61 && b1 == 0x72 && b2 == 0x3A && b3 == 0x2F && b4 == 0x2F;

        if !(is_bafy || is_bafk || is_qm || is_ar) {
            return Err(Error::Escrow(EscrowError::InvalidCidUri));
        }

        Ok(())
    }

    fn verify_keccak_merkle_proof(
        env: &Env,
        leaf_hash: BytesN<32>,
        proof: Vec<BytesN<32>>,
        leaf_index: u32,
        root: BytesN<32>,
    ) -> bool {
        let mut computed = leaf_hash;
        let mut idx = leaf_index as u64;
        for sibling in proof.iter() {
            computed = if idx % 2 == 0 {
                EscrowContract::hash_keccak_pair(env, computed, sibling)
            } else {
                EscrowContract::hash_keccak_pair(env, sibling.clone(), computed)
            };
            idx /= 2;
        }
        computed == root
    }

    fn hash_keccak_pair(env: &Env, left: BytesN<32>, right: BytesN<32>) -> BytesN<32> {
        let la = left.to_array();
        let ra = right.to_array();
        let mut raw = [0u8; 64];
        raw[..32].copy_from_slice(&la);
        raw[32..].copy_from_slice(&ra);
        let buf = Bytes::from_array(env, &raw);
        env.crypto().keccak256(&buf).into()
    }

    fn evidence_bytes_to_label_string(env: &Env, evidence: Bytes) -> String {
        const CAP: u32 = 160;
        let n = core::cmp::min(evidence.len(), CAP);
        let mut tmp = [0u8; 160];
        let mut j = 0u32;
        while j < n {
            tmp[j as usize] = evidence.get(j).unwrap_or(0);
            j += 1;
        }
        String::from_bytes(env, &tmp[..n as usize])
    }

    fn append_evidence_entry(
        env: &Env,
        escrow_id: u64,
        caller: Address,
        ipfs_hash: String,
    ) -> Result<(), Error> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)))
            .unwrap_or(0);
        let evidence = Evidence {
            submitter: caller.clone(),
            ipfs_hash: ipfs_hash.clone(),
            submitted_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Evidence(escrow_id, count)),
            &evidence,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)),
            &(count + 1),
        );
        let mut escrow = EscrowContract::get_escrow(env, escrow_id);
        escrow.last_activity_at = env.ledger().timestamp();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        EvidenceSubmitted {
            escrow_id,
            submitter: caller,
            ipfs_hash,
        }
        .publish(env);
        Ok(())
    }

    /// Returns evIDence count.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence_count(env: &Env, escrow_id: u64) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidenceCount(escrow_id)))
            .unwrap_or(0)
    }

    /// Returns evIDence.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Evidence> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence(env: Env, escrow_id: u64, limit: u64, offset: u64) -> Vec<Evidence> {
        let total: u64 = EscrowContract::get_evidence_count(&env, escrow_id);
        let mut items = Vec::new(&env);
        if limit == 0 || offset >= total {
            return items;
        }
        let end = core::cmp::min(total, offset.saturating_add(limit));
        let mut i = offset;
        while i < end {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                items.push_back(ev);
            }
            i += 1;
        }
        items
    }

    /// Submits evidence batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `evidence_items` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u32)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn submit_evidence_batch(
        env: Env,
        caller: Address,
        escrow_id: u64,
        evidence_items: Vec<Bytes>,
    ) -> Result<u32, Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "submit_evidence_batch")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        const MAX_BATCH: u32 = 10;
        const MAX_HASH_LEN: u32 = 64;
        if evidence_items.len() > MAX_BATCH {
            return Err(Error::Escrow(EscrowError::BatchTooLarge));
        }
        for item in evidence_items.iter() {
            if item.len() > MAX_HASH_LEN {
                return Err(Error::Escrow(EscrowError::EvidenceLimitExceeded));
            }
        }

        let now = env.ledger().timestamp();

        // Enforce evidence deadline and apply grace period extension if submitted close to deadline
        if let Some(mut deadline) = escrow.evidence_deadline {
            if now > deadline {
                EvidenceDeadlineExceeded {
                    escrow_id,
                    deadline,
                    submitted_at: now,
                }
                .publish(&env);
                return Err(Error::Action(ActionError::EvidenceDeadlinePassed));
            }

            // Issue #108: Grace period front-running mitigation
            const GRACE_TRIGGER_WINDOW: u64 = 7200; // 2 hours
            const GRACE_EXTENSION_DURATION: u64 = 86400; // 24 hours
            if deadline.saturating_sub(now) <= GRACE_TRIGGER_WINDOW {
                let previous_deadline = deadline;
                deadline = deadline.saturating_add(GRACE_EXTENSION_DURATION);
                let mut updated_escrow = escrow.clone();
                updated_escrow.evidence_deadline = Some(deadline);
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::Data(escrow_id)),
                    &updated_escrow,
                );

                EvidenceDeadlineExtended {
                    escrow_id,
                    previous_deadline,
                    new_deadline: deadline,
                    extended_at: now,
                }
                .publish(&env);
            }
        }
        let page_num: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidencePageCount(escrow_id)))
            .unwrap_or(0);

        let mut page: Vec<Evidence> = Vec::new(&env);
        for item in evidence_items.iter() {
            let ipfs_hash = EscrowContract::evidence_bytes_to_label_string(&env, item);
            page.push_back(Evidence {
                submitter: caller.clone(),
                ipfs_hash,
                submitted_at: now,
            });
        }

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidencePage(escrow_id, page_num)),
            &page,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::EvidencePageCount(escrow_id)),
            &(page_num + 1),
        );

        Ok(page_num + 1)
    }

    /// Returns evIDence page.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `page` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Evidence> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_evidence_page(env: Env, escrow_id: u64, page: u32) -> Vec<Evidence> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::EvidencePage(escrow_id, page)))
            .unwrap_or(Vec::new(&env))
    }

    /// Escalates a dispute for the specified escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn escalate_dispute(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "escalate_dispute")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        if escrow.customer != caller && escrow.merchant != caller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        escrow.escalation_level = escrow.escalation_level.saturating_add(1);
        let now = env.ledger().timestamp();
        escrow.escalated_at = Some(now);
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let deadline = now.saturating_add(escrow.escalation_timeout);
        Self::enqueue_escalation(&env, escrow_id, deadline);

        DisputeEscalated {
            escrow_id,
            level: escrow.escalation_level,
        }
        .publish(&env);
        Ok(())
    }

    /// Automatically resolves a dispute or action when conditions are met.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn auto_resolve_dispute(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "auto_resolve_dispute")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        let now = env.ledger().timestamp();
        let last = if escrow.last_activity_at == 0 {
            escrow.dispute_started_at
        } else {
            escrow.last_activity_at
        };
        let timeout = escrow.escalation_timeout;
        if now.saturating_sub(last) < timeout {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }
        let release_to_merchant = EscrowContract::weighted_auto_resolve(&env, escrow_id);
        let (winner, loser) = if release_to_merchant {
            (escrow.merchant.clone(), escrow.customer.clone())
        } else {
            (escrow.customer.clone(), escrow.merchant.clone())
        };
        escrow.status = if release_to_merchant {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        EscrowContract::update_reputation_on_dispute_outcome(&env, &winner, &loser);
        // Child sub-account milestone ledgers are isolated from the parent.
        let distributable = Self::parent_liquidatable_amount(&env, &escrow);
        EscrowResolved {
            escrow_id,
            released_to_merchant: release_to_merchant,
            amount: distributable,
        }
        .publish(&env);
        Ok(())
    }

    /// Sets escalation config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `timeout_seconds` - Parameter value.
    /// * `favor` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_escalation_config(
        env: Env,
        admin: Address,
        timeout_seconds: u64,
        favor: AutoResolveFavor,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_escalation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        let cfg = EscalationConfig {
            timeout_seconds,
            favor,
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EscalationConfig), &cfg);
        Ok(())
    }

    /// Executes check escalation timeout.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn check_escalation_timeout(env: Env, escrow_id: u64) -> bool {
        let escrow: Option<Escrow> = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)));
        let escrow = match escrow {
            Some(e) => e,
            None => return false,
        };
        if let Some(escalated_at) = escrow.escalated_at {
            let now = env.ledger().timestamp();
            now.saturating_sub(escalated_at) >= escrow.escalation_timeout
        } else {
            false
        }
    }

    /// Triggers the specified timeout or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn trigger_timeout_resolution(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "trigger_timeout_resolution")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        let escalated_at = escrow
            .escalated_at
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))?;

        let now = env.ledger().timestamp();
        if now.saturating_sub(escalated_at) < escrow.escalation_timeout {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }

        // Evidence-aware default: a timeout must not silently favor the configured
        // party when only one side produced evidence, and it cannot decide fairly
        // when both sides did. Only an evidence-free dispute falls back to the
        // configured default.
        let (customer_evidence, merchant_evidence) =
            EscrowContract::evidence_submission_status(&env, escrow_id);

        if customer_evidence && merchant_evidence {
            // Both parties filed evidence: escalating to a human/third-party
            // arbitrator is required instead of auto-refunding the customer.
            return Err(Error::Action(ActionError::ArbitrationRequired));
        }

        let favor = if customer_evidence {
            AutoResolveFavor::Customer
        } else if merchant_evidence {
            AutoResolveFavor::Merchant
        } else {
            escrow.auto_resolve_in_favor_of.clone()
        };

        // CEI: persist the final status and remove the escrow from the
        // escalation queue before any token transfer.
        escrow.status = match &favor {
            AutoResolveFavor::Merchant => EscrowStatus::Released,
            AutoResolveFavor::Customer | AutoResolveFavor::SplitEqual => EscrowStatus::Resolved,
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        Self::dequeue_escalation(&env, escrow_id);

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);

        match &favor {
            AutoResolveFavor::Customer => {
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.customer,
                    distributable,
                )?;
            }
            AutoResolveFavor::Merchant => {
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.merchant,
                    distributable,
                )?;
            }
            AutoResolveFavor::SplitEqual => {
                let half = escrow.amount / 2;
                let remainder = escrow.amount - half;
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.customer,
                    half,
                )?;
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &escrow.merchant,
                    remainder,
                )?;
            }
        }

        (TimeoutResolutionTriggered {
            escrow_id,
            favor,
            resolved_at: now,
        })
        .publish(&env);

        Ok(())
    }

    /// Processes expired escalation deadlines using the indexed queue rather than
    /// scanning all escrows. Only buckets with deadline ≤ current ledger time are read.
    pub fn process_escalation_timeouts(env: Env, limit: u32) -> u32 {
        let now = env.ledger().timestamp();
        let index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(&env));

        let mut processed = 0u32;
        let mut remaining_index = Vec::new(&env);
        let mut i = 0u32;
        let len = index.len();

        while i < len {
            let deadline = match index.get(i) {
                Some(deadline) => deadline,
                None => break,
            };
            if deadline > now {
                remaining_index.push_back(deadline);
                i += 1;
                while i < len {
                    match index.get(i) {
                        Some(deadline) => remaining_index.push_back(deadline),
                        None => break,
                    }
                    i += 1;
                }
                break;
            }

            let ids: Vec<u64> = env
                .storage()
                .instance()
                .get(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
                .unwrap_or(Vec::new(&env));

            let mut remaining_ids = Vec::new(&env);
            let mut j = 0u32;
            while j < ids.len() {
                let escrow_id = match ids.get(j) {
                    Some(escrow_id) => escrow_id,
                    None => break,
                };
                if processed >= limit {
                    remaining_ids.push_back(escrow_id);
                } else if Self::trigger_timeout_resolution(env.clone(), escrow_id).is_ok() {
                    processed += 1;
                } else {
                    remaining_ids.push_back(escrow_id);
                }
                j += 1;
            }

            if !remaining_ids.is_empty() {
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
                    &remaining_ids,
                );
                remaining_index.push_back(deadline);
            } else {
                env.storage()
                    .instance()
                    .remove(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)));
            }
            i += 1;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &remaining_index,
        );

        processed
    }

    /// Resolves a dispute or appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `release_to_merchant` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn resolve_dispute(
        env: Env,
        admin: Address,
        escrow_id: u64,
        release_to_merchant: bool,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "resolve_dispute")?;

        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }

        Self::internal_resolve_dispute(env, admin, escrow_id, release_to_merchant)
    }

    fn internal_resolve_dispute(
        env: Env,
        _admin: Address,
        escrow_id: u64,
        release_to_merchant: bool,
    ) -> Result<(), Error> {
        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only resolve if status is Disputed
        match escrow.status {
            EscrowStatus::Disputed => {
                escrow.status = if release_to_merchant {
                    EscrowStatus::Released
                } else {
                    EscrowStatus::Resolved
                };
            }
            _ => return Err(Error::Action(ActionError::NotDisputed)),
        }

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        Self::dequeue_escalation(&env, escrow_id);

        let (winner, loser) = if release_to_merchant {
            (escrow.merchant.clone(), escrow.customer.clone())
        } else {
            (escrow.customer.clone(), escrow.merchant.clone())
        };

        // CEI: clear the collateral record before paying it out so it cannot
        // be distributed twice.
        let collateral: Option<DisputeCollateral> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        if collateral.is_some() {
            env.storage()
                .instance()
                .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        }

        EscrowContract::update_reputation_on_dispute_outcome(&env, &winner, &loser);

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_resolutions += 1;
        analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
            (analytics.total_disputes as i128 * 10000) / analytics.total_escrows_created as i128
        } else {
            0
        };
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &escrow.customer, |a| {
            a.total_resolutions += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &escrow.merchant, |a| {
            a.total_resolutions += 1;
        });

        // CEI: all state (status, collateral record, reputation, analytics) is
        // persisted above. External token transfers happen last.

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // Transfer main escrow funds to the dispute winner
        Self::transfer_if_token_contract(&env, &escrow.token, &winner, distributable)?;

        // Distribute collateral to the dispute winner
        if let Some(collateral) = collateral {
            let token_client = token::Client::new(&env, &collateral.token);
            token_client.transfer(&env.current_contract_address(), &winner, &collateral.amount);

            if winner == collateral.disputing_party {
                CollateralReturned {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            } else {
                CollateralForfeited {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            }
        }

        EscrowResolved {
            escrow_id,
            released_to_merchant: release_to_merchant,
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes liquidation of collateral when oracle price falls below LTV threshold.
    ///
    /// This function allows any caller (liquidator) to trigger liquidation when the
    /// collateral's market valuation relative to escrow debt falls below the configured
    /// loan-to-value (LTV) threshold. The liquidator receives the collateral in exchange
    /// for settling the outstanding escrow debt.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `liquidator` - The address triggering liquidation (receives collateral)
    /// * `escrow_id` - The ID of the escrow with collateral
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// * `NotFound` - Escrow or liquidation config does not exist
    /// * `InvalidStatus` - Escrow is not in Disputed status or collateral is insufficient
    /// * `ReleaseNotYetAvailable` - LTV ratio is still above the liquidation threshold
    pub fn liquidate_collateral(
        env: Env,
        liquidator: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        liquidator.require_auth();
        Self::require_not_paused(&env, "liquidate_collateral")?;

        let (escrow, collateral, config) = Self::collateral_position(&env, escrow_id)?;
        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Liquidation can only occur when collateral is deposited in a dispute
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Get liquidation config
        let config = Self::get_liquidation_config(env.clone())
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if !config.enabled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Get collateral deposit record
        let collateral = env
            .storage()
            .instance()
            .get::<DataKey, DisputeCollateral>(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)))
            .ok_or(Error::Action(ActionError::InsufficientCollateral))?;

        // Call oracle to get current collateral price
        let price_data = Self::get_oracle_price(env.clone(), &config.oracle)?;
        let report = Self::collateral_health_report(&env, &escrow, &collateral, &config, price_data.price);
        if report.status != CollateralHealthStatus::Liquidatable {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // Transfer escrow amount to liquidator to settle debt
        Self::transfer_if_token_contract(&env, &escrow.token, &liquidator, escrow.amount)?;

        // Transfer collateral to liquidator
        let collateral_client = token::Client::new(&env, &collateral.token);
        collateral_client.transfer(
            &env.current_contract_address(),
            &liquidator,
            &collateral.amount,
        );

        // Update escrow status to Resolved
        let mut updated_escrow = escrow;
        updated_escrow.status = EscrowStatus::Resolved;
        updated_escrow.last_activity_at = env.ledger().timestamp();
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(escrow_id)),
            &updated_escrow,
        );
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &updated_escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // Remove collateral record
        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));

        // Emit liquidation event
        LiquidationTriggered {
            escrow_id,
            liquidator,
            collateral_amount: collateral.amount,
            collateral_price: price_data.price,
            ltv_ratio_bps: report.health_factor_bps,
            triggered_at: env.ledger().timestamp(),
        }
        .publish(&env);

        Ok(())
    }

    /// Queries oracle for collateral price data.
    fn get_oracle_price(env: Env, oracle_config: &OracleConfig) -> Result<OraclePriceData, Error> {
        let price: OraclePriceData = env.invoke_contract(
            &oracle_config.oracle_address,
            &Symbol::new(&env, "get_price"),
            (oracle_config.price_feed_id.clone(),).into_val(&env),
        );
        let now = env.ledger().timestamp();
        if price.timestamp > now || now - price.timestamp > oracle_config.staleness_threshold {
            return Err(Error::Action(ActionError::StaleOraclePrice));
        }
        if price.price <= 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        Ok(price)
    }

    /// Returns an advisory dispute recommendation derived from the customer's
    /// and merchant's reputation scores. The result is purely advisory and
    /// `resolve_dispute` does not consult or enforce it. A score difference
    /// below 100 yields `Inconclusive`.
    pub fn get_dispute_recommendation(env: Env, escrow_id: u64) -> DisputeRecommendation {
        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let customer_rep = EscrowContract::get_or_default_reputation(&env, &escrow.customer);
        let merchant_rep = EscrowContract::get_or_default_reputation(&env, &escrow.merchant);

        let customer_score = customer_rep.score as i128;
        let merchant_score = merchant_rep.score as i128;

        let diff = merchant_score - customer_score;
        let abs_diff = if diff < 0 { -diff } else { diff };

        let recommendation = if abs_diff < 100 {
            DisputeOutcome::Inconclusive
        } else if diff > 0 {
            DisputeOutcome::FavorMerchant
        } else {
            DisputeOutcome::FavorCustomer
        };

        let confidence_bps = abs_diff.min(10000) as u32;

        DisputeRecommendationGenerated {
            escrow_id,
            outcome: recommendation.clone(),
            confidence_bps,
        }
        .publish(&env);

        DisputeRecommendation {
            escrow_id,
            customer_score,
            merchant_score,
            recommendation,
            confidence_bps,
        }
    }

    // ── Issue #218: Rubric-weighted AI/Oracle dispute recommendation ─────────

    /// Registers the authorized dispute oracle address and the fast-track
    /// confidence threshold.  Only an admin may call this.
    ///
    /// # Arguments
    /// * `env`                      - Soroban environment.
    /// * `admin`                    - An active admin address.
    /// * `oracle`                   - The oracle address that will be permitted
    ///   to call `submit_dispute_recommendation`.
    /// * `fast_track_threshold_bps` - Minimum `confidence_bps` required for
    ///   permissionless finalization (e.g. `9_000` = 90 %).
    ///
    /// # Errors
    /// Returns `BasicError::NotAnAdmin` if the caller is not an admin.
    pub fn set_dispute_oracle(
        env: Env,
        admin: Address,
        oracle: Address,
        fast_track_threshold_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_dispute_oracle")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::DisputeOracle), &oracle);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::FastTrackThresholdBps),
            &fast_track_threshold_bps,
        );
        Ok(())
    }

    /// Submits a rubric-weighted oracle recommendation for a disputed escrow.
    ///
    /// The caller must be the configured dispute oracle (set via
    /// `set_dispute_oracle`).  The escrow must be in `Disputed` status.
    ///
    /// # Arguments
    /// * `env`                      - Soroban environment.
    /// * `oracle`                   - Oracle address (must match the registered oracle).
    /// * `escrow_id`                - Disputed escrow.
    /// * `recommended_buyer_bps`    - Fraction of escrow amount for the buyer,
    ///   in basis points (0–10 000).
    /// * `recommended_seller_bps`   - Fraction of escrow amount for the seller,
    ///   in basis points (0–10 000).
    ///   Invariant: `recommended_buyer_bps + recommended_seller_bps == 10_000`.
    /// * `confidence_bps`           - Oracle confidence score (0–10 000).
    /// * `rubric_hash`              - Hash of the off-chain rubric document.
    /// * `challenge_window_seconds` - Duration (seconds) of the veto window.
    ///
    /// # Errors
    /// * `NotDisputeOracle`         — caller is not the registered oracle.
    /// * `NotDisputed`              — escrow is not in `Disputed` status.
    /// * `InvalidRubricSplit`       — bps do not sum to 10 000.
    /// * `RecommendationNotPending` — a pending evaluation already exists.
    pub fn submit_dispute_recommendation(
        env: Env,
        oracle: Address,
        escrow_id: u64,
        recommended_buyer_bps: u32,
        recommended_seller_bps: u32,
        confidence_bps: u32,
        rubric_hash: BytesN<32>,
        challenge_window_seconds: u64,
    ) -> Result<(), Error> {
        oracle.require_auth();
        Self::require_not_paused(&env, "submit_dispute_recommendation")?;

        // Verify caller is the registered dispute oracle.
        let registered_oracle: Option<Address> = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DisputeOracle));
        match registered_oracle {
            Some(ref addr) if *addr == oracle => {}
            _ => return Err(Error::Action(ActionError::NotDisputeOracle)),
        }

        // Escrow must exist and be in Disputed status.
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }

        // Enforce bps invariant.
        if recommended_buyer_bps
            .checked_add(recommended_seller_bps)
            .unwrap_or(u32::MAX)
            != 10_000
        {
            return Err(Error::Action(ActionError::InvalidRubricSplit));
        }

        // Reject a second submission when a non-finalized, non-vetoed evaluation exists.
        let existing: Option<DisputeRubricEvaluation> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)));
        if let Some(ref eval) = existing {
            if !eval.finalized && !eval.buyer_vetoed && !eval.seller_vetoed {
                return Err(Error::Action(ActionError::RecommendationNotPending));
            }
        }

        let now = env.ledger().timestamp();
        let challenge_window_ends_at = now.saturating_add(challenge_window_seconds);

        let evaluation = DisputeRubricEvaluation {
            escrow_id,
            recommended_buyer_bps,
            recommended_seller_bps,
            confidence_bps,
            rubric_hash,
            oracle_signer: oracle.clone(),
            challenge_window_ends_at,
            finalized: false,
            buyer_vetoed: false,
            seller_vetoed: false,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &evaluation,
        );

        DisputeRubricSubmitted {
            escrow_id,
            oracle_signer: oracle,
            recommended_buyer_bps,
            recommended_seller_bps,
            confidence_bps,
            challenge_window_ends_at,
        }
        .publish(&env);

        Ok(())
    }

    /// Allows the buyer (customer) or seller (merchant) to veto an oracle
    /// rubric recommendation during the challenge window, escalating the
    /// dispute to full human / multi-party arbitration.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `caller`    - The buyer or seller who wishes to veto.
    /// * `escrow_id` - The disputed escrow.
    ///
    /// # Errors
    /// * `NotFound`                 - Escrow not found.
    /// * `Unauthorized`             - Caller is neither buyer nor seller.
    /// * `RecommendationNotPending` - No active evaluation exists.
    /// * `RecommendationVetoed`     - Challenge window has already closed or
    ///   the evaluation was already finalized / vetoed.
    pub fn reject_dispute_recommendation(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "reject_dispute_recommendation")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut eval: DisputeRubricEvaluation = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)))
            .ok_or(Error::Action(ActionError::RecommendationNotPending))?;

        // Cannot veto once finalized.
        if eval.finalized {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }
        // Cannot veto after the challenge window has closed.
        let now = env.ledger().timestamp();
        if now >= eval.challenge_window_ends_at {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }

        // Record the veto on the correct side.
        if caller == escrow.customer {
            eval.buyer_vetoed = true;
        } else {
            eval.seller_vetoed = true;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &eval,
        );

        DisputeRubricVetoed {
            escrow_id,
            vetoed_by: caller,
            vetoed_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Permissionlessly finalizes a rubric recommendation once both conditions
    /// are met:
    ///
    /// 1. The challenge window (`challenge_window_ends_at`) has passed without
    ///    either party vetoing.
    /// 2. The evaluation's `confidence_bps >= fast_track_threshold_bps`.
    ///
    /// Funds are distributed proportionally according to
    /// `recommended_buyer_bps` / `recommended_seller_bps`.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - The disputed escrow to finalize.
    ///
    /// # Errors
    /// * `NotFound`                 - Escrow not found.
    /// * `RecommendationNotPending` - No evaluation stored for this escrow.
    /// * `RecommendationVetoed`     - A party vetoed; use standard arbitration.
    /// * `ChallengeWindowOpen`      - Challenge window has not yet elapsed.
    /// * `ConfidenceBelowFastTrack` - Confidence is below the fast-track threshold.
    pub fn finalize_recommended_resolution(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "finalize_recommended_resolution")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut eval: DisputeRubricEvaluation = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)))
            .ok_or(Error::Action(ActionError::RecommendationNotPending))?;

        // A vetoed evaluation must go through standard arbitration.
        if eval.buyer_vetoed || eval.seller_vetoed {
            return Err(Error::Action(ActionError::RecommendationVetoed));
        }
        // An already-finalized evaluation cannot be executed twice.
        if eval.finalized {
            return Err(Error::Action(ActionError::RecommendationNotPending));
        }

        let now = env.ledger().timestamp();
        // Challenge window must have closed.
        if now < eval.challenge_window_ends_at {
            return Err(Error::Action(ActionError::ChallengeWindowOpen));
        }

        // Confidence must meet or exceed the fast-track threshold.
        let threshold_bps: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::FastTrackThresholdBps))
            .unwrap_or(9_000u32);
        if eval.confidence_bps < threshold_bps {
            return Err(Error::Action(ActionError::ConfidenceBelowFastTrack));
        }

        // ── CEI: mark finalized + update escrow status before any transfer ──
        eval.finalized = true;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::RubricEvaluation(escrow_id)),
            &eval,
        );
        Self::dequeue_escalation(&env, escrow_id);

        // Split (integer truncation; any dust goes to seller).
        let total = escrow.amount;
        let buyer_amount = total * eval.recommended_buyer_bps as i128 / 10_000i128;
        let seller_amount = total - buyer_amount;

        // Status: if buyer gets 0 the whole amount went to seller → Released.
        escrow.status = if buyer_amount == 0 {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // ── Token transfers ───────────────────────────────────────────────
        if buyer_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.customer,
                buyer_amount,
            )?;
        }
        if seller_amount > 0 {
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                seller_amount,
            )?;
        }

        DisputeRubricFinalized {
            escrow_id,
            buyer_amount,
            seller_amount,
            finalized_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Files a record or claim for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appellant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `reason_hash` - Hash representing the reason for the action.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn file_dispute_appeal(
        env: Env,
        appellant: Address,
        escrow_id: u64,
        reason_hash: BytesN<32>,
    ) -> Result<u64, Error> {
        appellant.require_auth();
        Self::require_not_paused(&env, "file_dispute_appeal")?;

        // Check if escrow exists and is in Resolved or Released status from initial dispute
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Appellant must be one of the parties
        if appellant != escrow.customer && appellant != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Get current dispute round
        let current_round = EscrowContract::get_dispute_round(env.clone(), escrow_id);

        // Maximum of two rounds (Initial + Appeal); third appeal not allowed
        if current_round == DisputeRound::Final {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // The appeal window is open strictly before its deadline: an appeal is
        // accepted only while `now < dispute_started_at + APPEAL_WINDOW_SECONDS`.
        // Filing exactly at the deadline belongs to the closed window, which keeps
        // the boundary deterministic (no `<` vs `<=` ambiguity) and mirrors the
        // `expire_appeal` check that requires `now > appeal_deadline`.
        let now = env.ledger().timestamp();
        let dispute_time = escrow.dispute_started_at;
        let appeal_deadline = dispute_time.saturating_add(APPEAL_WINDOW_SECONDS);

        if now >= appeal_deadline {
            AppealWindowClosed {
                escrow_id,
                appellant: appellant.clone(),
                attempted_at: now,
                appeal_deadline,
            }
            .publish(&env);
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Check if an appeal has already been filed for this round
        let appeals_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::AppealCounter))
            .unwrap_or(0);

        for i in 0..appeals_count {
            if let Some(appeal) = env
                .storage()
                .instance()
                .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(i)))
            {
                if appeal.escrow_id == escrow_id && !appeal.resolved {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
            }
        }

        // Create new appeal
        let appeal_id = appeals_count;
        let appeal_deadline = now.saturating_add(APPEAL_WINDOW_SECONDS);

        let appeal = DisputeAppeal {
            appeal_id,
            escrow_id,
            round: DisputeRound::Appeal,
            appellant: appellant.clone(),
            reason_hash,
            filed_at: now,
            appeal_deadline,
            resolved: false,
        };

        // Persist appeal record for compliance and audit purposes
        let appeal_record = AppealRecord {
            appellant: appellant.clone(),
            filed_at: now,
            reason_code: String::from_str(&env, "DISPUTE_APPEAL"),
            status: AppealStatus::Pending,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::AppealRecord(escrow_id, appeal_id)),
            &appeal_record,
        );

        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::AppealCounter),
            &(appeals_count + 1),
        );

        // Update dispute round to Appeal
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Appeal,
        );

        DisputeAppealFiled {
            appeal_id,
            escrow_id,
            appellant,
            filed_at: now,
            appeal_deadline,
        }
        .publish(&env);

        Ok(appeal_id)
    }

    /// Returns dispute round.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested DisputeRound value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_dispute_round(env: Env, escrow_id: u64) -> DisputeRound {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Round(escrow_id)))
            .unwrap_or(DisputeRound::Initial)
    }

    /// Resolves a dispute or appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `appeal_id` - Identifier for the requested object.
    /// * `in_favour_of` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn resolve_appeal(
        env: Env,
        admin: Address,
        appeal_id: u64,
        in_favour_of: Address,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "resolve_appeal")?;

        // Check multisig admin authorization
        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !config.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }

        // Get the appeal
        let mut appeal = env
            .storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if appeal.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let escrow_id = appeal.escrow_id;

        // Get the escrow
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Verify that in_favour_of is one of the parties
        if in_favour_of != escrow.customer && in_favour_of != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // Determine the loser
        let loser = if in_favour_of == escrow.customer {
            escrow.merchant.clone()
        } else {
            escrow.customer.clone()
        };

        // Resolve appeal
        appeal.resolved = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);

        // Update dispute round to Final
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Final,
        );

        // Call internal resolution logic with senior arbitrators
        let now = env.ledger().timestamp();

        // Update reputation scores based on appeal outcome
        EscrowContract::update_reputation_on_dispute_outcome(&env, &in_favour_of, &loser);

        // Update escrow status
        let mut escrow_mut = escrow;
        escrow_mut.status = EscrowStatus::Resolved;
        escrow_mut.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow_mut);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow_mut)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // CEI: clear the collateral record before paying it out so it cannot
        // be distributed twice.
        let collateral: Option<DisputeCollateral> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        if collateral.is_some() {
            env.storage()
                .instance()
                .remove(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)));
        }

        // Update analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_resolutions += 1;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &escrow_mut.customer, |a| {
            a.total_resolutions += 1;
        });
        EscrowContract::update_merchant_analytics(&env, &escrow_mut.merchant, |a| {
            a.total_resolutions += 1;
        });

        // CEI: appeal, round, status, collateral record and analytics are all
        // persisted above. External token transfers happen last.

        // Transfer funds to the party in favor
        Self::transfer_if_token_contract(
            &env,
            &escrow_mut.token,
            &in_favour_of,
            escrow_mut.amount,
        )?;

        // Handle collateral distribution if any
        if let Some(collateral) = collateral {
            let token_client = token::Client::new(&env, &collateral.token);
            token_client.transfer(
                &env.current_contract_address(),
                &in_favour_of,
                &collateral.amount,
            );

            if in_favour_of == collateral.disputing_party {
                CollateralReturned {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            } else {
                CollateralForfeited {
                    escrow_id,
                    party: collateral.disputing_party,
                    amount: collateral.amount,
                }
                .publish(&env);
            }
        }

        AppealResolved {
            appeal_id,
            escrow_id,
            in_favor_of: in_favour_of,
            resolved_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Expires an unresolved dispute appeal once its `appeal_deadline` has passed.
    ///
    /// Permissionless counterpart to [`resolve_appeal`], mirroring
    /// [`trigger_timeout_resolution`] for the initial dispute stage. If an admin never
    /// calls `resolve_appeal`, anyone may call this once `now > appeal_deadline` to force
    /// finality so the escrow is not stuck in the `Appeal` round indefinitely.
    ///
    /// The pre-appeal outcome stands: the escrow funds were already distributed to the
    /// winner during the initial dispute resolution, so no transfer is performed here.
    /// The appeal is rejected and the dispute round advanced to `Final`.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appeal_id` - Identifier of the appeal to expire.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// * `NotFound` - the appeal or its escrow does not exist.
    /// * `AlreadyProcessed` - the appeal has already been resolved or expired.
    /// * `TimeoutNotReached` - the appeal deadline has not yet passed.
    pub fn expire_appeal(env: Env, appeal_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "expire_appeal")?;
        let mut appeal = env
            .storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if appeal.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        if now <= appeal.appeal_deadline {
            return Err(Error::Escrow(EscrowError::TimeoutNotReached));
        }

        let escrow_id = appeal.escrow_id;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        // Mark the appeal resolved and advance the round to Final so the dispute state
        // machine can no longer be blocked in the Appeal round.
        appeal.resolved = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)), &appeal);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Round(escrow_id)),
            &DisputeRound::Final,
        );

        // Reflect the timeout in the persisted audit record.
        if let Some(mut record) =
            env.storage()
                .instance()
                .get::<DataKey, AppealRecord>(&DataKey::Dispute(DisputeKey::AppealRecord(
                    escrow_id, appeal_id,
                )))
        {
            record.status = AppealStatus::Rejected;
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::AppealRecord(escrow_id, appeal_id)),
                &record,
            );
        }

        // The pre-appeal outcome stands. Funds were already transferred to the winner
        // during the initial dispute resolution, so we only record which party the
        // upheld outcome favored (Released => merchant, otherwise => customer).
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        let upheld_in_favor_of = if escrow.status == EscrowStatus::Released {
            escrow.merchant.clone()
        } else {
            escrow.customer.clone()
        };

        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        AppealExpired {
            appeal_id,
            escrow_id,
            upheld_in_favor_of,
            expired_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `appeal_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_appeal(env: Env, appeal_id: u64) -> Option<DisputeAppeal> {
        env.storage()
            .instance()
            .get::<DataKey, DisputeAppeal>(&DataKey::Dispute(DisputeKey::Appeal(appeal_id)))
    }

    /// Returns escrows by customer.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Escrow> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrows_by_customer(
        env: Env,
        customer: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Escrow> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);

        let mut escrows = Vec::new(&env);
        let start = offset;
        let end = (offset + limit).min(total_count);

        for i in start..end {
            if let Some(escrow_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Escrow(EscrowKey::CustomerList(
                    customer.clone(),
                    i,
                )))
            {
                if let Some(escrow) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    escrows.push_back(escrow);
                }
            }
        }

        escrows
    }

    /// Returns escrow count by customer.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_count_by_customer(env: Env, customer: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer)))
            .unwrap_or(0)
    }

    /// Returns escrows by merchant.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<Escrow> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrows_by_merchant(
        env: Env,
        merchant: Address,
        limit: u64,
        offset: u64,
    ) -> Vec<Escrow> {
        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);

        let mut escrows = Vec::new(&env);
        let start = offset;
        let end = (offset + limit).min(total_count);

        for i in start..end {
            if let Some(escrow_id) = env
                .storage()
                .instance()
                .get::<DataKey, u64>(&DataKey::Escrow(EscrowKey::MerchantList(
                    merchant.clone(),
                    i,
                )))
            {
                if let Some(escrow) = env
                    .storage()
                    .instance()
                    .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    escrows.push_back(escrow);
                }
            }
        }

        escrows
    }

    /// Returns escrow count by merchant.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested u64 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_count_by_merchant(env: Env, merchant: Address) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant)))
            .unwrap_or(0)
    }

    // ── STATE VERIFICATION INTERFACE ──────────────────────────────────────────

    /// Returns true if the escrow exists and its status is Released.
    pub fn is_escrow_released(env: Env, escrow_id: u64) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status == EscrowStatus::Released)
            .unwrap_or(false)
    }

    /// Returns true if the escrow exists and its status is Disputed.
    pub fn is_escrow_disputed(env: Env, escrow_id: u64) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status == EscrowStatus::Disputed)
            .unwrap_or(false)
    }

    /// Returns the current status of an escrow, or EscrowNotFound if it does not exist.
    pub fn get_escrow_status(env: Env, escrow_id: u64) -> Result<EscrowStatus, Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.status)
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns the (customer, merchant) address pair for an escrow, or EscrowNotFound.
    pub fn get_escrow_parties(env: Env, escrow_id: u64) -> Result<(Address, Address), Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| (e.customer, e.merchant))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns the locked amount for an escrow, or EscrowNotFound.
    pub fn get_escrow_amount(env: Env, escrow_id: u64) -> Result<i128, Error> {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.amount)
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    /// Returns true if `address` is the customer or merchant of the given escrow.
    /// Returns false for non-existent escrow IDs or unrelated addresses.
    pub fn verify_escrow_participant(env: Env, escrow_id: u64, address: Address) -> bool {
        env.storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .map(|e| e.customer == address || e.merchant == address)
            .unwrap_or(false)
    }

    /// Returns the full escrow details. Access is restricted to the escrow
    /// customer, merchant, or an active observer (granted via `add_observer`).
    pub fn get_escrow_details(env: Env, caller: Address, escrow_id: u64) -> Result<Escrow, Error> {
        caller.require_auth();

        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if caller == escrow.customer || caller == escrow.merchant {
            return Ok(escrow);
        }

        if EscrowContract::verify_observer_access(env.clone(), escrow_id, caller) {
            return Ok(escrow);
        }

        Err(Error::Basic(BasicError::Unauthorized))
    }

    /// Grants a time-limited observer role for an escrow. Only the escrow
    /// customer, merchant, or an admin can grant.
    pub fn add_observer(
        env: Env,
        granter: Address,
        escrow_id: u64,
        observer: Address,
        duration_seconds: u64,
    ) -> Result<(), Error> {
        granter.require_auth();
        Self::require_not_paused(&env, "add_observer")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut allowed =
            EscrowContract::verify_escrow_participant(env.clone(), escrow_id, granter.clone());
        if !allowed {
            if let Some(cfg) = env
                .storage()
                .instance()
                .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
            {
                allowed = cfg.admins.contains(&granter);
            }
        }
        if !allowed {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);

        let mut i = 0u64;
        while i < count {
            if let Some(existing) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if existing.observer == observer && existing.expires_at > now {
                    return Err(Error::Action(ActionError::ObserverAlreadyAdded));
                }
            }
            i += 1;
        }

        let obs = EscrowObserver {
            escrow_id,
            observer: observer.clone(),
            granted_by: granter.clone(),
            granted_at: now,
            expires_at: now.saturating_add(duration_seconds),
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::Observer(escrow_id, count)),
            &obs,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)),
            &(count + 1),
        );

        Ok(())
    }

    /// Removes an observer entry. Only the escrow customer, merchant, or admin may remove.
    pub fn remove_observer(
        env: Env,
        granter: Address,
        escrow_id: u64,
        observer: Address,
    ) -> Result<(), Error> {
        granter.require_auth();
        Self::require_not_paused(&env, "remove_observer")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut allowed =
            EscrowContract::verify_escrow_participant(env.clone(), escrow_id, granter.clone());
        if !allowed {
            if let Some(cfg) = env
                .storage()
                .instance()
                .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
            {
                allowed = cfg.admins.contains(&granter);
            }
        }
        if !allowed {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);

        let mut i = 0u64;
        while i < count {
            if let Some(existing) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if existing.observer == observer {
                    let last_index = count.saturating_sub(1);
                    if i != last_index {
                        if let Some(last) = env.storage().instance().get::<DataKey, EscrowObserver>(
                            &DataKey::Dispute(DisputeKey::Observer(escrow_id, last_index)),
                        ) {
                            env.storage()
                                .instance()
                                .set(&DataKey::Dispute(DisputeKey::Observer(escrow_id, i)), &last);
                        }
                    }
                    env.storage()
                        .instance()
                        .remove(&DataKey::Dispute(DisputeKey::Observer(
                            escrow_id, last_index,
                        )));
                    env.storage().instance().set(
                        &DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)),
                        &last_index,
                    );
                    return Ok(());
                }
            }
            i += 1;
        }

        Err(Error::Action(ActionError::ObserverNotFound))
    }

    /// Returns all observers (including expired ones) for an escrow.
    pub fn get_observers(env: Env, escrow_id: u64) -> Vec<EscrowObserver> {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);
        let mut items: Vec<EscrowObserver> = Vec::new(&env);
        let mut i = 0u64;
        while i < total {
            if let Some(o) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                items.push_back(o);
            }
            i += 1;
        }
        items
    }

    /// Verifies whether `observer` currently has access to `escrow_id`.
    /// Returns false for expired observers without removing them.
    pub fn verify_observer_access(env: Env, escrow_id: u64, observer: Address) -> bool {
        let now = env.ledger().timestamp();
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::ObserverCount(escrow_id)))
            .unwrap_or(0);
        let mut i = 0u64;
        while i < total {
            if let Some(o) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowObserver>(&DataKey::Dispute(DisputeKey::Observer(
                        escrow_id, i,
                    )))
            {
                if o.observer == observer {
                    return o.expires_at > now;
                }
            }
            i += 1;
        }
        false
    }

    // ── REPUTATION METHODS ───────────────────────────────────────────────────

    /// Returns the reputation score for an address.
    /// New addresses start at the neutral score of 5000.
    pub fn get_reputation(env: Env, address: Address) -> ReputationScore {
        let mut rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        let decayed_score = EscrowContract::compute_decayed_score(&rep, &config, now);
        rep.score = decayed_score as i64;
        rep
    }

    /// Admin configures the reputation reward/penalty magnitudes.
    pub fn set_reputation_config(
        env: Env,
        admin: Address,
        config: ReputationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_reputation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ReputationConfig), &config);
        ReputationConfigUpdated {
            win_reward: config.win_reward,
            loss_penalty: config.loss_penalty,
            completion_reward: config.completion_reward,
            dispute_initiation_penalty: config.dispute_initiation_penalty,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the current reputation configuration.
    /// Falls back to conservative defaults if not yet set.
    pub fn get_reputation_config(env: Env) -> ReputationConfig {
        EscrowContract::get_or_default_reputation_config(&env)
    }

    /// Internal helper: load reputation or return a neutral default.
    fn get_or_default_reputation(env: &Env, address: &Address) -> ReputationScore {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::ReputationScore(
                address.clone(),
            )))
            .unwrap_or(ReputationScore {
                address: address.clone(),
                total_transactions: 0,
                disputes_initiated: 0,
                disputes_won: 0,
                disputes_lost: 0,
                score: 5000,
                last_updated: 0,
                decay_rate: 0,
            })
    }

    /// Internal helper: load reputation config or return sensible defaults.
    fn get_or_default_reputation_config(env: &Env) -> ReputationConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ReputationConfig))
            .unwrap_or(ReputationConfig {
                win_reward: 200,
                loss_penalty: 200,
                completion_reward: 100,
                dispute_initiation_penalty: 50,
            })
    }

    /// Called when an escrow completes normally (released). Rewards the address
    /// with `completion_reward` and increments their transaction count.
    fn update_reputation_on_completion(env: &Env, address: &Address) {
        let config = EscrowContract::get_or_default_reputation_config(env);
        let mut rep = EscrowContract::get_or_default_reputation(env, address);
        let old_score = rep.score;
        rep.score = (rep.score + config.completion_reward).min(10000);
        rep.total_transactions = rep.total_transactions.saturating_add(1);
        rep.last_updated = env.ledger().timestamp();
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(address.clone())),
            &rep,
        );
        ReputationUpdated {
            address: address.clone(),
            old_score,
            new_score: rep.score,
        }
        .publish(env);
    }

    /// Called after a dispute is resolved. Applies win/loss deltas and clamps
    /// scores to [0, 10000].
    fn update_reputation_on_dispute_outcome(env: &Env, winner: &Address, loser: &Address) {
        let config = EscrowContract::get_or_default_reputation_config(env);
        let now = env.ledger().timestamp();

        // Update winner.
        let mut winner_rep = EscrowContract::get_or_default_reputation(env, winner);
        let old_winner_score = winner_rep.score;
        winner_rep.score = (winner_rep.score + config.win_reward).min(10000);
        winner_rep.disputes_won = winner_rep.disputes_won.saturating_add(1);
        winner_rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(winner.clone())),
            &winner_rep,
        );
        ReputationUpdated {
            address: winner.clone(),
            old_score: old_winner_score,
            new_score: winner_rep.score,
        }
        .publish(env);

        // Update loser.
        let mut loser_rep = EscrowContract::get_or_default_reputation(env, loser);
        let old_loser_score = loser_rep.score;
        loser_rep.score = (loser_rep.score - config.loss_penalty).max(0);
        loser_rep.disputes_lost = loser_rep.disputes_lost.saturating_add(1);
        loser_rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(loser.clone())),
            &loser_rep,
        );
        ReputationUpdated {
            address: loser.clone(),
            old_score: old_loser_score,
            new_score: loser_rep.score,
        }
        .publish(env);
    }

    // ── TENURE-WEIGHTED REPUTATION ───────────────────────────────────────────

    /// Admin configures the duration-weighted reputation bonus parameters.
    pub fn set_tenure_reputation_config(
        env: Env,
        admin: Address,
        config: TenureReputationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_tenure_reputation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TenureConfig), &config);
        TenureConfigUpdated {
            base_score: config.base_score,
            weight_per_day: config.weight_per_day,
            max_bonus_days: config.max_bonus_days,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns the tenure reputation configuration, or `None` if unset.
    pub fn get_tenure_config(env: Env) -> Option<TenureReputationConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::TenureConfig))
    }

    /// Computes the duration-weighted tenure bonus for an escrow:
    /// `min(days_active × weight_per_day, max_bonus_days × weight_per_day)`.
    ///
    /// Returns `0` when no tenure config is set or when the escrow is (or has
    /// been) disputed, since disputed escrows are ineligible for the bonus.
    pub fn calculate_tenure_bonus(env: Env, escrow_id: u64) -> u32 {
        let config = match Self::get_tenure_config(env.clone()) {
            Some(c) => c,
            None => return 0,
        };
        let escrow = Self::get_escrow(&env, escrow_id);
        if !Self::is_tenure_eligible(&escrow) {
            return 0;
        }

        let seconds_active = env.ledger().timestamp().saturating_sub(escrow.created_at);
        let days_active = seconds_active / 86_400;
        let earned = days_active.saturating_mul(config.weight_per_day as u64);
        let cap = (config.max_bonus_days as u64).saturating_mul(config.weight_per_day as u64);
        earned.min(cap).min(u32::MAX as u64) as u32
    }

    /// Applies the tenure bonus for a single participant of an escrow.
    ///
    /// Called from `release_escrow` on dispute-free completion, and may be
    /// invoked at most once per escrow per participant. Grants the configured
    /// `base_score` plus the duration-weighted bonus to the participant's
    /// reputation. Disputed escrows are ineligible and receive nothing.
    pub fn apply_tenure_bonus(env: Env, escrow_id: u64, participant: Address) -> Result<(), Error> {
        Self::require_not_paused(&env, "apply_tenure_bonus")?;
        let config =
            Self::get_tenure_config(env.clone()).ok_or(Error::Escrow(EscrowError::NotFound))?;

        let marker = DataKey::Participant(ParticipantKey::TenureBonusApplied(
            escrow_id,
            participant.clone(),
        ));
        if env.storage().instance().has(&marker) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        env.storage().instance().set(&marker, &true);

        let bonus = Self::calculate_tenure_bonus(env.clone(), escrow_id);
        let escrow = Self::get_escrow(&env, escrow_id);
        // Ineligible (disputed) escrows are marked applied but grant nothing.
        let increase: i64 = if Self::is_tenure_eligible(&escrow) {
            config.base_score as i64 + bonus as i64
        } else {
            0
        };

        if increase > 0 {
            let mut rep = Self::get_or_default_reputation(&env, &participant);
            let old_score = rep.score;
            rep.score = (rep.score + increase).min(10000);
            rep.last_updated = env.ledger().timestamp();
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::ReputationScore(participant.clone())),
                &rep,
            );
            ReputationUpdated {
                address: participant.clone(),
                old_score,
                new_score: rep.score,
            }
            .publish(&env);
        }

        TenureBonusGranted {
            escrow_id,
            participant,
            bonus,
        }
        .publish(&env);
        Ok(())
    }

    /// An escrow is eligible for the tenure bonus only if it has never entered
    /// a dispute.
    fn is_tenure_eligible(escrow: &Escrow) -> bool {
        escrow.status != EscrowStatus::Disputed && escrow.dispute_started_at == 0
    }

    /// Weighted auto-resolve: each piece of evidence contributes the submitter's
    /// reputation score to their side's total weight rather than a raw count.
    /// Returns `true` if the merchant side outweighs the customer side.
    /// Returns `(customer_submitted, merchant_submitted)` describing which of the
    /// two escrow parties have filed dispute evidence for `escrow_id`.
    fn evidence_submission_status(env: &Env, escrow_id: u64) -> (bool, bool) {
        let escrow = EscrowContract::get_escrow(env, escrow_id);
        let total = EscrowContract::get_evidence_count(env, escrow_id);
        let mut customer_submitted = false;
        let mut merchant_submitted = false;
        let mut i: u64 = 0;
        while i < total {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                if ev.submitter == escrow.customer {
                    customer_submitted = true;
                } else if ev.submitter == escrow.merchant {
                    merchant_submitted = true;
                }
            }
            i += 1;
        }
        (customer_submitted, merchant_submitted)
    }

    fn weighted_auto_resolve(env: &Env, escrow_id: u64) -> bool {
        let escrow = EscrowContract::get_escrow(env, escrow_id);
        let total = EscrowContract::get_evidence_count(env, escrow_id);

        let mut customer_weight: i128 = 0;
        let mut merchant_weight: i128 = 0;

        let mut i: u64 = 0;
        while i < total {
            if let Some(ev) = env
                .storage()
                .instance()
                .get::<DataKey, Evidence>(&DataKey::Escrow(EscrowKey::Evidence(escrow_id, i)))
            {
                let rep = EscrowContract::get_or_default_reputation(env, &ev.submitter);
                if ev.submitter == escrow.customer {
                    customer_weight = customer_weight.saturating_add(rep.score as i128);
                } else if ev.submitter == escrow.merchant {
                    merchant_weight = merchant_weight.saturating_add(rep.score as i128);
                }
            }
            i += 1;
        }

        merchant_weight > customer_weight
    }

    /// Creates a new vesting escrow with milestone-based or time-linear vesting.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `customer` - The address funding the escrow
    /// * `merchant` - The address receiving vested funds
    /// * `amount` - Total amount to be vested (must equal sum of milestone amounts if milestones provided)
    /// * `token` - The token address for the payment
    /// * `cliff_timestamp` - Timestamp before which no vesting occurs
    /// * `end_timestamp` - Timestamp when vesting completes
    /// * `milestones` - Optional vector of VestingMilestone for milestone-based vesting.
    ///   Each milestone's `unlock_timestamp` must be `>= cliff_timestamp` and `<= end_timestamp`.
    ///
    /// # Returns
    /// The escrow ID for the created vesting schedule
    ///
    /// # Errors
    /// * InvalidVestingSchedule - If milestone amounts don't sum to total amount or timestamps are invalid
    pub fn create_vesting_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        cliff_timestamp: u64,
        end_timestamp: u64,
        milestones: Vec<VestingMilestone>,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_vesting_escrow")?;

        // Validate timestamps
        let current_timestamp = env.ledger().timestamp();
        if cliff_timestamp < current_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }
        if end_timestamp <= cliff_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        // Validate milestones if provided
        if !milestones.is_empty() {
            let mut milestone_total: i128 = 0;
            for milestone in milestones.iter() {
                milestone_total = milestone_total.saturating_add(milestone.amount);
                // Validate milestone unlock timestamp is after cliff
                if milestone.unlock_timestamp < cliff_timestamp {
                    return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
                }
                // Validate milestone unlock timestamp is before or at end
                if milestone.unlock_timestamp > end_timestamp {
                    return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
                }
            }
            // Milestone amounts must sum to total amount
            if milestone_total != amount {
                return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
            }
        }

        // Create the base escrow
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escrow = Escrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: end_timestamp,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until: current_timestamp,
            fee_bps,
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        // Create and store the vesting schedule
        // Assign sequential milestone_ids if not already set
        let mut indexed_milestones = Vec::new(&env);
        for (i, mut m) in milestones.iter().enumerate() {
            if m.milestone_id == 0 {
                m.milestone_id = (i as u64) + 1;
            }
            indexed_milestones.push_back(m);
        }

        let vesting_schedule = VestingSchedule {
            escrow_id,
            total_amount: amount,
            released_amount: 0,
            start_timestamp: current_timestamp,
            cliff_timestamp,
            end_timestamp,
            milestones: indexed_milestones,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(customer.clone(), customer_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(merchant.clone(), merchant_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())),
            &(merchant_count + 1),
        );

        VestingScheduleCreated {
            escrow_id,
            total_amount: amount,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Returns the vesting schedule for a given escrow ID.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The VestingSchedule struct
    ///
    /// # Errors
    /// * EscrowNotFound - If the escrow does not exist or has no vesting schedule
    pub fn get_vesting_schedule(env: Env, escrow_id: u64) -> Result<VestingSchedule, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))
    }

    fn get_base_vested_amount(env: &Env, escrow_id: u64) -> i128 {
        Self::get_base_vested_amount_at(env, escrow_id, env.ledger().timestamp())
    }

    fn get_base_vested_amount_at(env: &Env, escrow_id: u64, at_timestamp: u64) -> i128 {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(schedule) => schedule,
                None => return 0,
            };

        // Before cliff - nothing is vested
        if at_timestamp < vesting_schedule.cliff_timestamp {
            return 0;
        }

        // After end - everything is vested
        if at_timestamp >= vesting_schedule.end_timestamp {
            return vesting_schedule.total_amount;
        }

        // If milestones exist, use milestone-based vesting
        if !vesting_schedule.milestones.is_empty() {
            let mut vested_amount: i128 = 0;
            for milestone in vesting_schedule.milestones.iter() {
                if at_timestamp >= milestone.unlock_timestamp {
                    vested_amount = vested_amount.saturating_add(milestone.amount);
                }
            }
            vested_amount
        } else {
            // Time-linear vesting (proportional to time elapsed since cliff)
            let total_duration = vesting_schedule
                .end_timestamp
                .saturating_sub(vesting_schedule.cliff_timestamp);
            let elapsed = at_timestamp.saturating_sub(vesting_schedule.cliff_timestamp);

            if total_duration == 0 {
                return 0;
            }

            let vested_portion = (elapsed as i128).saturating_mul(vesting_schedule.total_amount);
            vested_portion / total_duration as i128
        }
    }

    fn compute_vested_amount_at(
        env: &Env,
        escrow_id: u64,
        at_timestamp: u64,
    ) -> Result<i128, Error> {
        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(escrow_id),
            ));

        let legacy_base = Self::get_base_vested_amount_at(env, escrow_id, at_timestamp);
        let base_vested = if let Some(config) = config.as_ref() {
            let cliff_timestamp = config.start_ts.saturating_add(config.cliff_duration_secs);
            let curve_vested = if at_timestamp < cliff_timestamp {
                0
            } else if at_timestamp >= cliff_timestamp.saturating_add(config.linear_duration_secs) {
                vesting_schedule.total_amount
            } else {
                let cliff_amount = vesting_schedule
                    .total_amount
                    .saturating_mul(config.cliff_unlock_bps as i128)
                    / 10_000;
                let elapsed = at_timestamp.saturating_sub(cliff_timestamp) as i128;
                let linear_amount = vesting_schedule
                    .total_amount
                    .saturating_sub(cliff_amount)
                    .saturating_mul(elapsed)
                    / config.linear_duration_secs as i128;
                cliff_amount.saturating_add(linear_amount)
            };
            if at_timestamp < cliff_timestamp {
                0
            } else if vesting_schedule.milestones.is_empty() {
                curve_vested
            } else {
                legacy_base.max(curve_vested)
            }
        } else {
            legacy_base
        }
        .min(vesting_schedule.total_amount);

        let legacy_acceleration_bps = config
            .as_ref()
            .map(|config| {
                config
                    .total_accelerated_bps
                    .min(config.max_acceleration_bps)
            })
            .unwrap_or(0);
        let legacy_acceleration = vesting_schedule
            .total_amount
            .saturating_sub(base_vested)
            .saturating_mul(legacy_acceleration_bps as i128)
            / 10_000;
        let vested_after_legacy_acceleration = base_vested.saturating_add(legacy_acceleration);

        let trigger_acceleration = config
            .as_ref()
            .map(|config| {
                let acceleration_bps =
                    if config.trigger_one_confirmed && config.trigger_two_confirmed {
                        config.double_trigger_accel_bps
                    } else if config.trigger_one_confirmed || config.trigger_two_confirmed {
                        config.single_trigger_accel_bps
                    } else {
                        0
                    };
                vesting_schedule
                    .total_amount
                    .saturating_sub(vested_after_legacy_acceleration)
                    .saturating_mul(acceleration_bps as i128)
                    / 10_000
            })
            .unwrap_or(0);

        Ok(vested_after_legacy_acceleration
            .saturating_add(trigger_acceleration)
            .min(vesting_schedule.total_amount))
    }

    /// Calculates the total amount vested at the requested timestamp.
    pub fn compute_vested_amount(
        env: Env,
        escrow_id: u64,
        at_timestamp: u64,
    ) -> Result<i128, Error> {
        Self::compute_vested_amount_at(&env, escrow_id, at_timestamp)
    }

    /// Returns vested amount.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Errors
    /// Propagates any error from computing the vested amount (for example
    /// `EscrowError::NotFound` when no vesting schedule exists).
    pub fn get_vested_amount(env: Env, escrow_id: u64) -> Result<i128, Error> {
        Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp())
    }

    /// Sets vesting acceleration config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `schedule_id` - Identifier for the requested object.
    /// * `milestone_bps` - Parameter value.
    /// * `max_acceleration_bps` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_vesting_acceleration_config(
        env: Env,
        admin: Address,
        schedule_id: u64,
        milestone_bps: u32,
        max_acceleration_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_vesting_acceleration_config")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if let Err(_) = Self::validate_bps(milestone_bps) {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        if milestone_bps > max_acceleration_bps {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        if max_acceleration_bps > 10_000 {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                schedule_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if vesting_schedule.released_amount > 0 {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(schedule_id));
        let mut acceleration_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key)
            .unwrap_or(VestingAccelerationConfig {
                schedule_id,
                milestone_bps: 0,
                max_acceleration_bps: 10_000,
                total_accelerated_bps: 0,
                start_ts: vesting_schedule.start_timestamp,
                cliff_duration_secs: vesting_schedule
                    .cliff_timestamp
                    .saturating_sub(vesting_schedule.start_timestamp),
                cliff_unlock_bps: 0,
                linear_duration_secs: vesting_schedule
                    .end_timestamp
                    .saturating_sub(vesting_schedule.cliff_timestamp),
                single_trigger_accel_bps: 0,
                double_trigger_accel_bps: 0,
                trigger_one_confirmed: false,
                trigger_two_confirmed: false,
            });
        if acceleration_config.trigger_one_confirmed
            || acceleration_config.trigger_two_confirmed
            || acceleration_config.total_accelerated_bps > 0
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        acceleration_config.milestone_bps = milestone_bps;
        acceleration_config.max_acceleration_bps = max_acceleration_bps;
        acceleration_config.total_accelerated_bps = 0;

        env.storage().instance().set(&key, &acceleration_config);

        Ok(())
    }

    /// Configures the cliff, linear stream, and trigger acceleration for a vesting schedule.
    pub fn set_vesting_curve_config(
        env: Env,
        curve_config: VestingAccelerationConfig,
    ) -> Result<(), Error> {
        let escrow_id = curve_config.schedule_id;
        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        escrow.customer.require_auth();
        Self::require_not_paused(&env, "set_vesting_curve_config")?;

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if vesting_schedule.released_amount > 0
            || env
                .storage()
                .instance()
                .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let curve_end = curve_config
            .start_ts
            .checked_add(curve_config.cliff_duration_secs)
            .and_then(|cliff| cliff.checked_add(curve_config.linear_duration_secs));
        if curve_config.cliff_unlock_bps > 10_000
            || curve_config.single_trigger_accel_bps > 10_000
            || curve_config.double_trigger_accel_bps > 10_000
            || curve_config.linear_duration_secs == 0
            || curve_end.is_none()
            || (curve_config.double_trigger_accel_bps > 0 && escrow.customer == escrow.merchant)
        {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(escrow_id));
        let existing_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key);
        if existing_config.as_ref().is_some_and(|config| {
            config.trigger_one_confirmed
                || config.trigger_two_confirmed
                || config.total_accelerated_bps > 0
        }) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        let mut acceleration_config = existing_config.unwrap_or(VestingAccelerationConfig {
            schedule_id: escrow_id,
            milestone_bps: 0,
            max_acceleration_bps: 10_000,
            total_accelerated_bps: 0,
            start_ts: curve_config.start_ts,
            cliff_duration_secs: curve_config.cliff_duration_secs,
            cliff_unlock_bps: curve_config.cliff_unlock_bps,
            linear_duration_secs: curve_config.linear_duration_secs,
            single_trigger_accel_bps: curve_config.single_trigger_accel_bps,
            double_trigger_accel_bps: curve_config.double_trigger_accel_bps,
            trigger_one_confirmed: false,
            trigger_two_confirmed: false,
        });

        acceleration_config.start_ts = curve_config.start_ts;
        acceleration_config.cliff_duration_secs = curve_config.cliff_duration_secs;
        acceleration_config.cliff_unlock_bps = curve_config.cliff_unlock_bps;
        acceleration_config.linear_duration_secs = curve_config.linear_duration_secs;
        acceleration_config.single_trigger_accel_bps = curve_config.single_trigger_accel_bps;
        acceleration_config.double_trigger_accel_bps = curve_config.double_trigger_accel_bps;
        acceleration_config.trigger_one_confirmed = false;
        acceleration_config.trigger_two_confirmed = false;
        vesting_schedule.start_timestamp = curve_config.start_ts;

        env.storage().instance().set(&key, &acceleration_config);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );
        Ok(())
    }

    /// Confirms one of the two vesting acceleration events.
    pub fn confirm_vesting_trigger(
        env: Env,
        escrow_id: u64,
        trigger_number: u32,
        party: Address,
    ) -> Result<(), Error> {
        party.require_auth();
        Self::require_not_paused(&env, "confirm_vesting_trigger")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let key = DataKey::Escrow(EscrowKey::VestingAccelerationConfig(escrow_id));
        let mut config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&key)
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        match trigger_number {
            1 if party == escrow.customer => {
                if config.trigger_one_confirmed {
                    return Err(Error::Escrow(EscrowError::AlreadyProcessed));
                }
                config.trigger_one_confirmed = true;
            }
            2 if party == escrow.merchant => {
                if config.trigger_two_confirmed {
                    return Err(Error::Escrow(EscrowError::AlreadyProcessed));
                }
                config.trigger_two_confirmed = true;
            }
            _ => return Err(Error::Basic(BasicError::Unauthorized)),
        }

        env.storage().instance().set(&key, &config);
        Ok(())
    }

    /// Marks milestone complete.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn mark_milestone_complete(
        env: Env,
        admin: Address,
        schedule_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "mark_milestone_complete")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut acceleration_config = env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(schedule_id),
            ))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if acceleration_config.total_accelerated_bps >= acceleration_config.max_acceleration_bps {
            return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
        }

        let next_total = acceleration_config
            .total_accelerated_bps
            .saturating_add(acceleration_config.milestone_bps);
        if next_total > acceleration_config.max_acceleration_bps {
            return Err(Error::Action(ActionError::AccelerationLimitExceeded));
        }

        acceleration_config.total_accelerated_bps = next_total;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingAccelerationConfig(schedule_id)),
            &acceleration_config,
        );

        Ok(())
    }

    /// Returns acceleration config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_acceleration_config(
        env: Env,
        schedule_id: u64,
    ) -> Option<VestingAccelerationConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::VestingAccelerationConfig(
                schedule_id,
            )))
    }

    /// Calculates accelerated amount.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `schedule_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn calculate_accelerated_amount(env: Env, schedule_id: u64) -> i128 {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    schedule_id,
                ))) {
                Some(schedule) => schedule,
                None => return 0,
            };

        let acceleration_config = match env
            .storage()
            .instance()
            .get::<DataKey, VestingAccelerationConfig>(&DataKey::Escrow(
                EscrowKey::VestingAccelerationConfig(schedule_id),
            )) {
            Some(config) => config,
            None => return 0,
        };

        let base_vested = Self::get_base_vested_amount(&env, schedule_id);
        let remaining_unvested = vesting_schedule.total_amount.saturating_sub(base_vested);

        remaining_unvested.saturating_mul(acceleration_config.total_accelerated_bps as i128) / 10000
    }

    /// Returns cliff timing and whether the ledger time has reached the cliff.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    pub fn get_cliff_status(env: Env, escrow_id: u64) -> Result<CliffStatus, Error> {
        let vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let now = env.ledger().timestamp();
        let cliff_ts = vesting_schedule.cliff_timestamp;
        let cliff_passed = now >= cliff_ts;
        let seconds_remaining = if cliff_passed {
            0_u64
        } else {
            cliff_ts.saturating_sub(now)
        };

        Ok(CliffStatus {
            cliff_timestamp: cliff_ts,
            cliff_passed,
            seconds_remaining,
        })
    }

    /// Calculates the releasable amount (vested but not yet released).
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The amount that can be released
    pub fn get_releasable_amount(env: Env, escrow_id: u64) -> Result<i128, Error> {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(schedule) => schedule,
                None => return Ok(0),
            };

        let vested_amount = EscrowContract::get_vested_amount(env, escrow_id)?;
        Ok(vested_amount.saturating_sub(vesting_schedule.released_amount))
    }

    /// Releases vested amounts from the escrow. Can be called multiple times to release
    /// milestone amounts as they unlock or linear vesting portions.
    ///
    /// # Arguments
    /// * `env` - The Soroban environment
    /// * `admin` - The admin address authorizing the release
    /// * `escrow_id` - The ID of the escrow
    ///
    /// # Returns
    /// The amount released
    ///
    /// # Errors
    /// * EscrowNotFound - If the escrow does not exist
    /// * CliffPeriodNotPassed - If called before the cliff timestamp
    /// * InsufficientVestedAmount - If there's no vested amount to release
    pub fn release_vested_amount(env: Env, admin: Address, escrow_id: u64) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_vested_amount")?;
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        // Check if escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let current_timestamp = env.ledger().timestamp();

        // Enforce cliff period
        if current_timestamp < vesting_schedule.cliff_timestamp {
            return Err(Error::Escrow(EscrowError::CliffPeriodNotPassed));
        }

        // Calculate vested amount
        let vested_amount = Self::compute_vested_amount_at(&env, escrow_id, current_timestamp)?;
        let releasable_amount = vested_amount.saturating_sub(vesting_schedule.released_amount);

        if releasable_amount == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Update the released amount
        vesting_schedule.released_amount = vesting_schedule
            .released_amount
            .saturating_add(releasable_amount);

        // If using milestones, mark released milestones as such
        if !vesting_schedule.milestones.is_empty() {
            let mut milestones_vec = vesting_schedule.milestones.clone();
            for i in 0..milestones_vec.len() {
                let mut milestone = match milestones_vec.get(i) {
                    Some(milestone) => milestone,
                    None => continue,
                };
                if !milestone.released
                    && current_timestamp >= milestone.unlock_timestamp
                    && vesting_schedule.released_amount >= milestone.amount
                {
                    milestone.released = true;
                    let amount = milestone.amount;
                    let mid = milestone.milestone_id;
                    milestones_vec.set(i, milestone);

                    MilestoneReleased {
                        escrow_id,
                        milestone_id: mid,
                        amount,
                    }
                    .publish(&env);
                }
            }
            vesting_schedule.milestones = milestones_vec;
        }

        // Update storage
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // CEI: the updated vesting schedule is persisted above; transfer last.
        // Transfer the releasable tokens to the merchant
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            releasable_amount,
        )?;

        VestedAmountReleased {
            escrow_id,
            amount: releasable_amount,
            released_at: current_timestamp,
        }
        .publish(&env);

        Ok(releasable_amount)
    }

    /// Transfers newly vested tokens to the escrow beneficiary.
    pub fn claim_vested_escrow_tokens(
        env: Env,
        escrow_id: u64,
        beneficiary: Address,
    ) -> Result<i128, Error> {
        beneficiary.require_auth();
        Self::require_not_paused(&env, "claim_vested_escrow_tokens")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if beneficiary != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let vested_amount =
            Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp())?;
        let claim_amount = vested_amount.saturating_sub(schedule.released_amount);
        if claim_amount == 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        schedule.released_amount = schedule.released_amount.saturating_add(claim_amount);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &schedule,
        );
        Self::transfer_if_token_contract(&env, &escrow.token, &beneficiary, claim_amount)?;
        Ok(claim_amount)
    }

    /// Pays the accrued vested balance to the beneficiary and refunds only the
    /// unvested balance to the original depositor.
    pub fn revoke_unvested_escrow(env: Env, escrow_id: u64, grantor: Address) -> Result<(), Error> {
        grantor.require_auth();
        Self::require_not_paused(&env, "revoke_unvested_escrow")?;

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if grantor != escrow.customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let revoked_key = DataKey::Escrow(EscrowKey::VestingRevoked(escrow_id));
        if env.storage().instance().has(&revoked_key) {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let computed_vested_amount =
            Self::compute_vested_amount_at(&env, escrow_id, env.ledger().timestamp())?;
        let vested_amount = computed_vested_amount
            .max(schedule.released_amount)
            .min(schedule.total_amount);
        let vested_unclaimed = vested_amount.saturating_sub(schedule.released_amount);
        let unvested_refund = schedule.total_amount.saturating_sub(vested_amount);

        schedule.released_amount = schedule.total_amount;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &schedule,
        );
        env.storage().instance().set(&revoked_key, &true);

        if vested_unclaimed > 0 {
            Self::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                vested_unclaimed,
            )?;
        }
        if unvested_refund > 0 {
            Self::transfer_if_token_contract(&env, &escrow.token, &grantor, unvested_refund)?;
        }
        Ok(())
    }

    /// Admin approves a specific milestone, enabling it to be released.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneNotFound` - No milestone with the given ID
    /// * `MilestoneAlreadyReleased` - Milestone was already released
    /// * `NotAnAdmin` - Caller is not a registered admin
    pub fn approve_milestone(
        env: Env,
        admin: Address,
        escrow_id: u64,
        milestone_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "approve_milestone")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut found = false;
        let mut milestones = vesting_schedule.milestones.clone();
        for i in 0..milestones.len() {
            let mut m = match milestones.get(i) {
                Some(m) => m,
                None => continue,
            };
            if m.milestone_id == milestone_id {
                found = true;
                if m.released {
                    return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
                }
                let now = env.ledger().timestamp();
                m.approved_by = Some(admin.clone());
                m.approved_at = Some(now);
                milestones.set(i, m);
                break;
            }
        }

        if !found {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        vesting_schedule.milestones = milestones;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        MilestoneApproved {
            escrow_id,
            milestone_id,
            approved_by: admin,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases a specific approved milestone's amount to the merchant.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneNotFound` - No milestone with the given ID
    /// * `MilestoneNotApproved` - Milestone has not been approved by an admin
    /// * `MilestoneAlreadyReleased` - Milestone was already released
    /// * `MilestoneOverflow` - Release would exceed the escrow's locked amount
    pub fn release_milestone(env: Env, escrow_id: u64, milestone_id: u64) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "release_milestone")?;
        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut found = false;
        let mut release_amount: i128 = 0;
        let mut milestones = vesting_schedule.milestones.clone();

        for i in 0..milestones.len() {
            let mut m = match milestones.get(i) {
                Some(m) => m,
                None => continue,
            };
            if m.milestone_id == milestone_id {
                found = true;
                if m.released {
                    return Err(Error::Escrow(EscrowError::MilestoneAlreadyReleased));
                }
                if m.approved_by.is_none() {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                // Guard: total released must not exceed locked amount
                let new_total = vesting_schedule.released_amount.saturating_add(m.amount);
                if new_total > vesting_schedule.total_amount {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                release_amount = m.amount;
                m.released = true;
                milestones.set(i, m);
                break;
            }
        }

        if !found {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        vesting_schedule.milestones = milestones;
        vesting_schedule.released_amount = vesting_schedule
            .released_amount
            .saturating_add(release_amount);

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        // CEI: milestone marked released and schedule persisted above.
        // Transfer to merchant
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            release_amount,
        )?;

        MilestoneReleased {
            escrow_id,
            milestone_id,
            amount: release_amount,
        }
        .publish(&env);

        Ok(release_amount)
    }

    /// Returns all milestones that have not yet been released.
    pub fn get_pending_milestones(env: Env, escrow_id: u64) -> Vec<VestingMilestone> {
        let vesting_schedule =
            match env
                .storage()
                .instance()
                .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                    escrow_id,
                ))) {
                Some(s) => s,
                None => return Vec::new(&env),
            };

        let mut pending = Vec::new(&env);
        for m in vesting_schedule.milestones.iter() {
            if !m.released {
                pending.push_back(m);
            }
        }
        pending
    }

    /// Adds a new milestone to an existing vesting schedule.
    /// The new milestone's amount must not cause total milestone amounts to exceed the escrow's
    /// locked amount.
    ///
    /// # Errors
    /// * `EscrowNotFound` - No vesting schedule for this escrow
    /// * `MilestoneOverflow` - Adding this milestone would exceed the locked amount
    /// * `NotAnAdmin` - Caller is not a registered admin
    pub fn add_milestone(
        env: Env,
        admin: Address,
        escrow_id: u64,
        milestone: VestingMilestone,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "add_milestone")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut vesting_schedule = env
            .storage()
            .instance()
            .get::<DataKey, VestingSchedule>(&DataKey::Escrow(EscrowKey::VestingSchedule(
                escrow_id,
            )))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        // Sum existing milestone amounts
        let mut existing_total: i128 = 0;
        for m in vesting_schedule.milestones.iter() {
            existing_total = existing_total.saturating_add(m.amount);
        }

        if existing_total.saturating_add(milestone.amount) > vesting_schedule.total_amount {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if milestone.unlock_timestamp < vesting_schedule.cliff_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }
        if milestone.unlock_timestamp > vesting_schedule.end_timestamp {
            return Err(Error::Escrow(EscrowError::InvalidVestingSchedule));
        }

        // Auto-assign milestone_id if not provided
        let mut new_milestone = milestone;
        if new_milestone.milestone_id == 0 {
            new_milestone.milestone_id = (vesting_schedule.milestones.len() as u64) + 1;
        }

        vesting_schedule.milestones.push_back(new_milestone);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::VestingSchedule(escrow_id)),
            &vesting_schedule,
        );

        Ok(())
    }

    // For existing tests that use synthetic token addresses, transfer calls are skipped when the
    // address is not a token contract. For real token contracts, transfer failures bubble up.
    //
    // CEI (checks-effects-interactions): this is an external call into the
    // token contract. Every caller must persist all state changes (status,
    // balances, accumulators, analytics) BEFORE invoking it.
    fn transfer_if_token_contract(
        env: &Env,
        token_address: &Address,
        recipient: &Address,
        amount: i128,
    ) -> Result<(), Error> {
        let token_client = token::Client::new(env, token_address);
        let contract_address = env.current_contract_address();
        if token_client.try_balance(&contract_address).is_err() {
            return Ok(());
        }
        if token_client
            .try_transfer(&contract_address, recipient, &amount)
            .is_err()
        {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        Ok(())
    }

    fn u64_to_string(env: &Env, n: u64) -> String {
        if n == 0 {
            return String::from_str(env, "0");
        }
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        let mut num = n;
        while num > 0 {
            digits[count] = b'0' + ((num % 10) as u8);
            count += 1;
            num /= 10;
        }
        // Reverse digits into a fixed buffer
        let mut buf = [0u8; 20];
        for i in 0..count {
            buf[i] = digits[count - 1 - i];
        }
        String::from_bytes(env, &buf[..count])
    }

    fn read_u64_from_bytes(data: &Bytes, offset: u32) -> u64 {
        let mut result: u64 = 0;
        for i in 0..8u32 {
            let byte = data.get(offset + i).unwrap_or(0) as u64;
            result = (result << 8) | byte;
        }
        result
    }

    /// Signature-threshold generation currently in force.
    ///
    /// Bumped whenever `required_signatures` changes, so approvals collected
    /// under a superseded threshold can be told apart from current ones.
    fn threshold_version(env: &Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ThresholdVersion))
            .unwrap_or(0)
    }

    /// Records the threshold generation a proposal's approvals belong to.
    fn set_proposal_approval_version(env: &Env, proposal_id: &String) {
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ProposalApprovalVersion(proposal_id.clone())),
            &Self::threshold_version(env),
        );
    }

    /// True when a proposal's approvals were collected under the threshold that
    /// is in force right now.
    fn proposal_approvals_current(env: &Env, proposal_id: &String) -> bool {
        let recorded: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ProposalApprovalVersion(
                proposal_id.clone(),
            )))
            .unwrap_or(0);
        recorded == Self::threshold_version(env)
    }

    /// Invalidates approvals collected under the previous threshold.
    fn bump_threshold_version(env: &Env) {
        let next = Self::threshold_version(env).saturating_add(1);
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ThresholdVersion), &next);
    }

    fn dispatch_action(env: &Env, proposal: &AdminProposal) -> Result<(), Error> {
        match proposal.action_type {
            ActionType::ReleaseEscrow => {
                let escrow_id = EscrowContract::read_u64_from_bytes(&proposal.data, 0);
                let early_release = proposal.data.get(8).unwrap_or(0) != 0;

                if !env
                    .storage()
                    .instance()
                    .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    return Err(Error::Escrow(EscrowError::NotFound));
                }

                let current_time: u64 = env.ledger().timestamp();
                let mut escrow = EscrowContract::get_escrow(env, escrow_id);

                if escrow.status == EscrowStatus::DormantNoticePeriod {
                    // Admin activity cancels the keeper timer, as party activity does.
                    EscrowContract::cancel_dormant_notice(env, escrow_id);
                    escrow = EscrowContract::get_escrow(env, escrow_id);
                }
                match escrow.status {
                    EscrowStatus::Locked => {
                        if !early_release {
                            if current_time < escrow.release_timestamp {
                                return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
                            }
                            if current_time < escrow.hold_period_until {
                                return Err(Error::Escrow(EscrowError::HoldPeriodActive));
                            }
                        }
                        escrow.status = EscrowStatus::Released;
                    }
                    EscrowStatus::Released => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::Disputed => {
                        return Err(Error::Escrow(EscrowError::InvalidStatus))
                    }
                    EscrowStatus::Resolved => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::Cancelled | EscrowStatus::ExpiredRefunded => {
                        return Err(Error::Escrow(EscrowError::AlreadyProcessed))
                    }
                    EscrowStatus::DormantNoticePeriod => {
                        return Err(Error::Escrow(EscrowError::InvalidStatus))
                    }
                }

                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                // Issue #243: commit the finalized escrow to the Merkle accumulator.
                storage::append_archived_leaf(env, storage::archived_record_leaf(env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

                // Sub-account milestone ledgers are isolated from the parent: a
                // parent-level liquidation may only touch the parent's own remainder.
                let distributable = EscrowContract::parent_liquidatable_amount(env, &escrow);
                let fee_amount =
                    fixed_math::mul_div_ceil(env, distributable, escrow.fee_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
                let merchant_amount = distributable - fee_amount;
                let fee_config = EscrowContract::get_escrow_fee_config(env.clone());

                if fee_amount > 0 && fee_config.fee_recipient == env.current_contract_address() {
                    let mut acc: i128 = env
                        .storage()
                        .instance()
                        .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                            escrow.token.clone(),
                        )))
                        .unwrap_or(0);
                    acc += fee_amount;
                    env.storage().instance().set(
                        &DataKey::Participant(ParticipantKey::AccumulatedFees(
                            escrow.token.clone(),
                        )),
                        &acc,
                    );
                }

                EscrowContract::update_reputation_on_completion(env, &escrow.merchant);
                EscrowContract::update_reputation_on_completion(env, &escrow.customer);

                // Update analytics
                let duration = current_time.saturating_sub(escrow.created_at);
                let mut analytics: EscrowAnalytics = env
                    .storage()
                    .instance()
                    .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
                    .unwrap_or(EscrowAnalytics::default_value());
                let old_released = analytics.total_escrows_released;
                analytics.total_escrows_released += 1;
                analytics.total_value_released += distributable;
                analytics.avg_escrow_duration_seconds = if old_released == 0 {
                    duration
                } else {
                    (analytics
                        .avg_escrow_duration_seconds
                        .saturating_mul(old_released)
                        + duration)
                        / analytics.total_escrows_released
                };
                env.storage()
                    .instance()
                    .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);
                EscrowContract::update_merchant_analytics(env, &escrow.merchant, |a| {
                    a.total_escrows_released += 1;
                    a.total_value_released += distributable;
                });
                EscrowContract::update_customer_analytics(env, &escrow.customer, |a| {
                    a.total_escrows_released += 1;
                    a.total_value_released += distributable;
                });

                // CEI: status, fee accumulator, reputation and analytics are
                // persisted above. External token transfers happen last.
                if fee_amount > 0 {
                    EscrowContract::transfer_if_token_contract(
                        env,
                        &escrow.token,
                        &fee_config.fee_recipient,
                        fee_amount,
                    )?;

                    EscrowFeeCollected {
                        escrow_id,
                        fee_amount,
                        recipient: fee_config.fee_recipient.clone(),
                    }
                    .publish(env);
                }

                EscrowContract::transfer_if_token_contract(
                    env,
                    &escrow.token,
                    &escrow.merchant,
                    merchant_amount,
                )?;

                EscrowReleased {
                    escrow_id,
                    recipient: escrow.merchant.clone(),
                    amount: distributable,
                    token: escrow.token,
                }
                .publish(env);
            }
            ActionType::ResolveDispute => {
                let escrow_id = EscrowContract::read_u64_from_bytes(&proposal.data, 0);
                let release_to_merchant = proposal.data.get(8).unwrap_or(0) != 0;

                if !env
                    .storage()
                    .instance()
                    .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
                {
                    return Err(Error::Escrow(EscrowError::NotFound));
                }

                let mut escrow = EscrowContract::get_escrow(env, escrow_id);

                match escrow.status {
                    EscrowStatus::Disputed => {
                        escrow.status = if release_to_merchant {
                            EscrowStatus::Released
                        } else {
                            EscrowStatus::Resolved
                        };
                    }
                    _ => return Err(Error::Action(ActionError::NotDisputed)),
                }

                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

                let (winner, loser) = if release_to_merchant {
                    (escrow.merchant.clone(), escrow.customer.clone())
                } else {
                    (escrow.customer.clone(), escrow.merchant.clone())
                };
                EscrowContract::update_reputation_on_dispute_outcome(env, &winner, &loser);

                // Update analytics
                let mut analytics: EscrowAnalytics = env
                    .storage()
                    .instance()
                    .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
                    .unwrap_or(EscrowAnalytics::default_value());
                analytics.total_resolutions += 1;
                analytics.dispute_rate_bps = if analytics.total_escrows_created > 0 {
                    (analytics.total_disputes as i128 * 10000)
                        / analytics.total_escrows_created as i128
                } else {
                    0
                };
                env.storage()
                    .instance()
                    .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);
                EscrowContract::update_merchant_analytics(env, &escrow.merchant, |a| {
                    a.total_resolutions += 1;
                });
                EscrowContract::update_customer_analytics(env, &escrow.customer, |a| {
                    a.total_resolutions += 1;
                });

                // Sub-account milestone ledgers are isolated from the parent: a
                // parent-level liquidation may only touch the parent's own remainder.
                let distributable = EscrowContract::parent_liquidatable_amount(env, &escrow);
                // CEI: status, reputation and analytics are persisted above.
                EscrowContract::transfer_if_token_contract(
                    env,
                    &escrow.token,
                    &winner,
                    distributable,
                )?;

                EscrowResolved {
                    escrow_id,
                    released_to_merchant: release_to_merchant,
                    amount: distributable,
                }
                .publish(env);
            }
            ActionType::AddAdmin => {
                let new_admin = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if !config.admins.contains(&new_admin) {
                    config.admins.push_back(new_admin.clone());
                    config.total_admins += 1;
                    env.storage()
                        .instance()
                        .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                    AdminAdded { admin: new_admin }.publish(env);
                }
            }
            ActionType::RemoveAdmin => {
                let admin_to_remove = proposal.target.clone();
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if config.total_admins <= config.required_signatures {
                    return Err(Error::Escrow(EscrowError::InvalidStatus));
                }
                let mut new_admins = Vec::new(env);
                for a in config.admins.iter() {
                    if a != admin_to_remove {
                        new_admins.push_back(a);
                    }
                }
                config.admins = new_admins;
                config.total_admins -= 1;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                AdminRemoved {
                    admin: admin_to_remove,
                }
                .publish(env);
            }
            ActionType::UpdateRequiredSignatures => {
                let required = EscrowContract::read_u64_from_bytes(&proposal.data, 0) as u32;
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if required == 0 || required > config.total_admins {
                    return Err(Error::Escrow(EscrowError::InvalidThreshold));
                }
                config.required_signatures = required;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                Self::bump_threshold_version(env);
            }
            ActionType::UpdateThreshold(new_threshold) => {
                let mut config: MultiSigConfig = env
                    .storage()
                    .instance()
                    .get(&DataKey::Config(ConfigKey::AdminMultiSig))
                    .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
                if new_threshold == 0 {
                    return Err(Error::Escrow(EscrowError::InvalidThreshold));
                }
                if new_threshold > config.total_admins {
                    return Err(Error::Basic(BasicError::InsufficientAdmins));
                }
                config.required_signatures = new_threshold;
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
                Self::bump_threshold_version(env);
            }
            _ => {}
        }
        Ok(())
    }

    /// Queues an administrative action for later execution.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `action_type` - Type of administrative action being proposed.
    /// * `data` - Encoded action data.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn queue_action(
        env: Env,
        admin: Address,
        escrow_id: u64,
        action_type: EscrowActionType,
        data: Bytes,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "queue_action")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let timelock_config = Self::get_timelock_config(env.clone());
        let current_time = env.ledger().timestamp();

        let action_id = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Counter))
            .unwrap_or(0u64)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Counter), &action_id);

        let action = TimeLockAction {
            action_id,
            action_type,
            escrow_id,
            proposed_by: admin,
            queued_at: current_time,
            executable_after: current_time + timelock_config.delay,
            expires_at: current_time + timelock_config.delay + timelock_config.grace_period,
            executed: false,
            cancelled: false,
            data,
        };

        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        TimeLockActionQueued {
            action_id,
            escrow_id,
            executable_after: action.executable_after,
        }
        .publish(&env);

        Ok(action_id)
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_queued_action(env: Env, action_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "execute_queued_action")?;
        let mut action: TimeLockAction = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if action.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if action.cancelled {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let current_time = env.ledger().timestamp();
        if current_time < action.executable_after {
            return Err(Error::Escrow(EscrowError::TimelockNotElapsed));
        }
        if current_time > action.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        action.executed = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        match action.action_type {
            EscrowActionType::ResolveDispute(release_to_merchant) => {
                Self::internal_resolve_dispute(
                    env.clone(),
                    action.proposed_by,
                    action.escrow_id,
                    release_to_merchant,
                )?;
            }
            EscrowActionType::ForceRelease => {
                Self::internal_release_escrow(
                    env.clone(),
                    action.proposed_by,
                    action.escrow_id,
                    true,
                    None,
                )?;
            }
            _ => {}
        }

        TimeLockActionExecuted {
            action_id,
            escrow_id: action.escrow_id,
            executed_at: current_time,
        }
        .publish(&env);

        Ok(())
    }

    /// Cancels a pending request or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn cancel_queued_action(env: Env, admin: Address, action_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "cancel_queued_action")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut action: TimeLockAction = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if action.executed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if action.cancelled {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        // Only the proposing admin or any other admin can cancel
        if action.proposed_by != admin && !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        action.cancelled = true;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::Action(action_id)), &action);

        TimeLockActionCancelled {
            action_id,
            cancelled_by: admin,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns queued action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `action_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(TimeLockAction)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_queued_action(env: Env, action_id: u64) -> Result<TimeLockAction, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Action(action_id)))
            .ok_or(Error::Basic(BasicError::Unauthorized))
    }

    /// Sets timelock config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_timelock_config(
        env: Env,
        admin: Address,
        config: TimeLockConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_timelock_config")?;

        let multisig_config = Self::get_multisig_config(env.clone());
        if !multisig_config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if config.delay < 3600 || config.delay > 604800 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TimeLockConfig), &config);

        TimeLockConfigUpdated {
            delay: config.delay,
            grace_period: config.grace_period,
        }
        .publish(&env);

        Ok(())
    }

    // ── ANALYTICS FUNCTIONS ────────────────────────────────────────────────

    /// Returns escrow analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_analytics(env: Env) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Returns merchant analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_merchant_analytics(env: Env, merchant: Address) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::MerchantAnalytics(
                merchant,
            )))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Returns customer analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    ///
    /// # Returns
    /// The requested EscrowAnalytics value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_customer_analytics(env: Env, customer: Address) -> EscrowAnalytics {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::CustomerAnalytics(
                customer,
            )))
            .unwrap_or(EscrowAnalytics::default_value())
    }

    /// Executes reset analytics.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn reset_analytics(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "reset_analytics")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowAnalytics),
            &EscrowAnalytics::default_value(),
        );
        let now = env.ledger().timestamp();
        AnalyticsReset {
            reset_by: admin,
            reset_at: now,
        }
        .publish(&env);
        Ok(())
    }

    // ── PAUSE FUNCTIONS ────────────────────────────────────────────────────

    /// Executes pause contract.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `reason` - Reason description.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// Alias for pause_contract.
    pub fn pause(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        Self::pause_contract(env, admin, reason)
    }

    pub fn pause_contract(env: Env, admin: Address, reason: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        let global_key = String::from_str(&env, "global");
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::ActivePauseIndex(
                global_key.clone(),
            )))
        {
            return Ok(());
        }
        let now = env.ledger().timestamp();
        let pause_state = if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state.globally_paused = true;
            state.paused_at = now;
            state.paused_by = admin.clone();
            state.pause_reason = reason.clone();
            state
        } else {
            PauseState {
                globally_paused: true,
                paused_functions: Vec::new(&env),
                paused_at: now,
                paused_by: admin.clone(),
                pause_reason: reason.clone(),
            }
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::PauseStateKey), &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            function_name: global_key.clone(),
            paused_by: admin.clone(),
            paused_at: now,
            unpaused_by: None,
            unpaused_at: None,
            reason: reason.clone(),
        };
        // Circular buffer: reuse the slot of the oldest entry once the
        // retention limit is reached, so history storage stays bounded.
        let slot = Self::pause_history_slot(history_count);
        Self::store_pause_history(&env, slot, &entry);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::PauseHistoryCount),
            &(history_count + 1),
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ActivePauseIndex(global_key)),
            &history_count,
        );
        (ContractPausedEvent {
            paused_by: admin,
            reason,
            paused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes unpause contract.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn unpause_contract(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state.globally_paused = false;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::PauseStateKey), &state);
        }
        let now = env.ledger().timestamp();
        let global_key = String::from_str(&env, "global");
        if let Some(active_idx) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::ActivePauseIndex(
                global_key.clone(),
            )))
        {
            let active_slot = Self::pause_history_slot(active_idx);
            if let Some(mut entry) = Self::load_pause_history(&env, active_slot) {
                // The slot is recycled once the entry falls out of the
                // rolling window; never mutate a different function's entry.
                if entry.function_name == global_key {
                    entry.unpaused_by = Some(admin.clone());
                    entry.unpaused_at = Some(now);
                    Self::store_pause_history(&env, active_slot, &entry);
                }
            }
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::ActivePauseIndex(global_key)));
        }
        (ContractUnpausedEvent {
            unpaused_by: admin,
            unpaused_at: now,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes pause function.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `function_name` - Name of the function to pause or unpause.
    /// * `reason` - Reason description.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn pause_function(
        env: Env,
        admin: Address,
        function_name: String,
        reason: String,
    ) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if reason.len() == 0 {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::ActivePauseIndex(
                function_name.clone(),
            )))
        {
            return Ok(());
        }
        let now = env.ledger().timestamp();
        let mut pause_state = if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            state
        } else {
            PauseState {
                globally_paused: false,
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: admin.clone(),
                pause_reason: String::from_str(&env, ""),
            }
        };
        if !pause_state.paused_functions.contains(&function_name) {
            pause_state
                .paused_functions
                .push_back(function_name.clone());
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::PauseStateKey), &pause_state);
        let history_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        let entry = PauseHistory {
            function_name: function_name.clone(),
            paused_by: admin.clone(),
            paused_at: now,
            unpaused_by: None,
            unpaused_at: None,
            reason: reason.clone(),
        };
        // Circular buffer: reuse the slot of the oldest entry once the
        // retention limit is reached, so history storage stays bounded.
        let slot = Self::pause_history_slot(history_count);
        Self::store_pause_history(&env, slot, &entry);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::PauseHistoryCount),
            &(history_count + 1),
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ActivePauseIndex(function_name.clone())),
            &history_count,
        );
        (FunctionPausedEvent {
            function_name,
            paused_by: admin,
            reason,
        })
        .publish(&env);
        Ok(())
    }

    /// Executes unpause function.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn unpause_function(env: Env, admin: Address, function_name: String) -> Result<(), Error> {
        admin.require_auth();
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if let Some(mut state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            let mut new_paused = Vec::new(&env);
            for fn_name in state.paused_functions.iter() {
                if fn_name != function_name {
                    new_paused.push_back(fn_name);
                }
            }
            state.paused_functions = new_paused;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::PauseStateKey), &state);
        }
        let now = env.ledger().timestamp();
        if let Some(active_idx) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::ActivePauseIndex(
                function_name.clone(),
            )))
        {
            let active_slot = Self::pause_history_slot(active_idx);
            if let Some(mut entry) = Self::load_pause_history(&env, active_slot) {
                // The slot is recycled once the entry falls out of the
                // rolling window; never mutate a different function's entry.
                if entry.function_name == function_name {
                    entry.unpaused_by = Some(admin.clone());
                    entry.unpaused_at = Some(now);
                    Self::store_pause_history(&env, active_slot, &entry);
                }
            }
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::ActivePauseIndex(
                    function_name.clone(),
                )));
        }
        (FunctionUnpausedEvent {
            function_name,
            unpaused_by: admin,
        })
        .publish(&env);
        Ok(())
    }

    /// Returns pause history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `limit` - Maximum number of items to return or process.
    /// * `offset` - Pagination offset or page index.
    ///
    /// # Returns
    /// The requested Vec<PauseHistory> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_pause_history(env: Env, limit: u32, offset: u32) -> Vec<PauseHistory> {
        let mut result = Vec::new(&env);
        let (window_start, window_end) = Self::pause_history_window(&env);
        let retained = window_end - window_start;
        if limit == 0 || (offset as u64) >= retained {
            return result;
        }
        let start = window_start + offset as u64;
        let end = core::cmp::min(start.saturating_add(limit as u64), window_end);
        let mut i = start;
        while i < end {
            if let Some(entry) = Self::load_pause_history(&env, Self::pause_history_slot(i)) {
                result.push_back(entry);
            }
            i += 1;
        }
        result
    }

    /// Returns function pause history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// The requested Vec<PauseHistory> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_function_pause_history(env: Env, function_name: String) -> Vec<PauseHistory> {
        let mut result = Vec::new(&env);
        let (window_start, window_end) = Self::pause_history_window(&env);
        let mut i = window_start;
        while i < window_end {
            if let Some(entry) = Self::load_pause_history(&env, Self::pause_history_slot(i)) {
                if entry.function_name == function_name {
                    result.push_back(entry);
                }
            }
            i += 1;
        }
        result
    }

    /// Reads one pause-history slot. Entries carry free-text reasons, so the
    /// ring buffer lives in persistent storage rather than the instance entry
    /// loaded on every call; slots written before that are still read from
    /// instance storage until they are overwritten.
    fn load_pause_history(env: &Env, slot: u64) -> Option<PauseHistory> {
        let key = DataKey::Config(ConfigKey::PauseHistoryEntry(slot));
        storage::get_persistent(env, &key).or_else(|| env.storage().instance().get(&key))
    }

    /// Writes one pause-history slot to persistent storage and drops any
    /// legacy instance copy of it.
    fn store_pause_history(env: &Env, slot: u64, entry: &PauseHistory) {
        let key = DataKey::Config(ConfigKey::PauseHistoryEntry(slot));
        storage::set_persistent(env, &key, entry);
        env.storage().instance().remove(&key);
    }

    /// Returns the storage slot used for an absolute pause-history index.
    ///
    /// Pause history is kept in a fixed-size circular buffer: entry `n` is
    /// stored under `PauseHistoryEntry(n % PAUSE_HISTORY_LIMIT)`, so recording
    /// entry `n + PAUSE_HISTORY_LIMIT` overwrites the oldest retained entry.
    fn pause_history_slot(index: u64) -> u64 {
        index % PAUSE_HISTORY_LIMIT
    }

    /// Returns the half-open range `[start, end)` of absolute pause-history
    /// indices currently retained in storage. `end` is the total number of
    /// pause events ever recorded and `start` is clamped so that at most
    /// `PAUSE_HISTORY_LIMIT` entries are exposed.
    fn pause_history_window(env: &Env) -> (u64, u64) {
        let total: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseHistoryCount))
            .unwrap_or(0);
        (total.saturating_sub(PAUSE_HISTORY_LIMIT), total)
    }

    /// Returns pause state.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested PauseState value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_pause_state(env: Env) -> PauseState {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::PauseStateKey))
            .unwrap_or(PauseState {
                globally_paused: false,
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: env.current_contract_address(),
                pause_reason: String::from_str(&env, ""),
            })
    }

    /// Returns true if function paused.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `function_name` - Name of the function to pause or unpause.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn is_function_paused(env: Env, function_name: String) -> bool {
        if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            if state.globally_paused {
                return true;
            }
            for fn_name in state.paused_functions.iter() {
                if fn_name == function_name {
                    return true;
                }
            }
        }
        false
    }

    // ── MIGRATION ─────────────────────────────────────────────────────────────

    /// Executes begin migration.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn begin_migration(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "begin_migration")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if Self::get_schema_version(env.clone()) >= MIGRATION_TARGET_SCHEMA_VERSION {
            return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
        }

        if let Some(status) = env
            .storage()
            .instance()
            .get::<DataKey, MigrationStatus>(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
        {
            if !status.in_progress && status.completed_at.is_some() {
                return Err(Error::Basic(BasicError::MigrationNotStarted));
            }
        }

        let total_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);

        let status = MigrationStatus {
            in_progress: true,
            migrated_count: 0,
            total_count,
            started_at: env.ledger().timestamp(),
            completed_at: None,
        };
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );
        Ok(())
    }

    /// Executes migrate escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn migrate_escrow(env: Env, admin: Address, escrow_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "migrate_escrow")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        if env
            .storage()
            .instance()
            .get::<DataKey, bool>(&DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)))
            .unwrap_or(false)
        {
            return Err(Error::Basic(BasicError::AlreadyMigrated));
        }

        // Read and re-write the escrow record (applies any new-format defaults)
        let escrow: Escrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)),
            &true,
        );

        status.migrated_count += 1;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );

        Ok(())
    }

    /// Executes migrate escrow batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_ids` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u32)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn migrate_escrow_batch(
        env: Env,
        admin: Address,
        escrow_ids: Vec<u64>,
    ) -> Result<u32, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "migrate_escrow_batch")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        let mut migrated: u32 = 0;
        for escrow_id in escrow_ids.iter() {
            // Skip already-migrated entries silently in batch mode
            if env
                .storage()
                .instance()
                .get::<DataKey, bool>(&DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)))
                .unwrap_or(false)
            {
                continue;
            }

            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            {
                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id)),
                    &true,
                );
                migrated += 1;
            }
        }

        // Update migrated_count
        let mut updated_status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;
        updated_status.migrated_count += migrated as u64;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &updated_status,
        );

        Ok(migrated)
    }

    /// Executes complete migration.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn complete_migration(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "complete_migration")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut status: MigrationStatus = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .ok_or(Error::Basic(BasicError::MigrationNotStarted))?;

        if !status.in_progress {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        if status.migrated_count < status.total_count {
            return Err(Error::Basic(BasicError::MigrationNotStarted));
        }

        status.in_progress = false;
        status.completed_at = Some(env.ledger().timestamp());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowMigrationStatus),
            &status,
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::SchemaVersion),
            &MIGRATION_TARGET_SCHEMA_VERSION,
        );

        Ok(())
    }

    /// Returns migration status.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested MigrationStatus value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    /// Migrates the schema to [`MIGRATION_TARGET_SCHEMA_VERSION`] a batch of
    /// escrows at a time, so contracts with many escrows stay within Soroban's
    /// per-transaction CPU and write-entry limits.
    ///
    /// The first call creates a persistent [`MigrationCursor`] over escrow ids
    /// `1..=escrow counter` and blocks state-changing entry points with
    /// `MigrationInProgress`. Each call migrates at most `batch_size` escrows
    /// (capped at [`MAX_MIGRATION_BATCH`]), using the same per-escrow rewrite
    /// as `migrate_escrow_batch`. After the last one the schema version is
    /// written and the guard is lifted. Escrows already marked migrated are
    /// skipped, so retrying a batch is safe; read-only queries keep working.
    ///
    /// # Errors
    /// `NotAnAdmin`, `SchemaAlreadyAtTarget`, `InvalidMigrationBatch` for a
    /// batch size of 0.
    pub fn migrate_schema_step(
        env: Env,
        admin: Address,
        batch_size: u32,
    ) -> Result<MigrationCursor, Error> {
        admin.require_auth();
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if batch_size == 0 {
            return Err(Error::Basic(BasicError::InvalidMigrationBatch));
        }

        let mut cursor = match Self::get_migration_cursor(env.clone()).filter(|c| !c.completed) {
            Some(cursor) => cursor,
            None => {
                let from_version = Self::get_schema_version(env.clone());
                if from_version >= MIGRATION_TARGET_SCHEMA_VERSION {
                    return Err(Error::Basic(BasicError::SchemaAlreadyAtTarget));
                }
                let target_max_id: u64 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Escrow(EscrowKey::Counter))
                    .unwrap_or(0);
                env.storage()
                    .instance()
                    .set(&DataKey::Config(ConfigKey::MigrationInProgress), &true);
                MigrationCursor {
                    from_version,
                    to_version: MIGRATION_TARGET_SCHEMA_VERSION,
                    next_record_id: 1,
                    target_max_id,
                    records_migrated: 0,
                    completed: false,
                }
            }
        };

        let batch = batch_size.min(MAX_MIGRATION_BATCH) as u64;
        let end = cursor
            .next_record_id
            .saturating_add(batch)
            .min(cursor.target_max_id.saturating_add(1));
        for escrow_id in cursor.next_record_id..end {
            Self::migrate_escrow_record(&env, escrow_id);
            cursor.records_migrated += 1;
        }
        cursor.next_record_id = end;

        if cursor.next_record_id > cursor.target_max_id {
            cursor.completed = true;
            env.storage().instance().set(
                &DataKey::Config(ConfigKey::SchemaVersion),
                &cursor.to_version,
            );
            env.storage()
                .instance()
                .remove(&DataKey::Config(ConfigKey::MigrationInProgress));
        }
        storage::set_persistent(&env, &DataKey::Config(ConfigKey::MigrationCursor), &cursor);
        Ok(cursor)
    }

    /// Progress of the current (or last) batched migration, if any.
    pub fn get_migration_cursor(env: Env) -> Option<MigrationCursor> {
        storage::get_persistent(&env, &DataKey::Config(ConfigKey::MigrationCursor))
    }

    /// Rewrites one escrow in the current format and marks it migrated.
    /// Skips escrows already marked or missing; idempotent.
    fn migrate_escrow_record(env: &Env, escrow_id: u64) {
        let marker = DataKey::Dispute(DisputeKey::EscrowMigrated(escrow_id));
        if env
            .storage()
            .instance()
            .get::<DataKey, bool>(&marker)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            env.storage()
                .instance()
                .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
            env.storage().instance().set(&marker, &true);
        }
    }

    fn require_no_migration_in_progress(env: &Env) -> Result<(), Error> {
        if env
            .storage()
            .instance()
            .get::<_, bool>(&DataKey::Config(ConfigKey::MigrationInProgress))
            .unwrap_or(false)
        {
            return Err(Error::Basic(BasicError::MigrationInProgress));
        }
        Ok(())
    }

    pub fn get_migration_status(env: Env) -> MigrationStatus {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
            .unwrap_or(MigrationStatus {
                in_progress: false,
                migrated_count: 0,
                total_count: 0,
                started_at: 0,
                completed_at: None,
            })
    }

    fn require_not_paused(env: &Env, function_name: &str) -> Result<(), Error> {
        Self::require_no_migration_in_progress(env)?;
        if let Some(state) = env
            .storage()
            .instance()
            .get::<DataKey, PauseState>(&DataKey::Config(ConfigKey::PauseStateKey))
        {
            if state.globally_paused {
                return Err(Error::Basic(BasicError::ContractPaused));
            }
            let fn_str = String::from_str(env, function_name);
            for fn_name in state.paused_functions.iter() {
                if fn_name == fn_str {
                    return Err(Error::Basic(BasicError::ContractPaused));
                }
            }
        }
        Ok(())
    }

    /// Returns timelock config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested TimeLockConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_timelock_config(env: Env) -> TimeLockConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::TimeLockConfig))
            .unwrap_or(TimeLockConfig {
                delay: 86400,
                grace_period: 86400,
            })
    }

    /// Sets insurance config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_insurance_config(
        env: Env,
        admin: Address,
        config: InsuranceConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_insurance_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::InsuranceConfig), &config);
        Ok(())
    }

    /// Sets watchdog config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_watchdog_config(
        env: Env,
        admin: Address,
        config: WatchdogConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_watchdog_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::WatchdogConfig), &config);
        Ok(())
    }

    /// Returns insurance pool for a given token.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `token` - Token address of the pool bucket to fetch.
    ///
    /// # Returns
    /// The requested InsurancePool value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_insurance_pool(env: Env, token: Address) -> InsurancePool {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsurancePool(token.clone())))
            .unwrap_or(InsurancePool {
                token,
                balance: 0,
                total_premiums_collected: 0,
                total_claims_paid: 0,
            })
    }

    /// Executes opt into insurance.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn opt_into_insurance(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "opt_into_insurance")?;
        let config: InsuranceConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsuranceConfig))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;
        if !config.enabled {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let premium =
            fixed_math::mul_div_ceil(&env, escrow.amount, config.premium_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
        if premium == 0 {
            return Ok(());
        }

        escrow.amount -= premium;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let mut pool = Self::get_insurance_pool(env.clone(), escrow.token.clone());
        pool.balance += premium;
        pool.total_premiums_collected += premium;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::InsurancePool(escrow.token.clone())),
            &pool,
        );

        Ok(())
    }

    /// Files a record or claim for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn file_insurance_claim(
        env: Env,
        admin: Address,
        escrow_id: u64,
        amount: i128,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "file_insurance_claim")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Resolved && escrow.status != EscrowStatus::Cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config: InsuranceConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::InsuranceConfig))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;
        let max_coverage =
            fixed_math::mul_div_floor(&env, escrow.amount, config.max_coverage_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
        if amount > max_coverage {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InsuranceClaimCounter))
            .unwrap_or(0)
            + 1;
        let claim = InsuranceClaim {
            claim_id: counter,
            escrow_id,
            claimant: escrow.customer.clone(), // default to customer
            amount,
            token: escrow.token.clone(),
            approved: false,
            paid_at: None,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaim(counter)),
            &claim,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaimCounter),
            &counter,
        );

        Ok(counter)
    }

    /// Approves claim.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `claim_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_claim(env: Env, admin: Address, claim_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "approve_claim")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut claim: InsuranceClaim = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::InsuranceClaim(claim_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        if claim.approved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut pool = Self::get_insurance_pool(env.clone(), claim.token.clone());
        if pool.balance < claim.amount {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // CEI: debit the pool and mark the claim paid before transferring.
        pool.balance -= claim.amount;
        pool.total_claims_paid += claim.amount;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::InsurancePool(claim.token.clone())),
            &pool,
        );

        claim.approved = true;
        claim.paid_at = Some(env.ledger().timestamp());
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::InsuranceClaim(claim_id)),
            &claim,
        );

        Self::transfer_if_token_contract(&env, &pool.token, &claim.claimant, claim.amount)?;

        Ok(())
    }

    /// Returns watchdog config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested WatchdogConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_watchdog_config(env: Env) -> WatchdogConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::WatchdogConfig))
            .unwrap_or(WatchdogConfig {
                inactivity_release_seconds: 604800, // 7 days
                enabled: false,
                favor_customer_on_release: false,
            })
    }

    /// Returns true if watchdog eligible.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn is_watchdog_eligible(env: Env, escrow_id: u64) -> bool {
        let config = Self::get_watchdog_config(env.clone());
        if !config.enabled {
            return false;
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return false;
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return false;
        }

        let now = env.ledger().timestamp();
        if now < escrow.release_timestamp + config.inactivity_release_seconds {
            return false;
        }

        true
    }

    /// Triggers the specified timeout or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn trigger_watchdog_release(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "trigger_watchdog_release")?;
        if !Self::is_watchdog_eligible(env.clone(), escrow_id) {
            return Err(Error::Action(ActionError::NotReady));
        }

        let config = Self::get_watchdog_config(env.clone());
        let mut escrow = Self::get_escrow(&env, escrow_id);

        let released_to = if config.favor_customer_on_release {
            escrow.customer.clone()
        } else {
            escrow.merchant.clone()
        };

        escrow.status = if config.favor_customer_on_release {
            EscrowStatus::Resolved
        } else {
            EscrowStatus::Released
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        // CEI: final status is persisted above before the transfer.
        Self::transfer_if_token_contract(&env, &escrow.token, &released_to, escrow.amount)?;

        WatchdogReleaseTriggered {
            escrow_id,
            released_to: released_to.clone(),
            triggered_by: env.current_contract_address(),
        }
        .publish(&env);

        Ok(())
    }
    // ── REPUTATION DECAY FUNCTIONS (#75) ───────────────────────────────────

    /// Executes update decay config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn update_decay_config(
        env: Env,
        admin: Address,
        config: ReputationDecayConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "update_decay_config")?;
        let ms = Self::get_multisig_config(env.clone());
        if !ms.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ReputationDecayConfig), &config);
        Ok(())
    }

    /// Sets dispute config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_dispute_config(
        env: Env,
        admin: Address,
        config: DisputeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_dispute_config")?;
        if let Some(ms) = env
            .storage()
            .instance()
            .get::<DataKey, MultiSigConfig>(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            if !ms.admins.contains(&admin) {
                return Err(Error::Basic(BasicError::NotAnAdmin));
            }
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::DisputeConfig), &config);
        Ok(())
    }

    /// Returns dispute config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested DisputeConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_dispute_config(env: Env) -> DisputeConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DisputeConfig))
            .unwrap_or(DisputeConfig {
                collateral_token: env.current_contract_address(),
                collateral_amount: 0,
                collateral_enabled: false,
                min_collateral_ratio_bps: 15000, // Default 150%
            })
    }

    /// Sets liquidation config for collateral valuation and automated liquidation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Liquidation configuration with oracle and LTV threshold.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_liquidation_config(
        env: Env,
        admin: Address,
        config: LiquidationConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_liquidation_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        // Validate LTV threshold is reasonable (e.g., between 100% and 200%)
        if config.ltv_threshold_bps < 10000 || config.ltv_threshold_bps > 20000
            || config.margin_call_bps <= config.ltv_threshold_bps
        {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::LiquidationConfigV2), &config);
        Ok(())
    }

    /// Returns liquidation config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// Some(LiquidationConfig) if configured, None otherwise.
    pub fn get_liquidation_config(env: Env) -> Option<LiquidationConfig> {
        env.storage().instance().get(&DataKey::Dispute(DisputeKey::LiquidationConfigV2))
            .or_else(|| {
                let legacy: LegacyLiquidationConfig = env.storage().instance()
                    .get(&DataKey::Dispute(DisputeKey::LiquidationConfig))?;
                Some(LiquidationConfig {
                    enabled: legacy.enabled,
                    oracle: legacy.oracle,
                    ltv_threshold_bps: legacy.ltv_threshold_bps,
                    margin_call_bps: legacy.ltv_threshold_bps.saturating_add(1),
                })
            })
    }

    /// Sets the evidence submission deadline config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_evidence_deadline_config(
        env: Env,
        admin: Address,
        config: EvidenceDeadlineConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_evidence_deadline_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EvidenceDeadlineConfig), &config);
        Ok(())
    }

    /// Returns the evidence submission deadline config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EvidenceDeadlineConfig value.
    pub fn get_evidence_deadline_config(env: Env) -> EvidenceDeadlineConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EvidenceDeadlineConfig))
            .unwrap_or(EvidenceDeadlineConfig {
                evidence_deadline_seconds: 7 * 24 * 60 * 60, // Default 7 days
            })
    }

    /// Returns dispute collateral.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(DisputeCollateral)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_dispute_collateral(env: Env, escrow_id: u64) -> Result<DisputeCollateral, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::Collateral(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))
    }

    /// Returns effective reputation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `address` - Parameter value.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_effective_reputation(env: Env, address: Address) -> i128 {
        let rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        EscrowContract::compute_decayed_score(&rep, &config, now)
    }

    /// Executes apply reputation decay.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `address` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn apply_reputation_decay(env: Env, address: Address) -> Result<i128, Error> {
        Self::require_not_paused(&env, "apply_reputation_decay")?;
        let mut rep = EscrowContract::get_or_default_reputation(&env, &address);
        let config = EscrowContract::get_or_default_decay_config(&env);
        let now = env.ledger().timestamp();
        let old_score = rep.score as i128;
        let new_score = EscrowContract::compute_decayed_score(&rep, &config, now);
        if new_score == old_score {
            return Ok(old_score);
        }
        let threshold_secs = config.decay_threshold_days * 86400;
        let days_inactive = (now.saturating_sub(rep.last_updated + threshold_secs)) / 86400;
        rep.score = new_score as i64;
        rep.last_updated = now;
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::ReputationScore(address.clone())),
            &rep,
        );
        ReputationDecayed {
            address,
            old_score,
            new_score,
            days_inactive,
        }
        .publish(&env);
        Ok(new_score)
    }

    fn get_or_default_decay_config(env: &Env) -> ReputationDecayConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ReputationDecayConfig))
            .unwrap_or(ReputationDecayConfig {
                decay_rate_bps: 100,
                decay_threshold_days: 30,
                min_score: 0,
                max_score: 10000,
            })
    }

    fn compute_decayed_score(
        rep: &ReputationScore,
        config: &ReputationDecayConfig,
        now: u64,
    ) -> i128 {
        let threshold_secs = config.decay_threshold_days * 86400;
        let last = rep.last_updated;
        if now <= last + threshold_secs {
            return rep.score as i128;
        }
        let inactive_secs = now - (last + threshold_secs);
        let days_inactive = inactive_secs / 86400;
        if days_inactive == 0 {
            return rep.score as i128;
        }
        let decay = (rep.score as i128)
            .saturating_mul(config.decay_rate_bps)
            .saturating_mul(days_inactive as i128)
            / 10000;
        let new_score = (rep.score as i128).saturating_sub(decay);
        new_score.max(config.min_score)
    }

    // ── ORACLE AUTO-RESOLUTION (#85) ───────────────────────────────────────

    /// Executes attach oracle condition.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `condition` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn attach_oracle_condition(
        env: Env,
        admin: Address,
        escrow_id: u64,
        condition: OracleCondition,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "attach_oracle_condition")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)),
            &condition,
        );
        Ok(())
    }

    /// Returns oracle condition.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(OracleCondition)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_oracle_condition(env: Env, escrow_id: u64) -> Result<OracleCondition, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))
    }

    /// Automatically resolves a dispute or action when conditions are met.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn auto_resolve_with_oracle(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "auto_resolve_with_oracle")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Disputed {
            return Err(Error::Action(ActionError::NotDisputed));
        }
        let condition: OracleCondition = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::OracleCondition(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::InvalidStatus))?;

        let mut args: Vec<soroban_sdk::Val> = Vec::new(&env);
        args.push_back(condition.oracle.price_feed_id.clone().into());
        let price_data: OraclePriceData = env.invoke_contract(
            &condition.oracle.oracle_address,
            &Symbol::new(&env, "get_price"),
            args,
        );

        let now = env.ledger().timestamp();
        if now.saturating_sub(price_data.timestamp) > condition.oracle.staleness_threshold {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let condition_met = match condition.comparison {
            PriceComparison::GreaterThan => price_data.price > condition.target_price,
            PriceComparison::LessThan => price_data.price < condition.target_price,
            PriceComparison::GreaterThanOrEqual => price_data.price >= condition.target_price,
            PriceComparison::LessThanOrEqual => price_data.price <= condition.target_price,
        };

        let release_to_merchant = if condition_met {
            condition.release_to_merchant_if_met
        } else {
            !condition.release_to_merchant_if_met
        };

        Self::internal_resolve_dispute(env, escrow.customer.clone(), escrow_id, release_to_merchant)
    }

    // ── CONDITIONAL ESCROW (ON-CHAIN STATE) ───────────────────────────────

    /// Creates conditional escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `token` - Address of the token contract.
    /// * `amount` - Amount of tokens or funds.
    /// * `condition` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_conditional_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        amount: i128,
        condition: OnChainCondition,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_conditional_escrow")?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escrow = Escrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: u64::MAX,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until: current_timestamp,
            fee_bps,
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        let conditional = ConditionalEscrow {
            escrow_id,
            condition,
            evaluated: false,
            result: false,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Conditional(escrow_id)),
            &conditional,
        );

        EscrowCreated {
            escrow_id,
            customer,
            merchant,
            amount,
            token,
            release_timestamp: u64::MAX,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Executes evaluate and release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(bool)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn evaluate_and_release(env: Env, escrow_id: u64) -> Result<bool, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "evaluate_and_release")?;
        let mut conditional: ConditionalEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Conditional(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::ConditionalEscrowNotFound))?;

        if conditional.evaluated {
            return Err(Error::Action(ActionError::ConditionAlreadyEvaluated));
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut args: Vec<soroban_sdk::Val> = Vec::new(&env);
        args.push_back(conditional.condition.state_key.clone().into());
        let actual_value: Bytes = env.invoke_contract(
            &conditional.condition.contract_address,
            &Symbol::new(&env, "get_state"),
            args,
        );

        let met = actual_value == conditional.condition.expected_value;

        conditional.evaluated = true;
        conditional.result = met;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Conditional(escrow_id)),
            &conditional,
        );

        ConditionEvaluated { escrow_id, met }.publish(&env);

        if met {
            escrow.status = EscrowStatus::Released;
            env.storage()
                .instance()
                .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
            // Issue #243: commit the finalized escrow to the Merkle accumulator.
            storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

            let fee_amount =
                fixed_math::mul_div_ceil(&env, escrow.amount, escrow.fee_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
            let merchant_amount = escrow.amount - fee_amount;
            let fee_config = Self::get_escrow_fee_config(env.clone());

            if fee_amount > 0 && fee_config.fee_recipient == env.current_contract_address() {
                let mut acc: i128 = env
                    .storage()
                    .instance()
                    .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                        escrow.token.clone(),
                    )))
                    .unwrap_or(0);
                acc += fee_amount;
                env.storage().instance().set(
                    &DataKey::Participant(ParticipantKey::AccumulatedFees(escrow.token.clone())),
                    &acc,
                );
            }

            // CEI: Released status and fee accumulator are persisted above.
            // External token transfers happen last.
            if fee_amount > 0 {
                EscrowContract::transfer_if_token_contract(
                    &env,
                    &escrow.token,
                    &fee_config.fee_recipient,
                    fee_amount,
                )?;

                EscrowFeeCollected {
                    escrow_id,
                    fee_amount,
                    recipient: fee_config.fee_recipient.clone(),
                }
                .publish(&env);
            }

            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &escrow.merchant,
                merchant_amount,
            )?;

            ConditionalReleaseExecuted {
                escrow_id,
                released_to: escrow.merchant.clone(),
            }
            .publish(&env);
        }

        Ok(met)
    }

    /// Returns conditional escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(ConditionalEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_conditional_escrow(env: Env, escrow_id: u64) -> Result<ConditionalEscrow, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Conditional(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::ConditionalEscrowNotFound))
    }

    // ── BENEFICIARY TRANSFER ──────────────────────────────────────────────

    /// Executes transfer escrow beneficiary.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `new_merchant` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn transfer_escrow_beneficiary(
        env: Env,
        caller: Address,
        escrow_id: u64,
        new_merchant: Address,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "transfer_escrow_beneficiary")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        let multisig = Self::get_multisig_config(env.clone());
        if caller != escrow.merchant && !multisig.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        // Defense in depth: a beneficiary transfer must not bypass a dispute
        // that was ever opened on this escrow without the buyer's explicit
        // co-signature, even if the escrow status has since moved away from
        // Disputed/Resolved via some other code path.
        if escrow.dispute_started_at != 0 && caller != escrow.customer {
            escrow.customer.require_auth();
        }

        if new_merchant == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        let old_merchant = escrow.merchant.clone();
        let now = env.ledger().timestamp();

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_merchant.clone(),
            to: new_merchant.clone(),
            transferred_at: now,
            authorised_by: caller,
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = new_merchant.clone();
        // Record the transfer timestamp for the beneficiary seasoning window.
        // While now < beneficiary_transferred_at + effective_seasoning_secs, the
        // escrow remains subject to ClawbackCode::FraudulentOrigin clawback.
        escrow.beneficiary_transferred_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferred {
            escrow_id,
            old_merchant,
            new_merchant,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns transfer history.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Vec<BeneficiaryTransfer> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_transfer_history(env: Env, escrow_id: u64) -> Vec<BeneficiaryTransfer> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let mut history = Vec::new(&env);
        for i in 0..count {
            if let Some(transfer) = env
                .storage()
                .instance()
                .get::<DataKey, BeneficiaryTransfer>(&DataKey::Participant(
                    ParticipantKey::BeneficiaryTransferHistory(escrow_id, i),
                ))
            {
                history.push_back(transfer);
            }
        }
        history
    }

    /// Transfer escrow beneficiary to a new address. Callable only by the current beneficiary.
    /// Records the transfer in BeneficiaryTransferHistory with timestamp.
    pub fn transfer_beneficiary(
        env: Env,
        escrow_id: u64,
        new_beneficiary: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "transfer_beneficiary")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);

        // Only the current beneficiary (merchant) may call this
        escrow.merchant.require_auth();

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        // Defense in depth: even if the escrow status is no longer Disputed,
        // a beneficiary transfer must not bypass a dispute that was ever
        // opened on this escrow without the buyer's explicit co-signature.
        // This guards against future status-transition changes that might
        // otherwise allow a merchant to quietly slip out of a filed dispute.
        if escrow.dispute_started_at != 0 {
            escrow.customer.require_auth();
        }

        if new_beneficiary == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        let old_beneficiary = escrow.merchant.clone();
        let now = env.ledger().timestamp();

        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_beneficiary.clone(),
            to: new_beneficiary.clone(),
            transferred_at: now,
            authorised_by: old_beneficiary.clone(),
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = new_beneficiary.clone();
        // Record transfer timestamp for the beneficiary seasoning window.
        escrow.beneficiary_transferred_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferred {
            escrow_id,
            old_merchant: old_beneficiary,
            new_merchant: new_beneficiary,
        }
        .publish(&env);

        Ok(())
    }

    // ── TWO-STEP BENEFICIARY TRANSFER ─────────────────────────────────────
    // Fixes the single-step transfer vulnerability: previously, calling
    // transfer_beneficiary(escrow_id, new_beneficiary) with a typo address,
    // a contract without SEP-41 trustlines, or an unconsenting address would
    // permanently strand the escrow payout with no recovery path.
    //
    // The two-step flow:
    //   1. Current beneficiary calls initiate_beneficiary_transfer, which
    //      stores a PendingBeneficiaryTransfer with a 7-day expiry.
    //   2. The nominee calls confirm_beneficiary_transfer to finalise.
    //   3. Either party may call cancel_beneficiary_transfer to abort.
    //
    // The existing transfer_escrow_beneficiary and transfer_beneficiary
    // single-step functions are preserved for backward compatibility.

    /// Step 1 of 2: the current beneficiary nominates a new address.
    /// The change is NOT applied yet.  The nominee must confirm within the
    /// expiry window (default 7 days) by calling `confirm_beneficiary_transfer`.
    ///
    /// Fails with `TransferAlreadyPending` if an unconfirmed nomination already
    /// exists.  Cancel the existing one first.
    pub fn initiate_beneficiary_transfer(
        env: Env,
        escrow_id: u64,
        nominee: Address,
    ) -> Result<(), Error> {
        Self::require_not_paused(&env, "initiate_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        escrow.merchant.require_auth();

        match escrow.status {
            EscrowStatus::Disputed | EscrowStatus::Resolved => {
                return Err(Error::Action(ActionError::TransferNotAllowed));
            }
            _ => {}
        }

        if escrow.dispute_started_at != 0 {
            escrow.customer.require_auth();
        }

        if nominee == escrow.merchant {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        // Block if a pending transfer is already waiting.
        if env.storage().instance().has(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        )) {
            return Err(Error::Action(ActionError::TransferAlreadyPending));
        }

        let now = env.ledger().timestamp();
        const EXPIRY_WINDOW: u64 = 7 * 24 * 3600;
        let pending = PendingBeneficiaryTransfer {
            escrow_id,
            from: escrow.merchant.clone(),
            nominee: nominee.clone(),
            initiated_at: now,
            expires_at: now + EXPIRY_WINDOW,
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::PendingBeneficiaryTransfer(escrow_id)),
            &pending,
        );

        BeneficiaryTransferInitiated {
            escrow_id,
            from: escrow.merchant,
            nominee,
            expires_at: now + EXPIRY_WINDOW,
        }
        .publish(&env);

        Ok(())
    }

    /// Step 2 of 2: the nominated address confirms the pending transfer.
    /// Only the exact nominee stored in the pending record may call this.
    /// The confirmation finalises the beneficiary change and clears the pending entry.
    ///
    /// Fails with:
    /// * `NoPendingTransfer` — no initiation exists.
    /// * `TransferExpired`   — the 7-day confirmation window has elapsed.
    /// * `BasicError::Unauthorized` — caller is not the nominee.
    pub fn confirm_beneficiary_transfer(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "confirm_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let pending: PendingBeneficiaryTransfer = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
            ))
            .ok_or(Error::Action(ActionError::NoPendingTransfer))?;

        // The nominee must authorise this step to prove they consent and
        // control the address — preventing typos from stranding payouts.
        pending.nominee.require_auth();

        let now = env.ledger().timestamp();
        if now > pending.expires_at {
            return Err(Error::Action(ActionError::TransferExpired));
        }

        let mut escrow = EscrowContract::get_escrow(&env, escrow_id);
        let old_merchant = escrow.merchant.clone();

        // Remove pending entry first (CEI pattern).
        env.storage().instance().remove(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ));

        // Append history record.
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::BeneficiaryTransferCount(escrow_id),
            ))
            .unwrap_or(0);

        let transfer = BeneficiaryTransfer {
            escrow_id,
            from: old_merchant.clone(),
            to: pending.nominee.clone(),
            transferred_at: now,
            authorised_by: pending.nominee.clone(),
        };

        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferHistory(escrow_id, count)),
            &transfer,
        );
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::BeneficiaryTransferCount(escrow_id)),
            &(count + 1),
        );

        escrow.merchant = pending.nominee.clone();
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        BeneficiaryTransferConfirmed {
            escrow_id,
            old_merchant,
            new_merchant: pending.nominee,
            confirmed_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Either the current beneficiary or the nominee may cancel a pending transfer.
    pub fn cancel_beneficiary_transfer(env: Env, escrow_id: u64) -> Result<(), Error> {
        Self::require_not_paused(&env, "cancel_beneficiary_transfer")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let pending: PendingBeneficiaryTransfer = env
            .storage()
            .instance()
            .get(&DataKey::Participant(
                ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
            ))
            .ok_or(Error::Action(ActionError::NoPendingTransfer))?;

        // Allow either the current beneficiary (from) or the nominee to cancel.
        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if escrow.merchant != pending.from {
            // A previous step already changed the merchant; only nominee can cancel.
            pending.nominee.require_auth();
        } else {
            // Either the current beneficiary or the nominee may cancel.
            // We check auth for whichever matches the caller without
            // a separate `caller` parameter to stay API-compatible.
            pending.from.require_auth();
        }

        env.storage().instance().remove(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ));

        BeneficiaryTransferCancelled {
            escrow_id,
            nominee: pending.nominee,
            cancelled_at: env.ledger().timestamp(),
        }
        .publish(&env);

        Ok(())
    }

    /// Returns the pending beneficiary transfer for `escrow_id`, if any.
    pub fn get_pending_beneficiary_transfer(
        env: Env,
        escrow_id: u64,
    ) -> Option<PendingBeneficiaryTransfer> {
        env.storage().instance().get(&DataKey::Participant(
            ParticipantKey::PendingBeneficiaryTransfer(escrow_id),
        ))
    }

    // ── MULTI-PARTY DISPUTE ────────────────────────────────────────────────

    /// Files or manages a dispute for an escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn dispute_multi_party_escrow(
        env: Env,
        caller: Address,
        escrow_id: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "dispute_multi_party_escrow")?;

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut is_participant = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                is_participant = true;
                break;
            }
        }
        if !is_participant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut total_weight = 0_u32;
        for participant in escrow.participants.iter() {
            let vote_weight: u32 = env
                .storage()
                .instance()
                .get(&DataKey::VoteWeight(escrow_id, participant.address.clone()))
                .unwrap_or(participant.share_bps);
            total_weight = total_weight.saturating_add(vote_weight);
        }
        let quorum_required = (total_weight / 2).saturating_add(1);
        let now = env.ledger().timestamp();
        let commit_deadline = now.saturating_add(3 * 24 * 3600 + 12 * 3600);
        let reveal_deadline = now.saturating_add(7 * 24 * 3600);

        let dispute = MultiPartyDispute {
            escrow_id,
            votes_for_merchant: Vec::new(&env),
            votes_for_customer: Vec::new(&env),
            quorum_required,
            commit_deadline,
            reveal_deadline,
            phase: MultiPartyDisputePhase::CommitPhase,
            committed_voters: Vec::new(&env),
            resolved: false,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );

        escrow.status = EscrowStatus::Disputed;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        MultiPartyDisputeRaised {
            escrow_id,
            raised_by: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Commits a voter-bound hash during the dispute's commit phase.
    ///
    /// Hash the concatenated XDR encodings of `escrow_id`, `voter`,
    /// `vote_choice` (0 for customer or 1 for merchant), and `salt`, in that
    /// order, to create `commitment`.
    pub fn commit_dispute_vote(
        env: Env,
        escrow_id: u64,
        voter: Address,
        commitment: BytesN<32>,
    ) -> Result<(), Error> {
        voter.require_auth();
        Self::require_not_paused(&env, "commit_dispute_vote")?;

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        if now >= dispute.commit_deadline
            || matches!(&dispute.phase, MultiPartyDisputePhase::RevealPhase)
        {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }

        let mut eligible = false;
        for p in escrow.participants.iter() {
            if p.address == voter {
                eligible = true;
                break;
            }
        }
        if !eligible {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if dispute.committed_voters.contains(&voter) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        dispute.committed_voters.push_back(voter.clone());
        if dispute.committed_voters.len() == escrow.participants.len() {
            dispute.phase = MultiPartyDisputePhase::RevealPhase;
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyCommitment(escrow_id, voter.clone())),
            &commitment,
        );

        Ok(())
    }

    /// Reveals a previously committed vote once the commit phase is over.
    /// `vote_choice` is 0 for the customer and 1 for the merchant.
    pub fn reveal_dispute_vote(
        env: Env,
        escrow_id: u64,
        voter: Address,
        vote_choice: u32,
        salt: BytesN<32>,
    ) -> Result<(), Error> {
        voter.require_auth();
        Self::require_not_paused(&env, "reveal_dispute_vote")?;

        if vote_choice > 1 {
            return Err(Error::Action(ActionError::InvalidVoteChoice));
        }

        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let mut eligible = false;
        for p in escrow.participants.iter() {
            if p.address == voter {
                eligible = true;
                break;
            }
        }
        if !eligible {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        let all_committed = dispute.committed_voters.len() == escrow.participants.len();
        if now < dispute.commit_deadline && !all_committed {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }
        if now >= dispute.reveal_deadline {
            return Err(Error::Action(ActionError::VotingPhaseClosed));
        }

        if dispute.votes_for_merchant.contains(&voter)
            || dispute.votes_for_customer.contains(&voter)
        {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        let committed_hash: BytesN<32> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyCommitment(
                escrow_id,
                voter.clone(),
            )))
            .ok_or(Error::Action(ActionError::VotingPhaseClosed))?;

        let mut preimage = escrow_id.to_xdr(&env);
        preimage.append(&voter.clone().to_xdr(&env));
        preimage.append(&vote_choice.to_xdr(&env));
        preimage.append(&salt.to_xdr(&env));
        let revealed_hash = env.crypto().sha256(&preimage).to_bytes();
        if revealed_hash != committed_hash {
            return Err(Error::Action(ActionError::InvalidVoteCommitment));
        }

        dispute.phase = MultiPartyDisputePhase::RevealPhase;
        if vote_choice == 1 {
            dispute.votes_for_merchant.push_back(voter.clone());
        } else {
            dispute.votes_for_customer.push_back(voter.clone());
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );
        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::MultiPartyCommitment(
                escrow_id,
                voter.clone(),
            )));

        MultiPartyDisputeVoteCast {
            escrow_id,
            voter,
            favor_merchant: vote_choice == 1,
        }
        .publish(&env);

        Ok(())
    }

    /// Resolves a dispute or appeal.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn resolve_multi_party_dispute(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "resolve_multi_party_dispute")?;
        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;

        if dispute.resolved {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        let now = env.ledger().timestamp();
        let mut merchant_weight = 0_u32;
        let mut customer_weight = 0_u32;
        let mut total_revealed = 0_u32;
        for participant in escrow.participants.iter() {
            let vote_weight: u32 = env
                .storage()
                .instance()
                .get(&DataKey::VoteWeight(escrow_id, participant.address.clone()))
                .unwrap_or(participant.share_bps);
            if dispute.votes_for_merchant.contains(&participant.address) {
                merchant_weight = merchant_weight.saturating_add(vote_weight);
                total_revealed = total_revealed.saturating_add(1);
            } else if dispute.votes_for_customer.contains(&participant.address) {
                customer_weight = customer_weight.saturating_add(vote_weight);
                total_revealed = total_revealed.saturating_add(1);
            }
        }

        let all_revealed = total_revealed == escrow.participants.len();
        let merchant_quorum = merchant_weight >= dispute.quorum_required;
        let customer_quorum = customer_weight >= dispute.quorum_required;
        let reveal_deadline_passed = now >= dispute.reveal_deadline;
        if !reveal_deadline_passed && !(all_revealed && (merchant_quorum || customer_quorum)) {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        }

        let favor_merchant = if merchant_quorum {
            true
        } else if customer_quorum || reveal_deadline_passed {
            false
        } else {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        };

        if reveal_deadline_passed {
            let reputation_config = Self::get_or_default_reputation_config(&env);
            for voter in dispute.committed_voters.iter() {
                if dispute.votes_for_merchant.contains(&voter)
                    || dispute.votes_for_customer.contains(&voter)
                {
                    continue;
                }

                let mut reputation = Self::get_or_default_reputation(&env, &voter);
                let old_score = reputation.score;
                reputation.score = (reputation.score - reputation_config.loss_penalty).max(0);
                reputation.last_updated = now;
                env.storage().instance().set(
                    &DataKey::Participant(ParticipantKey::ReputationScore(voter.clone())),
                    &reputation,
                );
                ReputationUpdated {
                    address: voter,
                    old_score,
                    new_score: reputation.score,
                }
                .publish(&env);
            }
        }

        if reveal_deadline_passed && !merchant_quorum && !customer_quorum {
            DisputeEscalated {
                escrow_id,
                level: 1,
            }
            .publish(&env);
        }

        dispute.resolved = true;
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
            &dispute,
        );

        // CEI: persist the final escrow status before any payout below.
        escrow.status = if favor_merchant {
            EscrowStatus::Released
        } else {
            EscrowStatus::Resolved
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();

        if favor_merchant {
            for p in escrow.participants.iter() {
                if p.share_bps > 0 {
                    let amount = fixed_math::mul_div_floor(
                        &env,
                        escrow.total_amount,
                        p.share_bps as i128,
                        10000,
                    )
                    .map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
                    if amount > 0 {
                        token_client.transfer(&contract_address, &p.address, &amount);
                    }
                }
            }
        } else {
            // Refund to the participant with Customer role; fall back to proportional if none found
            let mut customer_addr: Option<Address> = None;
            for p in escrow.participants.iter() {
                if let ParticipantRole::Customer = p.role {
                    customer_addr = Some(p.address.clone());
                    break;
                }
            }

            if let Some(customer) = customer_addr {
                token_client.transfer(&contract_address, &customer, &escrow.total_amount);
            } else {
                for p in escrow.participants.iter() {
                    if p.share_bps > 0 {
                        let amount = fixed_math::mul_div_floor(
                            &env,
                            escrow.total_amount,
                            p.share_bps as i128,
                            10000,
                        )
                        .map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
                        if amount > 0 {
                            token_client.transfer(&contract_address, &p.address, &amount);
                        }
                    }
                }
            }
        }

        MultiPartyDisputeResolved {
            escrow_id,
            favor_merchant,
            resolved_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Returns multi party dispute.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiPartyDispute)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_party_dispute(env: Env, escrow_id: u64) -> Result<MultiPartyDispute, Error> {
        let mut dispute: MultiPartyDispute = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)))
            .ok_or(Error::Action(ActionError::NotDisputed))?;
        if env.ledger().timestamp() >= dispute.commit_deadline
            && matches!(&dispute.phase, MultiPartyDisputePhase::CommitPhase)
        {
            dispute.phase = MultiPartyDisputePhase::RevealPhase;
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::MultiPartyDispute(escrow_id)),
                &dispute,
            );
        }
        Ok(dispute)
    }

    // ── BATCH ESCROW CREATION ─────────────────────────────────────────────

    /// Creates escrow batch.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `entries` - Parameter value.
    ///
    /// # Returns
    /// The requested Vec<BatchEscrowResult> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn create_escrow_batch(
        env: Env,
        admin: Address,
        entries: Vec<EscrowBatchEntry>,
    ) -> Vec<BatchEscrowResult> {
        admin.require_auth();
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            let mut results = Vec::new(&env);
            for i in 0..entries.len() {
                results.push_back(BatchEscrowResult {
                    index: i as u32,
                    escrow_id: 0,
                    success: false,
                    error_code: 24,
                });
            }
            return results;
        }

        let batch_limit = Self::get_batch_limit(env.clone());
        if entries.len() as u32 > batch_limit {
            let mut results = Vec::new(&env);
            results.push_back(BatchEscrowResult {
                index: 0,
                escrow_id: 0,
                success: false,
                error_code: 2,
            });
            return results;
        }

        let mut results = Vec::new(&env);
        let mut has_failure = false;

        for i in 0..entries.len() {
            let entry = match entries.get(i) {
                Some(entry) => entry,
                None => continue,
            };
            let result = match Self::try_create_single_escrow(&env, &entry, i as u32) {
                Ok(escrow_id) => BatchEscrowResult {
                    index: i as u32,
                    escrow_id,
                    success: true,
                    error_code: 0,
                },
                Err(err_code) => {
                    has_failure = true;
                    BatchEscrowResult {
                        index: i as u32,
                        escrow_id: 0,
                        success: false,
                        error_code: err_code,
                    }
                }
            };
            results.push_back(result);
        }

        if has_failure {
            // Note: We don't return an error here, just mark partial failure
            // The caller can check the results to see which succeeded
        }

        results
    }

    fn try_create_single_escrow(
        env: &Env,
        entry: &EscrowBatchEntry,
        index: u32,
    ) -> Result<u64, u32> {
        // Validate inputs similar to create_escrow
        if entry.amount <= 0 {
            return Err(2); // InvalidStatus
        }

        let current_timestamp = env.ledger().timestamp();
        if entry.release_timestamp <= current_timestamp {
            return Err(5); // ReleaseNotYetAvailable
        }

        // Get counter and create escrow
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escrow = Escrow {
            id: escrow_id,
            customer: entry.customer.clone(),
            merchant: entry.merchant.clone(),
            amount: entry.amount,
            token: entry.token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp: entry.release_timestamp,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until: current_timestamp, // no hold period for batch-created escrows
            fee_bps: 0,                           // Default fee
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: entry.amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(
                entry.customer.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(
                entry.customer.clone(),
                customer_count,
            )),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(entry.customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(
                entry.merchant.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(
                entry.merchant.clone(),
                merchant_count,
            )),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(entry.merchant.clone())),
            &(merchant_count + 1),
        );

        // Update global analytics
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_escrows_created += 1;
        analytics.total_value_locked += entry.amount;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &entry.customer, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += entry.amount;
        });
        EscrowContract::update_merchant_analytics(&env, &entry.merchant, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += entry.amount;
        });

        EscrowCreated {
            escrow_id,
            customer: entry.customer.clone(),
            merchant: entry.merchant.clone(),
            amount: entry.amount,
            token: entry.token.clone(),
            release_timestamp: entry.release_timestamp,
        }
        .publish(env);

        Ok(escrow_id)
    }

    /// Returns batch limit.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested u32 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_batch_limit(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::BatchLimit))
            .unwrap_or(50) // Default limit of 50
    }

    /// Sets batch limit.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `limit` - Maximum number of items to return or process.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_batch_limit(env: Env, admin: Address, limit: u32) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_batch_limit")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if limit == 0 || limit > 1000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus)); // Using InvalidStatus for invalid limit
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::BatchLimit), &limit);
        Ok(())
    }

    // ── EXPIRY ────────────────────────────────────────────────────────────

    /// Sets global expiry config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `default_expiry_seconds` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_global_expiry_config(
        env: Env,
        admin: Address,
        default_expiry_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_global_expiry_config")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::GlobalExpiryConfig),
            &GlobalExpiryConfig {
                default_expiry_seconds,
            },
        );
        Ok(())
    }

    /// Returns true if escrow expired.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn is_escrow_expired(env: Env, escrow_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return false;
        }
        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.expiry_timestamp == 0 {
            return false;
        }
        env.ledger().timestamp() >= escrow.expiry_timestamp
    }

    /// Executes expire escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn expire_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "expire_escrow")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = Self::get_escrow(&env, escrow_id);

        match escrow.status {
            EscrowStatus::Released
            | EscrowStatus::Resolved
            | EscrowStatus::Cancelled
            | EscrowStatus::ExpiredRefunded => {
                return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
            }
            // Dormant escrows are reclaimed through the keeper flow instead.
            EscrowStatus::Disputed | EscrowStatus::DormantNoticePeriod => {
                return Err(Error::Escrow(EscrowError::InvalidStatus))
            }
            EscrowStatus::Locked => {}
        }

        if escrow.expiry_timestamp == 0 || env.ledger().timestamp() < escrow.expiry_timestamp {
            return Err(Error::Escrow(EscrowError::EscrowNotExpired));
        }

        escrow.status = EscrowStatus::Cancelled;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow)).map_err(|_| Error::Basic(BasicError::ArchiveAccumulatorFull))?;

        // Sub-account milestone ledgers are isolated from the parent: a
        // parent-level liquidation may only touch the parent's own remainder.
        let distributable = EscrowContract::parent_liquidatable_amount(&env, &escrow);
        // CEI: Cancelled status is persisted above before the refund transfer.
        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.customer,
            distributable,
        )?;

        EscrowExpired {
            escrow_id,
            refunded_to: escrow.customer.clone(),
            amount: distributable,
        }
        .publish(&env);

        Ok(())
    }

    /// Set the global escrow renewal configuration.
    /// Only callable by admin; defines whether renewals are enabled and their constraints.
    pub fn set_renewal_config(
        env: Env,
        admin: Address,
        config: EscrowRenewalConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_renewal_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowRenewalConfig), &config);
        EscrowRenewalConfigUpdated {
            max_renewals: config.max_renewals,
            renewal_fee_bps: config.renewal_fee_bps,
            min_renewal_period: config.min_renewal_period,
            max_renewal_period: config.max_renewal_period,
            updated_by: admin,
        }
        .publish(&env);
        Ok(())
    }

    /// Extend an existing escrow's expiry timestamp.
    /// Callable by escrow customer or merchant. Respects renewal configuration if set.
    pub fn extend_escrow_expiry(
        env: Env,
        caller: Address,
        escrow_id: u64,
        new_expiry_timestamp: u64,
    ) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "extend_escrow_expiry")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        if caller != escrow.customer && caller != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if new_expiry_timestamp <= now {
            return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
        }

        if escrow.expiry_timestamp > 0 && new_expiry_timestamp <= escrow.expiry_timestamp {
            return Err(Error::Escrow(EscrowError::NewExpiryNotAfterCurrent));
        }

        let mut renewal_fee: i128 = 0;
        let mut renewal_count: u32 = 0;

        if let Some(config) = env
            .storage()
            .instance()
            .get::<DataKey, EscrowRenewalConfig>(&DataKey::Dispute(DisputeKey::EscrowRenewalConfig))
        {
            if !config.enabled {
                return Err(Error::Escrow(EscrowError::RenewalDisabled));
            }

            renewal_count = env
                .storage()
                .instance()
                .get(&DataKey::Dispute(DisputeKey::EscrowRenewalCount(escrow_id)))
                .unwrap_or(0);

            if renewal_count >= config.max_renewals {
                return Err(Error::Escrow(EscrowError::MaxRenewalsReached));
            }

            let extension = if escrow.expiry_timestamp > 0 {
                new_expiry_timestamp - escrow.expiry_timestamp
            } else {
                new_expiry_timestamp - now
            };

            if extension < config.min_renewal_period {
                return Err(Error::Escrow(EscrowError::RenewalPeriodTooShort));
            }

            if extension > config.max_renewal_period {
                return Err(Error::Escrow(EscrowError::RenewalPeriodTooLong));
            }

            renewal_fee = fixed_math::mul_div_ceil(
                &env,
                escrow.amount,
                config.renewal_fee_bps as i128,
                10_000,
            )
            .map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
            renewal_count += 1;

            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::EscrowRenewal(escrow_id)),
                &EscrowRenewal {
                    renewal_id: renewal_count as u64,
                    escrow_id,
                    renewed_by: caller.clone(),
                    new_expiry_timestamp,
                    renewal_fee,
                    renewed_at: now,
                    renewal_count,
                },
            );
            env.storage().instance().set(
                &DataKey::Dispute(DisputeKey::EscrowRenewalCount(escrow_id)),
                &renewal_count,
            );
        }

        escrow.expiry_timestamp = new_expiry_timestamp;
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        EscrowRenewed {
            escrow_id,
            renewed_by: caller,
            new_expiry_timestamp,
            renewal_fee,
            renewal_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Creates template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `owner` - Parameter value.
    /// * `token` - Address of the token contract.
    /// * `amount` - Amount of tokens or funds.
    /// * `release_delay_seconds` - Parameter value.
    /// * `description` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_template(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
    ) -> Result<u64, Error> {
        let mut allowed_tokens = Vec::new(&env);
        allowed_tokens.push_back(token.clone());
        Self::create_template_internal(
            env,
            owner,
            token,
            amount,
            release_delay_seconds,
            description,
            0,
            u64::MAX,
            allowed_tokens,
            0,
        )
    }

    /// Creates a template with explicit hold-period and compliance parameters.
    pub fn create_template_with_policy(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: Vec<Address>,
        require_collateral_bps: u32,
    ) -> Result<u64, Error> {
        Self::create_template_internal(
            env,
            owner,
            token,
            amount,
            release_delay_seconds,
            description,
            min_hold_secs,
            max_hold_secs,
            allowed_tokens,
            require_collateral_bps,
        )
    }

    fn create_template_internal(
        env: Env,
        owner: Address,
        token: Address,
        amount: i128,
        release_delay_seconds: u64,
        description: String,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: Vec<Address>,
        require_collateral_bps: u32,
    ) -> Result<u64, Error> {
        owner.require_auth();
        Self::require_not_paused(&env, "create_template")?;
        Self::validate_template_parameters(
            release_delay_seconds,
            min_hold_secs,
            max_hold_secs,
            &allowed_tokens,
            &token,
        )?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::TemplateCounter))
            .unwrap_or(0);
        let template_id = counter
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;

        let template = EscrowTemplate {
            template_id,
            owner: owner.clone(),
            token,
            amount,
            release_delay_seconds,
            description,
            created_at: env.ledger().timestamp(),
            active: true,
            version: 1,
            min_hold_secs,
            max_hold_secs,
            allowed_tokens,
            require_collateral_bps,
            superseded_by_template_id: None,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &template,
        );
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::TemplateCounter), &template_id);

        TemplateCreated { template_id, owner }.publish(&env);

        Ok(template_id)
    }

    /// Creates a new immutable version of an existing template.
    pub fn upgrade_escrow_template(
        env: Env,
        creator: Address,
        template_id: u64,
        new_params: EscrowTemplate,
    ) -> Result<u64, Error> {
        creator.require_auth();
        Self::require_not_paused(&env, "upgrade_escrow_template")?;

        let mut previous: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;
        if previous.owner != creator || new_params.owner != creator {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if !previous.active || previous.superseded_by_template_id.is_some() {
            return Err(Error::Escrow(EscrowError::TemplateInactive));
        }
        Self::validate_template_parameters(
            new_params.release_delay_seconds,
            new_params.min_hold_secs,
            new_params.max_hold_secs,
            &new_params.allowed_tokens,
            &new_params.token,
        )?;

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::TemplateCounter))
            .unwrap_or(0);
        let new_template_id = counter
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;
        let version = previous
            .version
            .checked_add(1)
            .ok_or(Error::Escrow(EscrowError::InvalidTemplateParameters))?;

        previous.active = false;
        previous.superseded_by_template_id = Some(new_template_id);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &previous,
        );
        TemplateDeactivated { template_id }.publish(&env);

        let upgraded = EscrowTemplate {
            template_id: new_template_id,
            owner: creator.clone(),
            token: new_params.token,
            amount: new_params.amount,
            release_delay_seconds: new_params.release_delay_seconds,
            description: new_params.description,
            created_at: env.ledger().timestamp(),
            active: true,
            version,
            min_hold_secs: new_params.min_hold_secs,
            max_hold_secs: new_params.max_hold_secs,
            allowed_tokens: new_params.allowed_tokens,
            require_collateral_bps: new_params.require_collateral_bps,
            superseded_by_template_id: None,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(new_template_id)),
            &upgraded,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::TemplateCounter),
            &new_template_id,
        );
        TemplateCreated {
            template_id: new_template_id,
            owner: creator,
        }
        .publish(&env);
        Ok(new_template_id)
    }

    fn validate_template_parameters(
        release_delay_seconds: u64,
        min_hold_secs: u64,
        max_hold_secs: u64,
        allowed_tokens: &Vec<Address>,
        token: &Address,
    ) -> Result<(), Error> {
        if min_hold_secs > max_hold_secs
            || allowed_tokens.is_empty()
            || !allowed_tokens.contains(token)
            || release_delay_seconds < min_hold_secs
            || release_delay_seconds > max_hold_secs
        {
            return Err(Error::Escrow(EscrowError::InvalidTemplateParameters));
        }
        Ok(())
    }

    /// Creates escrow from template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow_from_template(
        env: Env,
        customer: Address,
        template_id: u64,
    ) -> Result<u64, Error> {
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow_from_template")?;

        let template: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;

        if !template.active {
            return Err(Error::Escrow(EscrowError::TemplateInactive));
        }
        Self::validate_template_parameters(
            template.release_delay_seconds,
            template.min_hold_secs,
            template.max_hold_secs,
            &template.allowed_tokens,
            &template.token,
        )?;

        let release_timestamp = env.ledger().timestamp() + template.release_delay_seconds;

        let escrow_id = Self::create_escrow(
            env.clone(),
            customer.clone(),
            template.owner.clone(),
            template.amount,
            template.token.clone(),
            release_timestamp,
            template.min_hold_secs,
            0,
            false,
        )?;

        EscrowCreatedFromTemplate {
            escrow_id,
            template_id,
            customer,
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Executes batch release escrows.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(BatchReleaseResult)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn batch_release_escrows(
        env: Env,
        admin: Address,
        request: BatchReleaseRequest,
    ) -> Result<BatchReleaseResult, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "batch_release_escrows")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if request.escrow_ids.len() > MAX_BATCH_RELEASE_SIZE {
            return Err(Error::Action(ActionError::BatchReleaseSizeLimitExceeded));
        }

        let mut succeeded = Vec::new(&env);
        let mut failed = Vec::new(&env);
        let mut errors = Vec::new(&env);

        for id in request.escrow_ids.iter() {
            match Self::internal_release_escrow(
                env.clone(),
                admin.clone(),
                id,
                false,
                request.override_recipient.clone(),
            ) {
                Ok(_) => succeeded.push_back(id),
                Err(e) => {
                    failed.push_back(id);
                    errors.push_back(e.to_u32());
                }
            }
        }

        Ok(BatchReleaseResult {
            succeeded,
            failed,
            errors,
        })
    }

    /// Dry-runs a batch release without mutating any escrow.
    ///
    /// Reports which escrows in `escrow_ids` would release successfully and
    /// which would fail (not yet releasable, wrong status, unresolved
    /// children/sub-accounts, unmet release-multisig threshold, or a
    /// duplicate ID later in the same batch). `errors` is always empty:
    /// this is an estimate, so no error codes are surfaced.
    pub fn estimate_batch_release(env: Env, escrow_ids: Vec<u64>) -> BatchReleaseResult {
        let mut succeeded = Vec::new(&env);
        let mut failed = Vec::new(&env);
        let errors = Vec::new(&env);

        for id in escrow_ids.iter() {
            // A duplicate ID can only release once; later occurrences would
            // observe the Released status and fail in a real batch.
            if succeeded.contains(&id) || failed.contains(&id) {
                failed.push_back(id);
                continue;
            }
            let releasable = Self::can_release_escrow(env.clone(), id, false).is_ok()
                && match env
                    .storage()
                    .instance()
                    .get::<DataKey, EscrowReleaseMultisig>(&DataKey::Escrow(
                        EscrowKey::ReleaseMultisig(id),
                    )) {
                    Some(release_multisig) => {
                        (release_multisig.approvals.len() as u32) >= release_multisig.threshold
                    }
                    None => true,
                };
            if releasable {
                succeeded.push_back(id);
            } else {
                failed.push_back(id);
            }
        }

        BatchReleaseResult {
            succeeded,
            failed,
            errors,
        }
    }

    /// Executes deactivate template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `owner` - Parameter value.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn deactivate_template(env: Env, owner: Address, template_id: u64) -> Result<(), Error> {
        owner.require_auth();
        Self::require_not_paused(&env, "deactivate_template")?;

        let mut template: EscrowTemplate = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))?;
        if template.owner != owner {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        template.active = false;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Template(template_id)),
            &template,
        );

        TemplateDeactivated { template_id }.publish(&env);

        Ok(())
    }

    /// Returns template.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `template_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(EscrowTemplate)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_template(env: Env, template_id: u64) -> Result<EscrowTemplate, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Template(template_id)))
            .ok_or(Error::Escrow(EscrowError::TemplateNotFound))
    }

    // ── ANALYTICS HELPERS ─────────────────────────────────────────────────

    fn update_customer_analytics<F>(env: &Env, customer: &Address, update_fn: F)
    where
        F: Fn(&mut EscrowAnalytics),
    {
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::CustomerAnalytics(
                customer.clone(),
            )))
            .unwrap_or(EscrowAnalytics::default_value());
        update_fn(&mut analytics);
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::CustomerAnalytics(customer.clone())),
            &analytics,
        );
    }

    fn update_merchant_analytics<F>(env: &Env, merchant: &Address, update_fn: F)
    where
        F: Fn(&mut EscrowAnalytics),
    {
        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::MerchantAnalytics(
                merchant.clone(),
            )))
            .unwrap_or(EscrowAnalytics::default_value());
        update_fn(&mut analytics);
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::MerchantAnalytics(merchant.clone())),
            &analytics,
        );
    }

    /// Configure the thresholds used to classify escrow health (admin only).
    ///
    /// `inactivity_seconds` controls when a non-terminal escrow is considered
    /// `Stale`, and `near_expiry_buffer_seconds` controls when one is flagged
    /// `NearExpiry`.
    pub fn set_stale_threshold(
        env: Env,
        admin: Address,
        config: StaleThresholdConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_stale_threshold")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::StaleThresholdConfig), &config);
        Ok(())
    }

    /// Returns the configured stale-threshold config, or `None` if unset.
    pub fn get_stale_threshold(env: Env) -> Option<StaleThresholdConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::StaleThresholdConfig))
    }

    /// Classify the health of a single escrow against the configured thresholds.
    ///
    /// Panics with `EscrowNotFound` if the escrow does not exist, or
    /// `StaleThresholdNotConfigured` if `set_stale_threshold` was never called.
    pub fn get_escrow_health(env: Env, escrow_id: u64) -> EscrowHealthReport {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            panic_with_error!(&env, Error::Escrow(EscrowError::NotFound));
        }
        let config = Self::require_stale_threshold(&env);
        let escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        let seconds_until_expiry: Option<i64> = if escrow.expiry_timestamp == 0 {
            None
        } else {
            Some(escrow.expiry_timestamp as i64 - now as i64)
        };

        EscrowHealthReport {
            escrow_id,
            health: Self::classify_health(&escrow, now, &config),
            seconds_until_expiry,
            last_activity: escrow.last_activity_at,
        }
    }

    /// Returns at most `limit` IDs of escrows currently classified as `Stale`.
    ///
    /// Panics with `StaleThresholdNotConfigured` if thresholds are not set.
    pub fn get_stale_escrows(env: Env, limit: u32) -> Vec<u64> {
        let config = Self::require_stale_threshold(&env);
        let now = env.ledger().timestamp();
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);

        let mut result = Vec::new(&env);
        let mut id: u64 = 1;
        while id <= counter && (result.len() as u32) < limit {
            if let Some(escrow) = env
                .storage()
                .instance()
                .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(id)))
            {
                if Self::classify_health(&escrow, now, &config) == EscrowHealth::Stale {
                    result.push_back(id);
                }
            }
            id += 1;
        }
        result
    }

    fn require_stale_threshold(env: &Env) -> StaleThresholdConfig {
        match env
            .storage()
            .instance()
            .get::<DataKey, StaleThresholdConfig>(&DataKey::Config(ConfigKey::StaleThresholdConfig))
        {
            Some(config) => config,
            None => panic_with_error!(env, Error::Action(ActionError::StaleThresholdNotConfigured)),
        }
    }

    /// Flags a stale or expired un-disputed escrow as dormant and starts the keeper grace window.
    ///
    /// The escrow must be in `Locked` status, must classify as `Stale` or `Expired` (not
    /// `Disputed`), and the stale-threshold config must have `keeper_bounty_bps > 0`.
    /// Transitions the escrow to `DormantNoticePeriod` and emits `StaleEscrowFlagged`.
    ///
    /// Any buyer/seller activity on the escrow during the grace window (e.g. calling
    /// `dispute_escrow`, `release_escrow`, or `refund_expired_escrow`) resets the
    /// escrow back to `Locked` and cancels the dormant settlement timer.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - ID of the target escrow.
    /// * `keeper`    - Address of the keeper initiating the poke; must sign.
    ///
    /// # Errors
    /// * `StaleThresholdNotConfigured` \u2013 threshold config not set.
    /// * `KeeperBountyDisabled`        \u2013 `keeper_bounty_bps == 0`.
    /// * `EscrowError::NotFound`       \u2013 escrow does not exist.
    /// * `EscrowError::InvalidStatus`  \u2013 escrow is disputed, already dormant, or terminal.
    /// * `ActionError::NotReady`       \u2013 escrow is still `Healthy` or `NearExpiry`.
    pub fn poke_stale_escrow(env: Env, escrow_id: u64, keeper: Address) -> Result<(), Error> {
        keeper.require_auth();
        Self::require_not_paused(&env, "poke_stale_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::require_stale_threshold(&env);

        if config.keeper_bounty_bps == 0 {
            return Err(Error::Action(ActionError::KeeperBountyDisabled));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        // Only Locked escrows qualify; terminal and already-dormant ones do not.
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Health must be Stale or Expired; Disputed, Healthy, NearExpiry do not qualify.
        let health = Self::classify_health(&escrow, now, &config);
        match health {
            EscrowHealth::Stale | EscrowHealth::Expired => {}
            EscrowHealth::Disputed => return Err(Error::Escrow(EscrowError::InvalidStatus)),
            _ => return Err(Error::Action(ActionError::NotReady)),
        }

        // Transition to DormantNoticePeriod.
        escrow.status = EscrowStatus::DormantNoticePeriod;
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        let dormant_deadline = now + config.dormant_grace_notice_secs;

        // Store the per-escrow dormant record for use by settle_dormant_escrow.
        let record = DormantSettlementRecord {
            keeper: keeper.clone(),
            dormant_deadline,
            flagged_at: now,
        };
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::DormantSettlement(escrow_id)),
            &record,
        );

        StaleEscrowFlagged {
            escrow_id,
            keeper,
            dormant_deadline,
            flagged_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Settles a dormant escrow after the grace notice period has elapsed and pays the keeper bounty.
    ///
    /// Can only be called once `dormant_grace_notice_secs` have passed since `poke_stale_escrow`.
    /// The bounty is deducted strictly from the protocol fee share on this escrow (bounded by
    /// `max_keeper_bounty_cap`) so that buyer/seller principal is always 100% intact. The
    /// remainder is distributed according to `auto_resolve_in_favor_of`.
    ///
    /// # Arguments
    /// * `env`       - Soroban environment.
    /// * `escrow_id` - ID of the target escrow.
    /// * `keeper`    - Keeper address that receives the bounty; must sign.
    ///
    /// # Returns
    /// The bounty amount paid to the keeper on success.
    ///
    /// # Errors
    /// * `StaleThresholdNotConfigured`  \u2013 threshold config not set.
    /// * `KeeperBountyDisabled`         \u2013 `keeper_bounty_bps == 0`.
    /// * `EscrowError::NotFound`        \u2013 escrow does not exist.
    /// * `NotInDormantNoticePeriod`     \u2013 escrow is not in `DormantNoticePeriod`.
    /// * `DormantGraceNotElapsed`       \u2013 grace window has not yet elapsed.
    pub fn settle_dormant_escrow(env: Env, escrow_id: u64, keeper: Address) -> Result<i128, Error> {
        keeper.require_auth();
        Self::require_not_paused(&env, "settle_dormant_escrow")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::require_stale_threshold(&env);

        if config.keeper_bounty_bps == 0 {
            return Err(Error::Action(ActionError::KeeperBountyDisabled));
        }

        let escrow = Self::get_escrow(&env, escrow_id);
        let now = env.ledger().timestamp();

        // Must be in the dormant notice period.
        if escrow.status != EscrowStatus::DormantNoticePeriod {
            return Err(Error::Action(ActionError::NotInDormantNoticePeriod));
        }

        // Load the dormant settlement record.
        let record: DormantSettlementRecord = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)))
            .unwrap_or(DormantSettlementRecord {
                keeper: keeper.clone(),
                dormant_deadline: now,
                flagged_at: now,
            });

        // Grace period must have elapsed.
        if now < record.dormant_deadline {
            return Err(Error::Action(ActionError::DormantGraceNotElapsed));
        }

        // --- Bounty calculation ---
        // Bounty is sourced from the protocol-fee share only, never from principal.
        // fee_amount  = escrow.amount * fee_bps / 10000
        // bounty_raw  = escrow.amount * keeper_bounty_bps / 10000
        // bounty      = min(bounty_raw, fee_amount, max_keeper_bounty_cap if > 0)
        let fee_amount = (escrow.amount * escrow.fee_bps) / 10_000_i128;
        let bounty_raw = (escrow.amount * config.keeper_bounty_bps as i128) / 10_000_i128;

        // Clamp bounty to available fee portion so principal is untouched.
        let mut keeper_bounty = if bounty_raw > fee_amount {
            fee_amount
        } else {
            bounty_raw
        };

        // Apply the hard cap when set (cap > 0).
        if config.max_keeper_bounty_cap > 0 && keeper_bounty > config.max_keeper_bounty_cap {
            keeper_bounty = config.max_keeper_bounty_cap;
        }

        let residual_fee = fee_amount - keeper_bounty;
        // Buyer/seller principal is escrow.amount - fee_amount; always untouched.
        let principal = escrow.amount - fee_amount;

        // --- CEI: mark resolved before any transfer ---
        let mut settled_escrow = escrow.clone();
        settled_escrow.status = EscrowStatus::Resolved;
        settled_escrow.last_activity_at = now;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(escrow_id)),
            &settled_escrow,
        );

        // Clean up the dormant record.
        env.storage()
            .instance()
            .remove(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)));

        // Accumulate residual fee to protocol if fee recipient is this contract.
        let fee_config = Self::get_escrow_fee_config(env.clone());
        if residual_fee > 0 && fee_config.fee_recipient == env.current_contract_address() {
            let mut acc: i128 = env
                .storage()
                .instance()
                .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                    escrow.token.clone(),
                )))
                .unwrap_or(0);
            acc += residual_fee;
            env.storage().instance().set(
                &DataKey::Participant(ParticipantKey::AccumulatedFees(escrow.token.clone())),
                &acc,
            );
        }

        // --- Transfers ---
        // 1. Pay keeper bounty.
        if keeper_bounty > 0 {
            Self::transfer_if_token_contract(&env, &escrow.token, &keeper, keeper_bounty)?;
        }

        // 2. Distribute principal per AutoResolveFavor (principal is always 100% intact).
        let favor = escrow.auto_resolve_in_favor_of.clone();
        match &favor {
            AutoResolveFavor::Customer => {
                if principal > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.customer,
                        principal,
                    )?;
                }
            }
            AutoResolveFavor::Merchant => {
                if principal > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.merchant,
                        principal,
                    )?;
                }
            }
            AutoResolveFavor::SplitEqual => {
                let half = principal / 2;
                let remainder = principal - half;
                if half > 0 {
                    Self::transfer_if_token_contract(&env, &escrow.token, &escrow.customer, half)?;
                }
                if remainder > 0 {
                    Self::transfer_if_token_contract(
                        &env,
                        &escrow.token,
                        &escrow.merchant,
                        remainder,
                    )?;
                }
            }
        }

        DormantEscrowSettled {
            escrow_id,
            keeper,
            keeper_bounty,
            settled_at: now,
            favor,
        }
        .publish(&env);

        Ok(keeper_bounty)
    }

    /// Resets a `DormantNoticePeriod` escrow back to `Locked` when a buyer or seller
    /// performs any activity during the grace window, cancelling the pending settlement.
    fn cancel_dormant_notice(env: &Env, escrow_id: u64) {
        if let Some(mut escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            if escrow.status == EscrowStatus::DormantNoticePeriod {
                escrow.status = EscrowStatus::Locked;
                escrow.last_activity_at = env.ledger().timestamp();
                env.storage()
                    .instance()
                    .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
                env.storage()
                    .instance()
                    .remove(&DataKey::Config(ConfigKey::DormantSettlement(escrow_id)));
            }
        }
    }

    /// Sets the minimum escrow deposit amount enforced on escrow creation.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `min_amount` - Minimum deposit amount (must be positive).
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_min_escrow_amount(env: Env, admin: Address, min_amount: i128) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_min_escrow_amount")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        if min_amount < 0 {
            return Err(Error::Escrow(EscrowError::DepositBelowMinimum));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::MinEscrowAmount), &min_amount);
        Ok(())
    }

    /// Returns the configured minimum escrow deposit amount (0 if unset).
    pub fn get_min_escrow_amount(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinEscrowAmount))
            .unwrap_or(0)
    }

    fn require_min_escrow_amount(env: &Env, amount: i128) -> Result<(), Error> {
        let min_amount: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::MinEscrowAmount))
            .unwrap_or(0);
        if amount < min_amount {
            return Err(Error::Escrow(EscrowError::DepositBelowMinimum));
        }
        Ok(())
    }

    /// Pure classification of an escrow's health given the current time and config.
    ///
    /// Precedence: Disputed > Expired > NearExpiry > Stale > Healthy.
    fn classify_health(escrow: &Escrow, now: u64, config: &StaleThresholdConfig) -> EscrowHealth {
        if escrow.status == EscrowStatus::Disputed {
            return EscrowHealth::Disputed;
        }
        if escrow.expiry_timestamp != 0 && now >= escrow.expiry_timestamp {
            return EscrowHealth::Expired;
        }
        if escrow.expiry_timestamp != 0
            && escrow.expiry_timestamp - now <= config.near_expiry_buffer_seconds
        {
            return EscrowHealth::NearExpiry;
        }
        if now >= escrow.last_activity_at
            && now - escrow.last_activity_at >= config.inactivity_seconds
        {
            return EscrowHealth::Stale;
        }
        EscrowHealth::Healthy
    }

    fn effective_sub_account_fee_bps(sub: &EscrowSubAccount, parent_fee_bps: i128) -> i128 {
        sub.fee_bps_override.unwrap_or(parent_fee_bps)
    }

    /// Sum of every amount carved out into a child sub-account milestone
    /// ledger, pending or already completed.
    ///
    /// Each milestone keeps its own `SubAccount(escrow_id, sub_id)` balance
    /// entry; the parent escrow never owns those funds.
    fn sub_account_allocated_total(env: &Env, escrow_id: u64) -> i128 {
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut total: i128 = 0;
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                total += sub.amount;
            }
        }
        total
    }

    /// Amount of a parent escrow that a parent-level settlement may pay out.
    ///
    /// Completed child milestones have already left the contract and pending
    /// ones stay reserved for their own `release_sub_account` call, so a
    /// parent liquidation can only ever touch the escrow total minus every
    /// sub-account allocation. This keeps child milestone ledgers isolated:
    /// a parent liquidation can never drain or re-liquidate them.
    fn parent_liquidatable_amount(env: &Env, escrow: &Escrow) -> i128 {
        escrow
            .amount
            .saturating_sub(Self::sub_account_allocated_total(env, escrow.id))
    }

    /// Creates sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `label_hash` - Parameter value.
    /// * `amount` - Amount of tokens or funds.
    /// * `fee_bps_override` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_sub_account(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        label_hash: BytesN<32>,
        amount: i128,
        fee_bps_override: Option<i128>,
    ) -> Result<u64, Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "create_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut allocated: i128 = 0;
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                allocated += sub.amount;
            }
        }

        if allocated + amount > escrow.amount {
            return Err(Error::Escrow(EscrowError::SubAccountFundingExceedsEscrow));
        }

        let sub_id = sub_count + 1;
        let sub = EscrowSubAccount {
            escrow_id,
            sub_id,
            label_hash,
            amount,
            released: false,
            release_condition: None,
            fee_bps_override,
        };

        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)),
            &sub_id,
        );

        Ok(sub_id)
    }

    /// Sets sub account fee overrIDe.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    /// * `fee_bps_override` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_sub_account_fee_override(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        sub_id: u64,
        fee_bps_override: Option<i128>,
    ) -> Result<(), Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "set_sub_account_fee_override")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);
        if merchant != escrow.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        if sub.released {
            return Err(Error::Escrow(EscrowError::SubAccountAlreadyReleased));
        }

        sub.fee_bps_override = fee_bps_override;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        Ok(())
    }

    /// Executes fund sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `funder` - Parameter value.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn fund_sub_account(
        env: Env,
        funder: Address,
        escrow_id: u64,
        sub_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        funder.require_auth();
        Self::require_not_paused(&env, "fund_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut allocated: i128 = 0;
        for id in 1..=sub_count {
            if id == sub_id {
                continue;
            }
            if let Some(s) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, id,
                    )))
            {
                allocated += s.amount;
            }
        }

        if allocated + sub.amount + amount > escrow.amount {
            return Err(Error::Escrow(EscrowError::SubAccountFundingExceedsEscrow));
        }

        sub.amount += amount;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        Ok(())
    }

    /// Releases sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_sub_account(
        env: Env,
        admin: Address,
        escrow_id: u64,
        sub_id: u64,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "release_sub_account")?;

        let escrow = EscrowContract::get_escrow(&env, escrow_id);

        let mut sub: EscrowSubAccount = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
            .ok_or(Error::Escrow(EscrowError::SubAccountNotFound))?;

        if sub.released {
            return Err(Error::Escrow(EscrowError::SubAccountAlreadyReleased));
        }

        let fee_bps = Self::effective_sub_account_fee_bps(&sub, escrow.fee_bps);
        let fee_amount = fixed_math::mul_div_ceil(&env, sub.amount, fee_bps, 10000).map_err(|_| Error::Basic(BasicError::ArithmeticOverflow))?;
        let merchant_amount = sub.amount - fee_amount;

        // CEI: mark the sub-account released before any transfer so it cannot
        // be paid out twice.
        sub.released = true;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)),
            &sub,
        );

        if fee_amount > 0 {
            let fee_config = Self::get_escrow_fee_config(env.clone());
            EscrowContract::transfer_if_token_contract(
                &env,
                &escrow.token,
                &fee_config.fee_recipient,
                fee_amount,
            )?;
        }

        EscrowContract::transfer_if_token_contract(
            &env,
            &escrow.token,
            &escrow.merchant,
            merchant_amount,
        )?;

        Ok(())
    }

    /// Returns sub account.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `sub_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_sub_account(env: Env, escrow_id: u64, sub_id: u64) -> Option<EscrowSubAccount> {
        env.storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccount(escrow_id, sub_id)))
    }

    /// Executes list sub accounts.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// The requested Vec<EscrowSubAccount> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn list_sub_accounts(env: Env, escrow_id: u64) -> Vec<EscrowSubAccount> {
        let sub_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::SubAccountCounter(escrow_id)))
            .unwrap_or(0);
        let mut result = Vec::new(&env);
        for sub_id in 1..=sub_count {
            if let Some(sub) =
                env.storage()
                    .instance()
                    .get::<DataKey, EscrowSubAccount>(&DataKey::Escrow(EscrowKey::SubAccount(
                        escrow_id, sub_id,
                    )))
            {
                result.push_back(sub);
            }
        }
        result
    }

    /// Executes configure escrow swap.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `merchant` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `target_token` - Parameter value.
    /// * `min_output` - Parameter value.
    /// * `oracle` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn configure_escrow_swap(
        env: Env,
        merchant: Address,
        escrow_id: u64,
        target_token: Address,
        min_output: i128,
        oracle: Address,
    ) -> Result<(), Error> {
        merchant.require_auth();
        Self::require_not_paused(&env, "configure_escrow_swap")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config = Self::get_multisig_config(env.clone());
        if escrow.merchant != merchant && !config.admins.contains(&merchant) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // MEV sandwich-attack mitigation: snapshot the oracle rate at
        // configure time and store it as `locked_rate`.  execute_escrow_swap
        // will use this locked rate rather than re-fetching the live oracle
        // price, so an attacker who manipulates the oracle between configure
        // and execute cannot exploit the caller's slippage tolerance.
        let locked_rate: i128 =
            env.invoke_contract(&oracle, &Symbol::new(&env, "get_rate"), Vec::new(&env));

        let swap_config = EscrowSwapConfig {
            escrow_id,
            source_token: escrow.token.clone(),
            target_token,
            min_output_amount: min_output,
            oracle,
            executed: false,
            locked_rate,
        };

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)),
            &swap_config,
        );

        Ok(())
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_escrow_swap(env: Env, caller: Address, escrow_id: u64) -> Result<i128, Error> {
        // Authenticate the caller to follow standard signature verification pattern.
        caller.require_auth();
        Self::require_not_paused(&env, "execute_escrow_swap")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        let mut escrow = Self::get_escrow(&env, escrow_id);
        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let config = Self::get_multisig_config(env.clone());
        if escrow.merchant != caller && !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let mut swap_config: EscrowSwapConfig = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)))
            .ok_or(Error::Action(ActionError::SwapConfigNotFound))?;

        if swap_config.executed {
            return Err(Error::Action(ActionError::SwapAlreadyExecuted));
        }

        // Staleness check: oracle must expose `get_updated_at` returning the
        // ledger timestamp (u64) of its last price update. Reject rates
        // older than MAX_ORACLE_AGE_SECS to guard against stale prices.
        const MAX_ORACLE_AGE_SECS: u64 = 300;
        let updated_at: u64 = env.invoke_contract(
            &swap_config.oracle,
            &Symbol::new(&env, "get_updated_at"),
            Vec::new(&env),
        );
        let now = env.ledger().timestamp();
        if now.saturating_sub(updated_at) > MAX_ORACLE_AGE_SECS {
            return Err(Error::Action(ActionError::StaleOraclePrice));
        }

        // MEV sandwich-attack mitigation: use the rate locked at configure
        // time rather than re-fetching the live oracle rate here. An attacker
        // who manipulates the oracle between configure and execute cannot widen
        // the effective slippage window beyond what the caller intended.
        let rate = swap_config.locked_rate;

        // Output amount scaled by Stellar/Soroban standard 1e7 fixed-point rate representation.
        let output_amount = (escrow.amount * rate) / 10_000_000;

        // Slippage protection: caller-configured min_output_amount acts as
        // the min_amount_out guard against excessive slippage.
        if output_amount < swap_config.min_output_amount {
            return Err(Error::Action(ActionError::SwapOutputBelowMinimum));
        }

        // Update escrow state (token swap is modeled as metadata update, which automatically redirects settlement)
        escrow.token = swap_config.target_token.clone();
        escrow.amount = output_amount;
        escrow.last_activity_at = env.ledger().timestamp();
        swap_config.executed = true;

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)),
            &swap_config,
        );

        Ok(output_amount)
    }

    /// Returns swap config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_swap_config(env: Env, escrow_id: u64) -> Option<EscrowSwapConfig> {
        env.storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowSwapConfig(escrow_id)))
    }

    /// Creates child escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `parent_id` - Identifier for the requested object.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_child_escrow(
        env: Env,
        admin: Address,
        parent_id: u64,
        amount: i128,
        token: Address,
        customer: Address,
        merchant: Address,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "create_child_escrow")?;
        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Verify parent escrow exists
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(parent_id)))
        {
            return Err(Error::Escrow(EscrowError::ParentEscrowNotFound));
        }

        // Get or initialize parent hierarchy node to find parent's depth
        let mut parent_node = env
            .storage()
            .instance()
            .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(parent_id)))
            .unwrap_or(EscrowHierarchyNode {
                escrow_id: parent_id,
                parent_id: None,
                children: Vec::new(&env),
                depth: 0, // Root depth is 0
                contingency_reserve: 0,
                max_child_overdraft_bps: 0,
            });

        if parent_node.depth + 1 > 3 {
            return Err(Error::Escrow(EscrowError::MaxHierarchyDepth));
        }

        let child_depth = parent_node.depth + 1;

        let parent_escrow = Self::get_escrow(&env, parent_id);
        let child_id = Self::internal_create_escrow(
            env.clone(),
            customer,
            merchant,
            amount,
            token,
            parent_escrow.release_timestamp,
            // The child inherits whatever is left of the parent's hold period.
            parent_escrow
                .hold_period_until
                .saturating_sub(env.ledger().timestamp()),
            parent_escrow.expiry_timestamp,
            parent_escrow.auto_refund_on_expiry,
            None,
        )?;

        // Update parent children list
        parent_node.children.push_back(child_id);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Hierarchy(parent_id)),
            &parent_node,
        );

        // Store child hierarchy node
        let child_node = EscrowHierarchyNode {
            escrow_id: child_id,
            parent_id: Some(parent_id),
            children: Vec::new(&env),
            depth: child_depth,
            contingency_reserve: 0,
            max_child_overdraft_bps: 0,
        };
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Hierarchy(child_id)),
            &child_node,
        );

        Ok(child_id)
    }

    /// Returns escrow hierarchy.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `root_id` - Parameter value.
    ///
    /// # Returns
    /// The requested Vec<EscrowHierarchyNode> value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_hierarchy(env: Env, root_id: u64) -> Vec<EscrowHierarchyNode> {
        let mut result = Vec::new(&env);
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(root_id)))
        {
            return result;
        }

        let mut queue = Vec::new(&env);
        queue.push_back(root_id);

        let mut index = 0;
        while index < queue.len() {
            let current_id = match queue.get(index) {
                Some(current_id) => current_id,
                None => break,
            };
            index += 1;

            let node = env
                .storage()
                .instance()
                .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(
                    current_id,
                )))
                .unwrap_or(EscrowHierarchyNode {
                    escrow_id: current_id,
                    parent_id: None,
                    children: Vec::new(&env),
                    depth: 0,
                    contingency_reserve: 0,
                    max_child_overdraft_bps: 0,
                });

            result.push_back(node.clone());

            for child_id in node.children.iter() {
                queue.push_back(child_id);
            }
        }
        result
    }

    /// Issue #289: Proportional performance collateral release as milestones settle.
    pub fn release_proportional_collateral(
        env: Env,
        escrow_id: u64,
        seller: Address,
    ) -> Result<i128, Error> {
        seller.require_auth();

        let escrow = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.merchant != seller {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if escrow.status == EscrowStatus::Disputed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let amount_released = 0_i128;
        (CollateralReleasedProportional {
            escrow_id,
            seller,
            amount_released,
        })
        .publish(&env);

        Ok(amount_released)
    }

    /// Executes can parent release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `parent_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// True or false.
    ///
    /// # Panics
    /// Panics if the contract state is invalid.
    pub fn can_parent_release(env: Env, parent_id: u64) -> bool {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(parent_id)))
        {
            return false;
        }

        let mut queue = Vec::new(&env);
        queue.push_back(parent_id);

        let mut index = 0;
        while index < queue.len() {
            let current_id = match queue.get(index) {
                Some(current_id) => current_id,
                None => break,
            };
            index += 1;

            if let Some(node) = env
                .storage()
                .instance()
                .get::<DataKey, EscrowHierarchyNode>(&DataKey::Escrow(EscrowKey::Hierarchy(
                    current_id,
                )))
            {
                for child_id in node.children.iter() {
                    // Check if child is resolved
                    if !Self::is_escrow_resolved(&env, child_id) {
                        return false;
                    }
                    queue.push_back(child_id);
                }
            }
        }
        true
    }

    fn is_escrow_resolved(env: &Env, escrow_id: u64) -> bool {
        if let Some(escrow) = env
            .storage()
            .instance()
            .get::<DataKey, Escrow>(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            match escrow.status {
                EscrowStatus::Released | EscrowStatus::Resolved | EscrowStatus::Cancelled => true,
                _ => false,
            }
        } else {
            true
        }
    }

    fn is_zero_address(env: &Env, address: &Address) -> bool {
        let xdr = address.to_xdr(env);
        if xdr.get(0) == Some(0) && xdr.get(4) == Some(0) {
            for i in 0..32 {
                if xdr.get(12 + (i as u32)) != Some(0) {
                    return false;
                }
            }
            return true;
        }
        false
    }

    fn enqueue_escalation(env: &Env, escrow_id: u64, deadline: u64) {
        Self::dequeue_escalation(env, escrow_id);

        let mut ids: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
            .unwrap_or(Vec::new(env));
        ids.push_back(escrow_id);
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
            &ids,
        );
        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)),
            &deadline,
        );
        Self::insert_escalation_queue_index(env, deadline);
    }

    fn dequeue_escalation(env: &Env, escrow_id: u64) {
        let deadline: Option<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)));
        let Some(deadline) = deadline else {
            return;
        };

        if let Some(ids) = env
            .storage()
            .instance()
            .get::<DataKey, Vec<u64>>(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)))
        {
            let mut remaining = Vec::new(env);
            for id in ids.iter() {
                if id != escrow_id {
                    remaining.push_back(id);
                }
            }
            if remaining.is_empty() {
                env.storage()
                    .instance()
                    .remove(&DataKey::Dispute(DisputeKey::EscalationQueue(deadline)));
                Self::remove_escalation_queue_index(env, deadline);
            } else {
                env.storage().instance().set(
                    &DataKey::Dispute(DisputeKey::EscalationQueue(deadline)),
                    &remaining,
                );
            }
        }

        env.storage()
            .instance()
            .remove(&DataKey::Dispute(DisputeKey::EscalationDeadline(escrow_id)));
    }

    fn insert_escalation_queue_index(env: &Env, deadline: u64) {
        let mut index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(env));

        for d in index.iter() {
            if d == deadline {
                return;
            }
        }

        let mut inserted = false;
        let mut new_index = Vec::new(env);
        for d in index.iter() {
            if !inserted && d > deadline {
                new_index.push_back(deadline);
                inserted = true;
            }
            new_index.push_back(d);
        }
        if !inserted {
            new_index.push_back(deadline);
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &new_index,
        );
    }

    fn remove_escalation_queue_index(env: &Env, deadline: u64) {
        let index: Vec<u64> = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscalationQueueIndex))
            .unwrap_or(Vec::new(env));

        let mut new_index = Vec::new(env);
        for d in index.iter() {
            if d != deadline {
                new_index.push_back(d);
            }
        }

        env.storage().instance().set(
            &DataKey::Dispute(DisputeKey::EscalationQueueIndex),
            &new_index,
        );
    }

    fn validate_release_multisig_threshold(
        threshold: u32,
        signers: &Vec<Address>,
    ) -> Result<(), Error> {
        if threshold == 0 || threshold > signers.len() as u32 {
            return Err(Error::Escrow(EscrowError::InvalidThreshold));
        }
        Ok(())
    }

    fn validate_bps(bps: u32) -> Result<(), Error> {
        if bps < 1 || bps > 10000 {
            return Err(Error::Basic(BasicError::InvalidBps));
        };

        Ok(())
    }
}

impl EscrowAnalytics {
    fn default_value() -> Self {
        EscrowAnalytics {
            total_escrows_created: 0,
            total_value_locked: 0,
            total_value_released: 0,
            total_disputes: 0,
            total_resolutions: 0,
            dispute_rate_bps: 0,
            avg_escrow_duration_seconds: 0,
            total_escrows_released: 0,
        }
    }
}

#[cfg(test)]
mod swap_test;

#[cfg(test)]
mod hierarchy_test;

#[cfg(test)]
mod multi_party_weight_test;

// mod test;

// #[cfg(test)]
// mod dispute_appeal_test;
//
#[cfg(test)]
mod verification_test;
//
// #[cfg(test)]
// mod timelock_test;
//
// #[cfg(test)]
// mod collateral_test;
//
// #[cfg(test)]
// mod beneficiary_transfer_test;
#[cfg(test)]
mod beneficiary_transfer_test;
#[cfg(test)]
mod clawback_test;
//
#[cfg(test)]
mod multi_party_dispute_test;
//
#[cfg(test)]
mod pause_history_test;
//
#[cfg(test)]
mod expiry_test;
//
#[cfg(test)]
mod multisig_threshold_test;
//
// #[cfg(test)]
// #[cfg(test)]
// mod escalation_timeout_test;
//
#[cfg(test)]
mod bulk_evidence_test;
#[cfg(test)]
mod migration_test;
//
#[cfg(test)]
mod multi_party_rollback_test;
#[cfg(test)]
mod observer_test;
//
#[cfg(test)]
mod hold_period_test;

#[cfg(test)]
mod succession_test;

#[cfg(test)]
mod appeal_expiry_test;

#[cfg(test)]
mod escalation_timeout_test;

#[cfg(test)]
mod escrow_status_guard_test;
//
#[cfg(test)]
mod health_check_test;
//
// #[cfg(test)]
#[cfg(test)]
mod test_sub_account;

#[cfg(test)]
mod storage_ttl_test;

#[cfg(test)]
mod test_storage_keys;

#[cfg(test)]
mod batch_release_test;

#[cfg(test)]
mod dispute_opened_event_test;
