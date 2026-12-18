// This contract uses a multi-level enum structure for DataKey and Error to stay within
// Soroban's 50-variant XDR limit. Each sub-enum must have <= 50 variants.
#![no_std]

#[cfg(test)]
extern crate std;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    xdr::ToXdr, Address, Bytes, BytesN, Env, FromVal, IntoVal, String, Symbol, TryFromVal, Val,
    Vec,
};

mod collateral_health;
pub use collateral_health::*;
pub use gridpay_common::reentrancy;
mod retainer;
mod tender_deposit;
#[cfg(test)]
mod tender_deposit_test;
pub use tender_deposit::{TenderAuction, TenderBid, TenderStatus};
#[cfg(test)]
mod retainer_test;
pub use retainer::{RetainerDrawn, RetainerEscrow};
pub mod storage;
use storage::StorageTier;
pub use gridpay_common::fixed_math;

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
    /// Tender auction terms are invalid (deadlines, deposit, bid amount).
    InvalidTenderTerms = 239,
    /// The tender commit/reveal/finalize phase is not open for this call.
    TenderPhaseClosed = 240,
    /// The tender auction already has the maximum number of bidders.
    TenderBidderCapReached = 241,
    /// The bidder already submitted a sealed bid in this auction.
    DuplicateTenderBid = 242,
    /// No bid exists for this bidder in the auction.
    TenderBidNotFound = 243,
    /// The named winner does not hold the highest revealed bid.
    InvalidTenderWinner = 244,
    /// Tender auction ID not found in storage.
    TenderAuctionNotFound = 245,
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
            if code >= 200 && code <= 236 {
            if code >= 200 && code <= 238 {
                return Ok(Error::Escrow(unsafe { core::mem::transmute(code) }));
            }
            if code >= 100 && code <= 117 {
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
pub(crate) struct LegacyLiquidationConfig {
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

pub(crate) fn sum_approved_weight(env: &Env, escrow_id: u64, participants: &Vec<Participant>) -> u32 {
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

pub(crate) const INITIAL_SCHEMA_VERSION: u32 = 1;
pub(crate) const MIGRATION_TARGET_SCHEMA_VERSION: u32 = 2;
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
pub(crate) const MIN_CLAWBACK_DELAY: u64 = 86_400;
/// Default seasoning window applied to a beneficiary after a transfer (24 h).
/// During this window the escrow remains subject to ClawbackCode::FraudulentOrigin.
pub(crate) const DEFAULT_BENEFICIARY_SEASONING_SECS: u64 = 86_400;
/// Length of the dispute appeal window in seconds (72 hours). An appeal is
/// accepted only while `now < dispute_started_at + APPEAL_WINDOW_SECONDS`, so
/// the boundary is deterministic rather than depending on `<` vs `≤` drift.
pub(crate) const APPEAL_WINDOW_SECONDS: u64 = 259_200;
/// Most ids `batch_bump_critical` accepts per call.
pub const MAX_TTL_BUMP_BATCH: u32 = 50;

/// Maximum voting weight any single participant may hold in a multi-party
/// escrow (in basis points, out of 10,000).  Capping at 3,334 bps (≈33.34%)
/// ensures no single party can unilaterally reach a standard 2/3 quorum
/// threshold, protecting community grid-node participants from being
/// overridden by a single large depositor (whale).
pub(crate) const MAX_PARTICIPANT_WEIGHT_BPS: u32 = 3_334;

/// Maximum number of pause-history entries retained in the ring buffer.
pub(crate) const PAUSE_HISTORY_LIMIT: u64 = 100;

#[contract]
pub struct EscrowContract;

mod impl_part_1;
mod impl_part_2;
mod impl_part_3;
mod impl_part_4;
mod impl_part_5;
mod impl_part_6;
mod impl_part_7;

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
