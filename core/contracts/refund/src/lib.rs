#![no_std]
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, Address, Bytes,
    BytesN, Env, FromVal, IntoVal, Map, String, Symbol, TryFromVal, Val, Vec,
};

pub use gridpay_common::reentrancy;
mod buyer_protection;
mod cooldown_registry;
#[cfg(test)]
mod test_cooldown_and_jurisdiction;
pub use cooldown_registry::{ArbitratorCooldown, JurisdictionRefundFloor};
pub use buyer_protection::{BuyerProtectionConfig, BuyerProtectionPaid};
mod rma;
pub use rma::RmaRequirement;
pub mod storage;
pub use gridpay_common::fixed_math;

#[cfg(test)]
extern crate std;

#[cfg(test)]
std::thread_local! {
    static TEST_TRIPPED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    static TEST_TRIP_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    static TEST_RESETS_AT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
}

// Issue #138 workaround: Using tuple-based storage keys with Symbol
// to avoid LengthExceedsMax error from large #[contracttype] enums
pub type StorageKey = (Symbol, Option<Address>, Option<u64>, Option<u32>);

/// Issue #71: share of a deducted refund fee that is attributed to Stellar
/// network resource costs (rent + inclusion fees) rather than to payment-gateway
/// processing, in basis points of the *total* fee.
///
/// 25% keeps the default split deterministic for `calculate_net_refund`, which
/// deliberately takes only `(gross_amount, fee_bps)` so the math is a pure
/// function that can be verified off-chain. A deployment can override the split
/// per merchant through `set_refund_fee_config`.
pub const DEFAULT_NETWORK_FEE_SHARE_BPS: u32 = 2_500;

/// Construct a tuple-based storage key from its components.
///
/// Uses `Symbol::new` with `Env::default()` to create the prefix symbol.
///
/// # Arguments
/// * `prefix` - A string prefix for the storage key.
/// * `addr` - An optional address component.
/// * `id` - An optional numeric ID component.
/// * `sub_id` - An optional sub-ID component.
///
/// # Returns
/// A `StorageKey` tuple suitable for use in contract storage.
pub fn make_key(
    prefix: &str,
    addr: Option<Address>,
    id: Option<u64>,
    sub_id: Option<u32>,
) -> StorageKey {
    (Symbol::new(&Env::default(), prefix), addr, id, sub_id)
}

// Legacy DataKey - split into functional groups to avoid LengthExceedsMax
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum DataKey {
    RefundRma(u64),
    RmaAttestation(u64),
    RmaQuotaPeriod(u64),
    MerchantQuotaResetCount(Address),
    BuyerProtectionConfig,
    BuyerProtectionBalance(Address),
    MerchantProtectionDebt(Address, Address),
    ProtectionDebtCount(Address),
    GuaranteePayout(u64),
    SupremeSourceStatus(u64),
    Admin,
    Refund(u64),
    RefundCounter,
    RefundsByStatus(RefundStatus, u64),
    RefundStatusCount(RefundStatus),
    RefundStatusIndex(u64),
    MerchantRefunds(Address, u64),
    MerchantRefundQuota(Address),
    MerchantRefundCount(Address),
    CustomerRefunds(Address, u64),
    CustomerRefundCount(Address),
    // Issue: bound unbounded per-customer history growth by archiving old entries
    CustomerRefundHistoryStart(Address),
    CustomerRefundsArchive(Address, u64),
    PaymentRefunds(u64, u64),
    PaymentRefundCount(u64),
    PoolToken(u64),
    DefaultRefundPolicy,
    RefundPolicy(Address),
    // Policy versioning (#134) lives in `PolicyKey::RefundPolicyVersion{,Count}`.
    // Issue #86: these variants used to be duplicated here as well. Because a
    // `#[contracttype]` key serializes to `Vec[Symbol(variant_name), fields..]`
    // — the *name*, not the enum's position — the duplicate spelling produced
    // byte-identical storage keys, silently aliasing the two namespaces. The
    // duplicates were removed; `PolicyKey` is now the single owner and the
    // on-chain encoding is unchanged, so no migration is required.
    RefundPolicyTemplate(u64),
    RefundPolicyTemplateCount,
    // Payment contract address (#143)
    PaymentContractAddress,
    BatchRefundLimit,
    RefundAnalyticsKey,
    // Rate limiting
    CustomerRefundRateLimit(Address),
    GlobalRefundRateLimit,
    // Admin override audit log
    AdminOverrideHistory(u64),
    AdminOverrideHistoryCount,
    // Payment refund caps
    PaymentRefundCap(u64),
    PaymentRefundUsage(u64),
    AutoApproveBelowCeiling,
    // Issue #370: Customer-tier-based refund caps
    CustomerTier(Address),
    CustomerTierPolicy(Address, u32),
    StrictTierPolicy(Address),
    AppealWindowSeconds,
    // Issue #389: two-step admin rotation
    PendingAdmin,
    PendingAdminProposedAt,
    // Issue #61: VIP tier policy verification for instant refund approval
    VipTierPolicy(Address, u32),
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum ArbitrationKey {
    ArbitrationCase(u64),
    ArbitrationCounter,
    /// Legacy (schema < 3): every arbitrator in one instance `Vec`.
    ArbitratorList,
    ArbitratorsVoted(u64),
    ArbitratorVote(u64, Address),
    ArbitrationFeeConfig,
    AccumulatedTreasuryFees,
    ArbitrationStakeConfig,
    ArbitrationStake(u64),
    /// Persistent (instance before schema 3): one per registered arbitrator.
    ArbitratorReputation(Address),
    ArbitratorScoreIndex(i128, u64),
    ArbitratorScoreCount,
    ArbitrationTimeoutConfig,
    // Issue #194: Tiered arbitration
    SeniorArbitratorList,
    ArbitrationTierConfig,
    CaseEscalated(u64),
    // Uniqueness guard: maps refund_id -> case_id so the same refund
    // cannot be escalated into multiple parallel arbitration cases.
    CaseByRefund(u64),
    /// Persistent shard `i` of the arbitrator registry (schema 3+).
    ArbitratorShard(u32),
    /// Instance: number of registered arbitrators (schema 3+).
    ArbitratorCount,
    /// Persistent shard `i` of the senior arbitrator list (schema 3+).
    SeniorArbitratorShard(u32),
    /// Instance: number of senior arbitrators (schema 3+).
    SeniorArbitratorCount,
    // Time-decay settings for inactive arbitrators' reputation scores
    ReputationDecayConfig,
    // Participation stake deposited by an arbitrator (slashable by admin)
    ArbitratorStake(Address),
    // Issue #221: Selected juror panel for a case
    ArbitrationPanel(u64),
    // Issue #221: Recusal records (case_id, arbitrator) → true
    RecusalRecord(u64, Address),
}

// Protocol-level fee configuration and accounting.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum ConfigKey {
    // Protocol maintenance fee (bps) deducted from arbitration awards
    ArbitrationProtocolFeeBps,
    // Protocol fees collected and held by the contract, per token
    AccumulatedFees(Address),
    // Marks a refund whose approval was awarded by arbitration
    ArbitrationAward(u64),
    // Seconds a payment is locked from new refund requests after a denial
    PaymentRejectionCooldown,
}

// Per-payment refund accounting.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum PaymentKey {
    // Sum of all non-rejected refunds (pending, approved and processed)
    // against a payment; must never exceed the payment amount.
    AccumulatedRefunds(u64),
    // Timestamp of the payment's most recent refund denial (cooldown anchor)
    LastRejectedAttempt(u64),
}

// Default cooldown after a refund denial before the same payment can be
// refunded again: 24 hours.
pub const DEFAULT_PAYMENT_REJECTION_COOLDOWN_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum PolicyKey {
    // Sole owner of the versioned-policy namespace (issue #86). `DataKey` must
    // never spell these variant names again — see the note on `DataKey`.
    RefundPolicyVersion(Address, u32),
    RefundPolicyVersionCount(Address),
    AutoRefundTrigger(u64),
    AutoRefundTriggerCounter,
}

// Restored: these definitions were lost when two PRs both created
// src/storage.rs and the merge kept only the TTL-helper version.
// Maximum number of a customer's refund references kept in "hot" instance
// storage. Older entries are moved to persistent storage (archived) so a
// customer's history can grow indefinitely without bloating the instance
// storage footprint read/written on every contract invocation.
pub(crate) const CUSTOMER_HISTORY_HOT_CAP: u64 = 50;

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum SystemKey {
    PauseStateKey,
    PauseHistoryEntry(u64),
    PauseHistoryCount,
    CircuitBreakerConfigKey,
    CircuitBreakerStateKey,
    WindowStart,
    WindowRefundVolume,
    WindowPaymentVolume,
    FraudSignal(Address),
    FraudConfig,
    FlaggedAddressesIndex,
    // Ordered list of flagged addresses: FlaggedAddress(n) -> Address, paired
    // with the FlaggedAddressesIndex counter so get_flagged_addresses can
    // enumerate every entry without iterating over all storage keys.
    FlaggedAddress(u64),
    RefundRejectedAt(u64),
    Appeal(u64),
    AppealCounter,
    AppealByRefund(u64),
    AppealByCustomer(Address, u64),
    AppealByCustomerCount(Address),
    // Notification hooks
    NotificationHook(u64),
    NotificationHookCounter,
    HooksByEvent(RefundEventType, u64),
    HooksByEventCount(RefundEventType),
    SubscriberHooks(Address, u64),
    SubscriberHookCount(Address),
    // Platform fee deduction on refund processing
    RefundFeeConfig,
    AccumulatedRefundFees,
    // Per-customer refund cooldown
    CustomerRefundCooldown(Address),
    RefundCooldownConfig,
    SchemaVersion,
    // Issue #382: cached reason-code analytics for a given [window_start, window_end]
    // ledger-timestamp range, so repeated queries over the same window don't
    // re-scan the full refund history.
    AnalyticsCache(u64, u64),
    // Tracks the distinct (window_start, window_end) pairs cached above, so a newly
    // processed refund can invalidate only the windows it actually falls within.
    AnalyticsCacheWindows,
    // Issue #3: escrow lock guard.  Maps payment_id -> escrow_id when funds
    // are still held in a settlement tranche or cross-contract escrow that
    // must unlock before the refund payout can proceed.
    PaymentEscrowLock(u64),
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum EvidenceKey {
    /// The latest item submitted by a party for a refund.
    Evidence(u64, Address),
    /// Item `i` of a refund's evidence transcript, in submission order.
    EvidenceIndex(u64, u64),
    EvidenceCount(u64),
    /// Rolling hash over the whole transcript.
    ChainHead(u64),
    /// The merchant's rebuttal deadline (set by the first InitialClaim).
    RebuttalDeadline(u64),
    /// Whether the merchant has submitted a rebuttal.
    RebuttalSubmitted(u64),
    /// Whether the merchant waived the rest of its rebuttal window.
    RebuttalWaived(u64),
    /// Rebuttal window and anti-sniping extension.
    Config,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum VoucherKey {
    Voucher(u64),
    VoucherCounter,
    CustomerVoucher(Address, u64),
    CustomerVoucherCount(Address),
    RefundVoucherIssued(u64),
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum TokenKey {
    /// Persistent (schema 3+; instance before): one entry per token.
    SupportedToken(Address),
    /// Instance: number of registered tokens.
    TokenCount,
    /// Persistent (schema 3+; instance before): the token at index `i`.
    TokenByIndex(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum RefundStatus {
    Requested,
    Approved,
    Rejected,
    Processed,
    ProcessedViaGuarantee,
    PendingAppeal,
    // Issue #64: distinct terminal state for a refund whose denial was
    // confirmed on appeal (the appeal was "upheld" in favor of the
    // merchant), as opposed to `Rejected`, which is the initial merchant
    // denial before any appeal has been decided.
    PermanentlyDenied,
    /// Issue #294: Escalated to orchestrator supreme governance council
    EscalatedToSupremeCouncil,
}

// Issue #397: canonical reason codes, enforced by the type system on Refund and
// on request_refund()'s signature, so get_reason_code_analytics() never sees a
// free-form/inconsistent string for this field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[contracttype]
pub enum RefundReasonCode {
    ProductDefect,
    NonDelivery,
    DuplicateCharge,
    Unauthorized,
    CustomerRequest,
    Other,
}

/// Refund activity for one reason code in one 30-day epoch, for a merchant or
/// platform-wide. `count` is refunds requested in the epoch; `approved_count`
/// and `total_amount` are those of them that were paid out (attributed to
/// the epoch the refund was requested in, so `approved_count <= count`).
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EpochReasonCodeStats {
    pub epoch_id: u32,
    pub reason_code: RefundReasonCode,
    pub count: u64,
    pub total_amount: i128,
    pub approved_count: u64,
}

// Issue #138 (recurred): the flat `Error` enum grew past Soroban's 50-variant
// XDR spec limit (`VecM<ScSpecUdtErrorEnumCaseV0, 50>`), which makes the
// `#[contracterror]` macro panic with `LengthExceedsMax` at compile time.
// Split into two `#[contracterror]` enums (each <= 50 variants), wrapped by a
// single `Error` type so every existing `Result<_, Error>` signature and `?`
// call site is unaffected. Mirrors the same pattern already used for
// `Error`/`BasicError`/`EscrowError`/`ActionError` in contracts/escrow/src/lib.rs.
/// Core refund request validation, policy inheritance, and execution errors.
#[contracterror]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CoreError {
    /// Refund amount is zero or negative. Resolution: supply refund amount greater than zero.
    InvalidAmount = 1,
    /// Refund request ID not found in storage. Resolution: verify refund request ID.
    RefundNotFound = 2,
    /// Caller is not authorized for this refund operation. Resolution: invoke with merchant, buyer, or admin signature.
    Unauthorized = 3,
    /// Referenced payment ID does not exist or is malformed. Resolution: verify payment ID against payment contract.
    InvalidPaymentId = 4,
    /// Refund request is in an invalid status for this operation. Resolution: check current refund status before acting.
    InvalidStatus = 7,
    /// Refund request has already been processed or resolved. Resolution: no-op; refund already completed.
    AlreadyProcessed = 8,
    /// Requested refund exceeds total original payment amount. Resolution: request amount <= original payment.
    RefundExceedsPayment = 9,
    /// Cumulative refunds for this payment exceed total payment amount. Resolution: ensure total refunds <= payment.
    TotalRefundsExceedPayment = 10,
    /// Time allowed for requesting a refund has elapsed. Resolution: file dispute or appeal if within appeal window.
    RefundWindowExpired = 11,
    /// Refund amount exceeds the maximum allowed by merchant policy. Resolution: adjust refund under policy cap.
    RefundExceedsPolicy = 12,
    /// Refund policy configuration not found for merchant. Resolution: register policy via set_merchant_policy().
    PolicyNotFound = 13,
    /// Merchant refund policy is currently deactivated. Resolution: activate policy before processing requests.
    PolicyInactive = 14,
    /// Required arbitrator quorum threshold not reached. Resolution: gather additional arbitrator votes.
    QuorumNotReached = 15,
    /// Caller is not a registered dispute arbitrator. Resolution: invoke using authorized arbitrator address.
    NotArbitrator = 16,
    /// Refund contract is currently paused by admin. Resolution: wait for admin to resume contract operations.
    ContractPaused = 17,
    /// Specific refund entry point is currently paused. Resolution: wait for function to be unpaused.
    FunctionPaused = 18,
    /// Dispute response timeout has not passed yet. Resolution: wait until timeout deadline expires before escalating.
    CaseNotTimedOut = 19,
    /// Batch refund array size exceeds maximum permitted items. Resolution: submit batch with fewer items.
    BatchRefundTooLarge = 20,
    /// Circular dependency detected in refund policy inheritance chain. Resolution: fix parent policy references.
    CircularInheritance = 21,
    /// Policy inheritance chain exceeds maximum nesting depth. Resolution: flatten policy inheritance hierarchy.
    MaxInheritanceDepth = 22,
    /// Cannot appeal a refund request that was not rejected. Resolution: appeals only valid for rejected requests.
    RefundNotRejected = 23,
    /// Appeal submission window has expired. Resolution: appeals must be filed within appeal_window_seconds.
    AppealWindowExpired = 24,
    /// An appeal has already been filed for this refund request. Resolution: cannot file multiple appeals on one request.
    AppealAlreadyFiled = 25,
    /// Rate limit reached for refund requests. Resolution: wait until rate limit period resets before submitting.
    RefundRateLimitExceeded = 26,
    /// Linked payment contract address is unconfigured. Resolution: set payment contract address via admin entry point.
    PaymentContractNotSet = 27,
    /// Caller does not own the payment being refunded. Resolution: invoke using payment payer or merchant address.
    PaymentOwnershipMismatch = 28,
    /// Circuit breaker tripped due to excessive refund volume. Resolution: review alerts and reset circuit breaker.
    CircuitBreakerTripped = 29,
    /// Protocol fee basis points configuration is invalid. Resolution: provide fee bps between 0 and 10,000.
    InvalidFeeConfig = 30,
    /// Treasury fees collected are insufficient for requested operation. Resolution: ensure adequate accumulated fees.
    InsufficientTreasuryFees = 31,
    /// Automated approval threshold exceeds protocol ceiling. Resolution: lower auto-approve threshold below ceiling.
    AutoApproveThresholdExceedsCeiling = 32,
    /// Mandatory cooldown period between customer refunds is active. Resolution: wait until cooldown period elapses.
    RefundCooldownActive = 33,
    /// Refund payout is blocked because the underlying escrow has not yet been
    /// released.  Resolution: call release_escrow_lock once the upstream
    /// settlement tranche unlocks, then retry process_refund.
    EscrowStillLocked = 34,
}

/// Extended refund features: hooks, vouchers, eligibility, fraud detection, and admin rotation.
#[contracterror]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExtError {
    /// Arbitrator address not found in registered arbitrator list. Resolution: register arbitrator before assigning cases.
    ArbitratorNotFound = 34,
    /// Minimum score threshold for automated risk assessment is invalid. Resolution: specify threshold within 0-100.
    InvalidScoreThreshold = 35,
    /// Automated refund rule trigger not found. Resolution: configure auto-refund rule before triggering.
    AutoRefundTriggerNotFound = 36,
    /// An identical automated refund trigger is already registered. Resolution: cannot register duplicate trigger.
    DuplicateAutoRefundTrigger = 37,
    /// Address is flagged on fraud detection watchlist. Resolution: address blocked pending fraud clearance.
    AddressFlaggedForFraud = 38,
    /// Fraud signal record for transaction not found. Resolution: register fraud signal before evaluation.
    FraudSignalNotFound = 40,
    /// Notification hook subscriber not found. Resolution: subscribe hook before triggering events.
    HookNotFound = 41,
    /// Maximum number of hooks registered for this event reached. Resolution: remove unused hooks before adding new.
    MaxHooksPerEventReached = 42,
    /// Caller does not own the registered notification hook. Resolution: only hook owner can manage hook.
    HookNotOwnedBySubscriber = 43,
    /// Hook callback contract address is invalid. Resolution: provide valid contract address for notification hook.
    InvalidHookAddress = 51,
    /// Customer account is blocked from receiving refunds. Resolution: resolve customer block via merchant support.
    CustomerBlockedFromRefund = 44,
    /// Customer eligibility entry not found in whitelist. Resolution: register customer eligibility record.
    EligibilityEntryNotFound = 45,
    /// Refund template identifier not found in registry. Resolution: create template via create_template() first.
    TemplateNotFound = 46,
    /// Refund template is currently deactivated. Resolution: activate template before instantiation.
    TemplateInactive = 47,
    /// Total count of refunds for this payment reached configured cap. Resolution: cannot issue further refunds.
    RefundCountCapExceeded = 48,
    /// Total refund amount for this payment reached configured cap. Resolution: cannot exceed payment refund ceiling.
    RefundAmountCapExceeded = 49,
    /// Refund token is not supported by contract asset registry. Resolution: refund in original payment token.
    UnsupportedRefundToken = 50,
    /// Store credit or refund voucher ID not found. Resolution: verify voucher ID before redeeming.
    VoucherNotFound = 52,
    /// Store credit voucher has expired past its validity timestamp. Resolution: cannot redeem expired voucher.
    VoucherExpired = 53,
    /// Store credit voucher has already been redeemed. Resolution: cannot redeem voucher more than once.
    VoucherAlreadyRedeemed = 54,
    /// Evidence for this dispute has already been submitted by party. Resolution: evidence submission is final.
    EvidenceAlreadySubmitted = 55,
    /// Dispute case has already been escalated to senior arbitration. Resolution: await senior arbitrator ruling.
    CaseAlreadyEscalated = 56,
    /// Tier-specific refund policy not found for customer tier. Resolution: configure tier policy before evaluation.
    TierPolicyNotFound = 57,
    /// Storage schema is already at or above target version. Resolution: specify newer version for migration.
    SchemaAlreadyAtTarget = 58,
    /// No pending administrator address in two-step rotation process. Resolution: initiate nomination via nominate_admin().
    NoPendingAdmin = 59,
    /// Caller is not the nominated pending administrator. Resolution: accept_admin() must be called by nominee.
    NotPendingAdmin = 60,
    // Issue #88: a data migration step failed, so the schema version must not
    // be bumped (the whole transaction is reverted).
    SchemaMigrationFailed = 61,
    // The variants below were each added as code 61 by separate PRs and lost
    // in the merges that kept SchemaMigrationFailed; renumbered 62-67.
    // Issue #70: cross-contract payment-state verification errors
    PaymentContractCallFailed = 62,
    PaymentNotCompleted = 63,
    PaymentContractUnavailable = 64,
    // Merchant standing: suspended/sanctioned merchants cannot issue refunds
    MerchantNotEligible = 65,
    // A payment may have at most one active (unresolved) refund at a time
    ActiveRefundExists = 66,
    // Reputation decay config out of range
    InvalidReputationDecayConfig = 67,
    /// Cumulative refunds for a payment would exceed the payment amount. Resolution: request at most the remaining refundable amount.
    RefundCapExceeded = 68,
    // Merchant refund quota would be exceeded by an approval
    MerchantQuotaExceeded = 69,
    // Auto-refund trigger has more conditions (or nesting) than allowed
    TooManyTriggerConditions = 70,
    // Slash amount exceeds the arbitrator's deposited stake
    InsufficientArbitratorStake = 71,
    /// The admin rotation delay has not elapsed.
    AdminRotationDelayNotElapsed = 72,
    RmaDeliveryPending = 73,
    ReentrantCallDetected = 74,
    BuyerProtectionUnavailable = 75,
    RefundStillFunded = 76,
    RefundInsolvent = 77,
    InvalidMigrationBatch = 78,
    MigrationInProgress = 79,
    DuplicateBatchEntry = 80,
    InsufficientBatchLiquidity = 81,
    PartialRefundNotAllowed = 82,
    RestockingFeeTooHigh = 83,
    EvidenceOutOfOrder = 84,
}

/// Panel-selection, evidence-window and cooldown/jurisdiction errors.
/// A third sub-enum keeps every `#[contracterror]` enum within Soroban's
/// 50-variant XDR limit.
#[contracterror]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FeatureError {
    InvalidPanelSize = 100,
    PanelAlreadySelected = 101,
    PanelNotSelected = 102,
    AlreadyRecused = 103,
    EvidenceLimitExceeded = 104,
    EvidenceWindowClosed = 105,
    RebuttalWindowOpen = 106,
    /// Arbitrator is inside a repeat-pair cooldown for one of the parties.
    ArbitratorOnCooldown = 107,
    /// Country code is not ISO-3166-1 alpha-2 uppercase.
    InvalidCountryCode = 108,
    /// Policy or floor configuration undercuts a statutory jurisdiction floor.
    JurisdictionFloorViolation = 109,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Core(CoreError),
    Ext(ExtError),
    Feature(FeatureError),
}

impl Error {
    pub fn to_u32(&self) -> u32 {
        match self {
            Error::Core(e) => *e as u32,
            Error::Ext(e) => *e as u32,
            Error::Feature(e) => *e as u32,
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
        if let Ok(e) = CoreError::try_from(error) {
            return Ok(Error::Core(e));
        }
        if let Ok(e) = ExtError::try_from(error) {
            return Ok(Error::Ext(e));
        }
        if let Ok(e) = FeatureError::try_from(error) {
            return Ok(Error::Feature(e));
        }
        Err(error)
    }
}

impl TryFrom<&soroban_sdk::Error> for Error {
    type Error = soroban_sdk::Error;
    fn try_from(error: &soroban_sdk::Error) -> Result<Self, Self::Error> {
        <Self as TryFrom<soroban_sdk::Error>>::try_from(*error)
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

/// Issue #72: dashboard-facing lifecycle events.
///
/// Every event carries the `customer`, `merchant`, `refund_id` and the
/// canonical `reason_code` so customer and merchant dashboards can render
/// refund requests, approvals, denials and appeals in real time without
/// re-reading contract state.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundRequestedEvent {
    pub refund_id: u64,
    pub payment_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub reason_code: RefundReasonCode,
    pub requested_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundProcessed {
    pub refund_id: u64,
    pub processed_by: Address,
    pub customer: Address,
    /// Gross refund amount, i.e. the amount originally requested and approved.
    pub amount: i128,
    /// Issue #71: `amount - total_fee`, the amount actually transferred to the
    /// customer. Equal to `amount` when no fee configuration is active.
    pub net_amount: i128,
    /// Issue #71: `processing_fee + network_fee`.
    pub total_fee: i128,
    /// Issue #71: portion of `total_fee` attributed to gateway processing.
    pub processing_fee: i128,
    /// Issue #71: portion of `total_fee` attributed to network resource costs.
    pub network_fee: i128,
    /// Issue #71: rate the fee was computed at, in basis points.
    pub fee_bps: u32,
    pub token: Address,
    pub processed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoRefundTriggered {
    pub trigger_id: u64,
    pub payment_id: u64,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TriggerRegistered {
    pub trigger_id: u64,
    pub payment_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundApprovedEvent {
    pub refund_id: u64,
    pub payment_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub reason_code: RefundReasonCode,
    pub approved_by: Address,
    pub approved_at: u64,
}

/// Issue #3: Emitted when a refund is approved but the underlying funds are
/// still locked in a settlement tranche / cross-contract escrow.  The customer
/// payout is deferred until `release_escrow_lock` is called by an admin.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowUnlockPending {
    pub refund_id: u64,
    pub payment_id: u64,
    pub escrow_id: u64,
    pub customer: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundDeniedEvent {
    pub refund_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub reason_code: RefundReasonCode,
    pub rejected_by: Address,
    pub rejected_at: u64,
    pub rejection_reason: String,
}

/// Emitted when a denied/appealed refund is escalated to the orchestrator's
/// supreme council (#294). (Event names are limited to 32 characters.)
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SupremeEscalationEvent {
    pub refund_id: u64,
    pub appellant: Address,
    pub amount: i128,
    pub escalated_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealFiledEvent {
    pub appeal_id: u64,
    pub refund_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub appellant: Address,
    pub reason_code: RefundReasonCode,
    pub filed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppealResolved {
    pub appeal_id: u64,
    pub upheld: bool,
    pub resolved_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundEscalatedToArbitration {
    pub refund_id: u64,
    pub case_id: u64,
    pub fee_pool: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationVoteCast {
    pub case_id: u64,
    pub arbitrator: Address,
    pub vote_for_refund: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationCaseDecided {
    pub case_id: u64,
    pub approved: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationTimedOut {
    pub case_id: u64,
    pub default_outcome: bool,
    pub triggered_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationFeesDistributed {
    pub case_id: u64,
    pub per_arbitrator: i128,
    pub treasury_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StakeDeposited {
    pub case_id: u64,
    pub staker: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StakeReturned {
    pub case_id: u64,
    pub winner: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorStakeDeposited {
    pub arbitrator: Address,
    pub amount: i128,
    pub total_stake: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorStakeSlashed {
    pub arbitrator: Address,
    pub amount: i128,
    pub recipient: Address,
    pub remaining_stake: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StakeForfeited {
    pub case_id: u64,
    pub loser: Address,
    pub amount: i128,
}

/// Issue #221: Selected juror panel for a VRF-based arbitration case.
///
/// Stores the final panel of arbitrators chosen by `select_arbitration_panel`,
/// the entropy seed used, and per-juror effective weights so audit tooling can
/// reproduce the draw.
#[derive(Clone, Debug)]
#[contracttype]
pub struct ArbitrationPanel {
    /// The arbitration case this panel belongs to.
    pub case_id: u64,
    /// Ordered list of selected juror addresses.
    pub jurors: Vec<Address>,
    /// Number of jurors (always odd: 3, 5, or 7).
    pub panel_size: u32,
    /// Entropy seed supplied by the caller (commit-reveal beacon).
    pub entropy_seed: BytesN<32>,
    /// Timestamp at which the panel was finalized.
    pub selected_at: u64,
}

/// Issue #221: Recusal record stored when an arbitrator is recused from a case.
#[derive(Clone)]
#[contracttype]
pub struct RecusalRecord {
    pub case_id: u64,
    pub arbitrator: Address,
    pub replacement: Option<Address>,
    pub recused_at: u64,
}

/// Emitted when a VRF-weighted panel is selected for an arbitration case.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitrationPanelSelected {
    pub case_id: u64,
    pub panel_size: u32,
    pub selected_at: u64,
}

/// Emitted when an arbitrator is recused from a panel and a replacement is drawn.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorRecused {
    pub case_id: u64,
    pub recused: Address,
    pub replacement: Option<Address>,
    pub recused_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct ArbitrationFeeConfig {
    pub arbitrator_share_bps: u32,
    pub treasury_share_bps: u32,
    pub treasury_address: Address,
    pub fee_token: Address,
    pub fee_per_case: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct ArbitrationStakeConfig {
    pub token: Address,
    pub amount: i128,
    pub enabled: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct ArbitrationStake {
    pub case_id: u64,
    pub staker: Address,
    pub amount: i128,
    pub deposited_at: u64,
    pub returned: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct ArbitratorReputation {
    pub arbitrator: Address,
    pub total_cases: u64,
    pub majority_votes: u64,
    pub minority_votes: u64,
    pub avg_resolution_time: u64,
    pub score: i128,
    pub last_active: u64,
}

/// Reputation time-decay settings: a positive score loses `decay_bps` for
/// every full `inactivity_period_secs` the arbitrator has been inactive,
/// once inactivity exceeds one period.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct ReputationDecayConfig {
    pub decay_bps: u32,
    pub inactivity_period_secs: u64,
}

// Defaults: 10% decay per 60 days of inactivity.
pub const DEFAULT_REPUTATION_DECAY_BPS: u32 = 1_000;
pub const DEFAULT_REPUTATION_INACTIVITY_SECS: u64 = 60 * 24 * 60 * 60;
// Cap on compounded periods; after this many the score is effectively zero.
pub(crate) const MAX_REPUTATION_DECAY_PERIODS: u64 = 64;
// Ranking uses an 80% prior with the weight of 20 cases.
pub(crate) const ARBITRATOR_PRIOR_CASES: u128 = 20;
pub(crate) const ARBITRATOR_PRIOR_WINS: u128 = 16;
pub const ADMIN_ROTATION_DELAY_SECS: u64 = 24 * 60 * 60;

// Default protocol maintenance fee on arbitration awards: 2%.
pub const DEFAULT_ARBITRATION_PROTOCOL_FEE_BPS: u32 = 200;
// Upper bound for the arbitration protocol fee: 10%.
pub const MAX_ARBITRATION_PROTOCOL_FEE_BPS: u32 = 1_000;

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFeeCollected {
    pub refund_id: u64,
    pub token: Address,
    pub fee_amount: i128,
    pub net_award: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorScoreUpdated {
    pub arbitrator: Address,
    pub old_score: i128,
    pub new_score: i128,
    pub confidence_score: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArbitratorDeregistered {
    pub arbitrator: Address,
    pub reason: String,
}

// Issue #144: Notification hook structures
#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum RefundEventType {
    Requested,
    Approved,
    Rejected,
    Processed,
    Escalated,
}

#[derive(Clone)]
#[contracttype]
pub struct NotificationHook {
    pub hook_id: u64,
    pub subscriber: Address,
    pub events: Vec<RefundEventType>,
    pub active: bool,
}

// Issue #190: Dispute evidence attachment
#[derive(Clone)]
#[contracttype]
pub struct RefundEvidence {
    pub refund_id: u64,
    pub submitter: Address,
    pub stage: EvidenceStage,
    /// Hash of the evidence content (kept off-chain).
    pub content_hash: BytesN<32>,
    /// `chain_hash` of the previous item (zero for the first).
    pub prev_chain_hash: BytesN<32>,
    /// `sha256(prev_chain_hash || xdr(submitter) || xdr(stage as u32) ||
    /// content_hash || xdr(submitted_at))`.
    pub chain_hash: BytesN<32>,
    pub submitted_at: u64,
}

/// Adversarial turn-taking: the customer's claim, the merchant's rebuttal,
/// the customer's surrebuttal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[contracttype]
#[repr(u32)]
pub enum EvidenceStage {
    InitialClaim = 0,
    MerchantRebuttal = 1,
    CustomerSurrebuttal = 2,
}

/// Rebuttal window granted to the merchant after the customer's first claim,
/// and how much a last-minute customer submission extends it.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct EvidenceConfig {
    pub rebuttal_window_secs: u64,
    pub rebuttal_extension_secs: u64,
}

/// Emitted for every evidence item.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceSubmitted {
    pub refund_id: u64,
    pub submitter: Address,
    pub stage: EvidenceStage,
    pub chain_hash: BytesN<32>,
    pub rebuttal_deadline: u64,
}

/// Most evidence items per refund.
pub const MAX_EVIDENCE_ITEMS: u64 = 12;
/// Default merchant rebuttal window: 72 hours.
pub const DEFAULT_REBUTTAL_WINDOW_SECS: u64 = 72 * 60 * 60;
/// Default anti-sniping extension: 24 hours.
pub const DEFAULT_REBUTTAL_EXTENSION_SECS: u64 = 24 * 60 * 60;

// Issue #191: Multi-token refund support
#[derive(Clone)]
#[contracttype]
pub struct SupportedRefundToken {
    pub token: Address,
    pub active: bool,
}

// Issue #192: Refund credit vouchers
#[derive(Clone)]
#[contracttype]
pub struct RefundVoucher {
    pub voucher_id: u64,
    pub refund_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub issued_at: u64,
    pub expires_at: u64,
    pub redeemed: bool,
    // Issue #60: tracks partial redemptions; starts equal to `amount` and is
    // decremented as the customer redeems partial amounts across purchases.
    pub remaining_balance: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VoucherBackingReleased {
    pub voucher_id: u64,
    pub merchant: Address,
    pub amount: i128,
}

// Issue #194: Tiered arbitration escalation
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum ArbitratorTier {
    Junior,
    Senior,
}

#[derive(Clone)]
#[contracttype]
pub struct ArbitrationTierConfig {
    pub junior_quorum: u32,
    pub senior_quorum: u32,
    pub escalation_timeout_seconds: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct TieredArbitrator {
    pub address: Address,
    pub tier: ArbitratorTier,
    pub active: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HookRegistered {
    pub hook_id: u64,
    pub subscriber: Address,
    pub event_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HookDeregistered {
    pub hook_id: u64,
    pub subscriber: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HookInvocationFailed {
    pub hook_id: u64,
    pub subscriber: Address,
    pub event_type: RefundEventType,
    pub refund_id: u64,
}

// ── Issue #148: Customer eligibility registry ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum EligibilityRule {
    Allow,
    Block,
}

#[derive(Clone)]
#[contracttype]
pub struct RefundEligibilityEntry {
    pub customer: Address,
    pub merchant: Address,
    pub rule: EligibilityRule,
    pub reason_hash: BytesN<32>,
    pub set_at: u64,
    /// Issue #234: payment categories (bit = `PaymentCategory::to_index`) the
    /// terms below apply to; `0` applies them to every payment.
    pub category_bitmask: u64,
    /// Issue #234: restocking fee retained for the merchant, in bps of the
    /// refund amount (at most `MAX_RESTOCKING_FEE_BPS`).
    pub restocking_fee_bps: u32,
    /// Issue #234: upper bound on a single restocking fee.
    pub max_restocking_fee_cap: i128,
    /// Issue #234: whether a partial refund (partially consumed payment) is allowed.
    pub allow_partial_consumption: bool,
    /// Issue #234: reason codes that never incur the restocking fee.
    pub exempt_reason_codes: Vec<RefundReasonCode>,
}

/// Issue #234: maximum merchant restocking fee (25%).
pub const MAX_RESTOCKING_FEE_BPS: u32 = 2_500;

/// Storage key for eligibility entries: keyed by (merchant, customer).
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum EligibilityKey {
    /// The eligibility entry for a (merchant, customer) pair.
    Entry(Address, Address),
    /// Ordered index of customers for a merchant: (merchant, index) → customer.
    MerchantCustomerIndex(Address, u64),
    /// Total number of eligibility entries for a merchant.
    MerchantCustomerCount(Address),
    /// Admin-assigned standing of a merchant. Absent means `Active`.
    MerchantStatus(Address),
    /// Auto-throttling thresholds (unset: auto-throttling is off).
    RiskThresholds,
    /// A merchant's refund-risk counters for the current 30-day window.
    MerchantRisk(Address),
}

/// Standing of a merchant with the platform. Only `Active` merchants may
/// request or process refunds; suspended or sanctioned merchants are blocked
/// so they cannot issue refunds that are not backed by good standing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum MerchantStatus {
    Active,
    Suspended,
    Sanctioned,
    /// Refunds can still be requested, but they only settle when the admin
    /// processes them (manual sign-off), and the merchant's own overrides
    /// are blocked. Set automatically by refund-risk throttling, or by admin.
    Restricted,
}

/// Refund-risk thresholds for automatic merchant throttling, in basis points
/// of a merchant's substantiated refunds in the current 30-day window.
///
/// The ratio is `high_risk_refund_count * 10_000 / refund_count`, where
/// high-risk means `Unauthorized`, `NonDelivery` or `ProductDefect`. Nothing
/// happens until the window holds at least `min_sample_tx_count` refunds.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantRiskThresholds {
    pub warning_ratio_bps: u32,
    pub restricted_ratio_bps: u32,
    pub suspended_ratio_bps: u32,
    pub min_sample_tx_count: u32,
}

/// A merchant's substantiated refunds in the current 30-day window. Only
/// processed refunds (approved, auto-refunded, or upheld in arbitration) are
/// counted; requests that were denied or never approved are not.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantRiskWindow {
    pub window_start: u64,
    pub refund_count: u32,
    pub high_risk_refund_count: u32,
    pub total_refund_volume: i128,
}

/// Emitted when refund-risk throttling changes a merchant's standing, or (with
/// `to == from`) when a merchant crosses the warning ratio.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantAutoThrottled {
    pub merchant: Address,
    pub from: MerchantStatus,
    pub to: MerchantStatus,
    pub ratio_bps: u32,
    pub sample_size: u32,
}

/// Length of the refund-risk window.
pub const MERCHANT_RISK_WINDOW_SECS: u64 = 30 * 24 * 60 * 60;

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantStatusUpdated {
    pub merchant: Address,
    pub status: MerchantStatus,
    pub updated_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EligibilitySet {
    pub merchant: Address,
    pub customer: Address,
    pub rule: EligibilityRule,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EligibilityRemoved {
    pub merchant: Address,
    pub customer: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct Refund {
    pub id: u64,
    pub payment_id: u64,
    pub merchant: Address,
    pub customer: Address,
    pub amount: i128,
    pub original_payment_amount: i128,
    pub token: Address,
    // Issue #191: original payment token for multi-token refund matching
    pub original_token: Address,
    pub status: RefundStatus,
    pub requested_at: u64,
    pub reason: String,
    pub reason_code: RefundReasonCode,
    // Issue #147: Lifecycle timestamps
    pub approved_at: Option<u64>,
    pub rejected_at: Option<u64>,
    pub processed_at: Option<u64>,
    pub rejected_by: Option<Address>,
    pub appeal_deadline: Option<u64>,
    // Issue #199: TTL expiry
    pub expires_at: Option<u64>,
    // Issue #3: Escrow-lock guard.  When the underlying funds are still held
    // in a time-delayed settlement tranche or cross-contract escrow at
    // approval time, this field is set to the escrow ID that must be released
    // before `process_refund` is allowed to pay out the customer.
    pub escrow_lock_ref: Option<u64>,
}

// Schema v1 shape of `Refund`, written before `reason_code` was added
// (Issue #397). Only used by `migrate_schema` to upgrade legacy records.
#[derive(Clone)]
#[contracttype]
pub struct LegacyRefundV1 {
    pub id: u64,
    pub payment_id: u64,
    pub merchant: Address,
    pub customer: Address,
    pub amount: i128,
    pub original_payment_amount: i128,
    pub token: Address,
    pub original_token: Address,
    pub status: RefundStatus,
    pub requested_at: u64,
    pub reason: String,
    pub approved_at: Option<u64>,
    pub rejected_at: Option<u64>,
    pub processed_at: Option<u64>,
    pub rejected_by: Option<Address>,
    pub appeal_deadline: Option<u64>,
    pub expires_at: Option<u64>,
}

impl LegacyRefundV1 {
    fn into_refund(self, reason_code: RefundReasonCode) -> Refund {
        Refund {
            id: self.id,
            payment_id: self.payment_id,
            merchant: self.merchant,
            customer: self.customer,
            amount: self.amount,
            original_payment_amount: self.original_payment_amount,
            token: self.token,
            original_token: self.original_token,
            status: self.status,
            requested_at: self.requested_at,
            reason: self.reason,
            reason_code,
            approved_at: self.approved_at,
            rejected_at: self.rejected_at,
            processed_at: self.processed_at,
            rejected_by: self.rejected_by,
            appeal_deadline: self.appeal_deadline,
            expires_at: self.expires_at,
            // Legacy records predate the escrow-lock guard; no lock pending.
            escrow_lock_ref: None,
        }
    }
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentRefundCap {
    pub payment_id: u64,
    pub max_refund_count: u32,
    pub max_total_amount: i128,
}

// Issue #370: Per-tier refund cap for customer loyalty tiers
#[derive(Clone)]
#[contracttype]
pub struct RefundCap {
    pub max_refund_bps: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantRefundSummary {
    pub total_requests: u64,
    pub total_approved: u64,
    pub total_rejected: u64,
    pub total_amount_refunded: i128,
    pub pending_count: u64,
    pub pending_amount: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantRefundQuota {
    pub merchant: Address,
    pub limit: i128,
    pub period_seconds: u64,
    pub used: i128,
    pub period_start: u64,
}

// Issue #147: Customer refund summary
#[derive(Clone)]
#[contracttype]
pub struct CustomerRefundSummary {
    pub total_requested: u64,
    pub total_approved: u64,
    pub total_amount_refunded: i128,
    pub avg_processing_time: u64,
}

/// Issue #230: weighted serial-refunder score that separates high-volume
/// buyers from customers who file refunds across many merchants.
///
/// `abuse_risk_bps = (denied * 3 + approved) * 10_000 / max(10, payments)`,
/// capped at 10_000 and reduced by `CLEAN_PAYMENT_DECAY_BPS` for each
/// consecutive payment completed without a refund.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct CustomerRefundProfile {
    pub total_lifetime_payments_count: u64,
    pub total_refunds_requested: u64,
    pub approved_refunds_count: u64,
    pub denied_refunds_count: u64,
    pub distinct_merchants_refunded: u32,
    pub consecutive_clean_payments: u64,
    pub abuse_risk_bps: u32,
    /// Customer is excluded from automated/fast-track refunds until this time.
    pub auto_refund_disqualified_until: u64,
}

/// Issue #230: risk reduction per consecutive refund-free payment.
pub const CLEAN_PAYMENT_DECAY_BPS: u32 = 500;
/// Issue #230: minimum quarantine length once the threshold is crossed.
pub const ABUSE_QUARANTINE_PERIOD_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Clone)]
#[contracttype]
pub struct RefundAppeal {
    pub appeal_id: u64,
    pub refund_id: u64,
    pub appellant: Address,
    pub reason: String,
    pub filed_at: u64,
    pub resolved: bool,
    pub outcome: Option<bool>,
}

#[contracttype]
pub struct ArbitrationCase {
    pub case_id: u64,
    pub refund_id: u64,
    pub arbitrators: Vec<Address>,
    pub votes_for_refund: u32,
    pub votes_against_refund: u32,
    pub status: ArbitrationStatus,
    pub created_at: u64,
    pub deadline: u64,
    pub fee_pool: i128,
    pub timeout_at: u64,
    pub default_favor_customer: bool,
}

#[derive(Debug, Clone, PartialEq)]
#[contracttype]
pub enum ArbitrationStatus {
    Open,
    Decided,
    Appealed,
    Closed,
}

#[contracttype]
pub struct ArbitratorVote {
    pub arbitrator: Address,
    pub voted_for_refund: bool,
    pub reasoning_hash: BytesN<32>,
    pub voted_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct RefundTier {
    pub days_from_purchase: u64,
    pub max_refund_bps: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct RefundPolicy {
    pub merchant: Address,
    pub tiers: Vec<RefundTier>,
    pub active: bool,
    pub created_at: u64,
    pub updated_at: u64,
    pub default_window_seconds: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct AutoRefundTrigger {
    pub trigger_id: u64,
    pub payment_id: u64,
    pub condition: AutoRefundCondition,
    pub refund_bps: u32,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct FulfillmentTimeoutCondition {
    pub fulfillment_deadline: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct ContractStateMatchCondition {
    pub contract: Address,
    pub key: BytesN<32>,
    pub expected: Bytes,
}

/// Issue #2: SLA-breach oracle condition.
///
/// When evaluated, this condition makes a cross-contract call to
/// `oracle_contract` invoking `get_sla_metric(metric_key)` which is expected
/// to return an `i128` representing the current metric in basis-points
/// (e.g. 9940 = 99.40 % uptime).  The condition is **met** (i.e. the
/// auto-refund fires) when the returned metric is strictly below
/// `sla_threshold_bps`.
///
/// Examples
/// --------
/// * GridPay power uptime SLA: threshold = 9950 (99.50 %), oracle reports
///   9930 → breach → refund triggers.
/// * API availability: threshold = 9990, oracle reports 9988 → breach.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct SlaBreachCondition {
    /// The oracle contract that exposes `get_sla_metric(metric_key: Bytes) -> i128`.
    pub oracle_contract: Address,
    /// SLA floor in basis points (0–10 000).  Breach when metric < threshold.
    pub sla_threshold_bps: i128,
    /// Opaque key forwarded to the oracle to identify which metric to query.
    pub metric_key: Bytes,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum AutoRefundCondition {
    FulfillmentTimeout(FulfillmentTimeoutCondition),
    ContractStateMatch(ContractStateMatchCondition),
    // Composite condition: met only when every inner condition is met.
    // Evaluation short-circuits on the first unmet condition.
    All(Vec<AutoRefundCondition>),
    /// Issue #2: SLA breach verified against a signed oracle telemetry report.
    SlaBreach(SlaBreachCondition),
}

// Upper bound on leaf conditions per trigger, so evaluating a trigger (each
// ContractStateMatch is a cross-contract call) stays within Soroban limits.
pub const MAX_TRIGGER_CONDITIONS: u32 = 5;
// Upper bound on `All` nesting depth, for the same reason.
pub const MAX_TRIGGER_CONDITION_DEPTH: u32 = 2;

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub(crate) enum ExternalPaymentStatus {
    Pending,
    Completed,
    Refunded,
    PartialRefunded,
    Cancelled,
}

#[derive(Clone)]
#[contracttype]
pub(crate) enum ExternalCurrency {
    XLM,
    USDC,
    USDT,
    BTC,
    ETH,
}

#[derive(Clone)]
#[contracttype]
pub(crate) struct ExternalPayment {
    pub id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub currency: ExternalCurrency,
    pub status: ExternalPaymentStatus,
    pub created_at: u64,
    pub expires_at: u64,
    pub metadata: String,
    pub notes: String,
    pub refunded_amount: i128,
}

// ── Issue #134: Policy versioning struct ──────────────────────────────────
#[derive(Clone)]
#[contracttype]
pub struct RefundPolicyVersion {
    pub version: u32,
    pub policy: RefundPolicy,
    pub created_at: u64,
    pub created_by: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct RefundPolicyTemplate {
    pub template_id: u64,
    pub name: String,
    pub tiers: Vec<(u32, i128)>,
    pub default_window_seconds: u64,
    pub active: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundPolicyTemplateCreated {
    pub template_id: u64,
    pub created_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyTemplateDeactivated {
    pub template_id: u64,
    pub deactivated_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundPolicyTemplateApplied {
    pub template_id: u64,
    pub merchant: Address,
    pub applied_by: Address,
}

// ── Issue #135: Batch refund result struct ─────────────────────────────────
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct BatchRefundResult {
    pub refund_id: u64,
    pub success: bool,
    pub error_code: u32,
    pub amount_refunded: i128,
}

/// Most refunds `batch_process_refunds` takes in one call, keeping it within
/// Soroban's CPU and read/write-entry budgets.
pub const MAX_BATCH_PROCESS_REFUNDS: u32 = 25;

/// One processed refund in the coalesced payment-contract notification.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundSyncEntry {
    pub payment_id: u64,
    pub refund_id: u64,
    pub amount: i128,
}

/// What a batch paid out for one (merchant, token) group.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchGroupTotal {
    pub merchant: Address,
    pub token: Address,
    pub processed_count: u32,
    pub total_amount: i128,
}

/// Emitted once per `batch_process_refunds` call.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundBatchProcessed {
    pub atomic: bool,
    pub processed_count: u32,
    pub failed_count: u32,
    pub groups: Vec<BatchGroupTotal>,
    /// Whether the single `record_refund_batch` call to the configured
    /// payment contract succeeded (false when none is configured).
    pub payment_synced: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct CustomerRefundRateLimit {
    pub customer: Address,
    pub window_start: u64,
    pub request_count: u32,
    pub max_requests_per_window: u32,
    pub window_seconds: u64,
    /// When true, per-customer limits are not refreshed from global config on window reset.
    pub custom_override: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct GlobalRefundRateLimit {
    pub max_requests_per_window: u32,
    pub window_seconds: u64,
    /// Config applied to windows that start at or after `next_config_effective_at`.
    pub next_max_requests_per_window: u32,
    pub next_window_seconds: u64,
    pub next_config_effective_at: u64,
}

/// Issue #70: mirror of `payments::PaymentVerification`.
///
/// The refund contract does not depend on the payments crate, so this repeats
/// the wire format exactly: `#[contracttype]` structs encode as
/// `Map<Symbol(field_name), Val>`, so matching field names and types is all that
/// is required for the two types to interoperate. Kept primitive-only for the
/// same reason - there is no `PaymentStatus` to fall out of sync.
///
/// `test_cross_contract.rs` asserts this mirror stays byte-compatible with the
/// payment contract's own type.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct PaymentContractVerification {
    /// `false` when the payment contract is paused and therefore cannot vouch
    /// for any state.
    pub payment_contract_available: bool,
    /// The payment ID resolves to a stored payment.
    pub exists: bool,
    /// The stored payment's status is `Completed`.
    pub is_completed: bool,
    /// The stored payment belongs to the queried customer.
    pub owned_by_customer: bool,
}

/// Issue #70: result of verifying payment-contract state before a cross-contract
/// refund. Every field is a primitive so the refund contract can never fail to
/// decode a response because the payment contract's schema moved.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct PaymentStateVerification {
    /// A payment contract address is configured for this refund contract.
    pub payment_contract_configured: bool,
    /// The cross-contract call completed without error.
    pub payment_contract_reachable: bool,
    /// The payment contract reports it is not paused and able to answer.
    pub payment_contract_available: bool,
    /// The payment ID resolves to a stored payment.
    pub payment_exists: bool,
    /// The payment status is `Completed`.
    pub payment_completed: bool,
    /// The payment belongs to the customer being refunded.
    pub owned_by_customer: bool,
    /// `payment_exists && payment_completed && owned_by_customer` and the
    /// payment contract was reachable and available.
    pub refundable: bool,
}

/// Configuration for platform fee deduction on refund processing
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct RefundFeeConfig {
    pub fee_bps: u32,       // Fee in basis points (e.g., 100 = 1%)
    pub min_fee: i128,      // Minimum fee amount
    pub max_fee: i128,      // Maximum fee amount
    pub treasury: Address,  // Address to receive fees
    pub fee_token: Address, // Token in which fees are collected
    pub active: bool,       // Whether fee collection is enabled
    // Issue #71: split of `fee_bps` between gateway processing and Stellar
    // network resource costs (rent + inclusion fees), in basis points of the
    // total fee. `0` attributes the whole fee to processing, `10_000` to the
    // network. The remainder after the network share is processing.
    pub network_fee_share_bps: u32,
}

/// Issue #71: result of splitting a gross refund into the amount paid to the
/// customer and the fees retained by the protocol.
///
/// `net_amount + total_fee == gross_amount` always holds, and
/// `processing_fee + network_fee == total_fee` always holds, so the breakdown
/// always reconciles exactly - no rounding drift is ever left unaccounted for.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct NetRefund {
    /// The refund amount before any fee deduction.
    pub gross_amount: i128,
    /// Total fee rate applied, in basis points (1% == 100).
    pub fee_bps: u32,
    /// `processing_fee + network_fee`.
    pub total_fee: i128,
    /// Portion of the fee attributed to payment-gateway processing.
    pub processing_fee: i128,
    /// Portion of the fee attributed to Stellar network resource costs.
    pub network_fee: i128,
    /// `gross_amount - total_fee`; the amount actually transferred to the customer.
    pub net_amount: i128,
    /// Share of `total_fee` attributed to the network, in basis points.
    pub network_fee_share_bps: u32,
}

/// Per-customer refund cooldown configuration
#[derive(Clone)]
#[contracttype]
pub struct RefundCooldownConfig {
    pub cooldown_seconds: u64, // Minimum time between refund requests per customer (base window)
    pub enabled: bool,         // Whether cooldown is enforced
    /// Issue #4: Maximum consecutive rejected/denied attempts before the
    /// backoff multiplier is capped.  0 means no cap (unbounded growth).
    pub max_attempts: u32,
    /// Issue #4: Multiplier applied per denied attempt.  The effective
    /// cooldown after `n` consecutive denials is:
    ///   `cooldown_seconds × backoff_multiplier^(n-1)` (capped at u64::MAX).
    /// A value of 1 disables backoff (flat cooldown).
    pub backoff_multiplier: u32,
}

/// Tracks the last refund request time for a customer
#[derive(Clone)]
#[contracttype]
pub struct CustomerRefundCooldown {
    pub customer: Address,
    pub last_refund_requested_at: u64,
    pub cooldown_seconds: u64,
    /// Issue #4: Number of consecutive denied/rejected refund attempts on
    /// any payment by this customer.  Reset to 0 on a successfully processed
    /// refund.
    pub consecutive_denied_attempts: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoApproved {
    pub refund_id: u64,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundPolicySet {
    pub merchant: Address,
    pub tiers_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundPolicyDeactivated {
    pub merchant: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefaultRefundPolicySet {
    pub set_by: Address,
    pub tiers_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DefaultRefundPolicyRemoved {
    pub removed_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PolicyOverrideApplied {
    pub refund_id: u64,
    pub admin: Address,
    pub reason: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminRefundOverride {
    pub override_id: u64,
    pub refund_id: u64,
    pub admin: Address,
    pub reason: String,
    pub override_amount: i128,
    pub override_status: RefundStatus,
    pub executed_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct AdminOverrideHistory {
    pub override_id: u64,
    pub refund_id: u64,
    pub admin: Address,
    pub reason: String,
    pub override_amount: i128,
    pub override_status: RefundStatus,
    pub executed_at: u64,
    pub transaction_hash: BytesN<32>, // Immutable hash of override details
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
pub struct RefundAnalytics {
    pub total_refunds_requested: u64,
    pub total_refunds_approved: u64,
    pub total_refunds_rejected: u64,
    pub total_refunds_processed: u64,
    pub total_refund_volume: i128,
    pub approval_rate_bps: u32,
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
    pub index: u64,
    pub function_name: String,
    pub paused: bool,
    pub changed_by: Address,
    pub changed_at: u64,
    pub reason: String,
}

#[derive(Clone)]
#[contracttype]
pub struct CircuitBreakerConfig {
    pub max_refund_rate_bps: u32,
    pub measurement_window_seconds: u64,
    pub cooldown_seconds: u64,
    pub enabled: bool,
    // Issue #59: absolute rolling refund volume threshold within the
    // measurement window. `0` disables the absolute-volume check and leaves
    // only the rate-based (`max_refund_rate_bps`) trip condition active.
    pub max_refund_volume: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct CircuitBreakerState {
    pub tripped: bool,
    pub tripped_at: Option<u64>,
    pub trip_count: u32,
    pub last_refund_rate_bps: u32,
    pub resets_at: Option<u64>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CircuitBreakerTrippedEvent {
    pub refund_rate_bps: u32,
    pub tripped_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CircuitBreakerResetEvent {
    pub reset_by: Address,
    pub reset_at: u64,
}

// Fraud detection structures (#137)
#[derive(Clone)]
#[contracttype]
pub struct FraudSignal {
    pub address: Address,
    pub refund_rate_bps: u32,
    pub total_payments: u64,
    pub total_refunds: u64,
    pub flagged_at: u64,
    pub reviewed: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct FraudConfig {
    pub max_refund_rate_bps: u32,
    pub min_transactions_for_check: u64,
    pub enabled: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FraudSignalRaised {
    pub address: Address,
    pub refund_rate_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FraudSignalReviewed {
    pub address: Address,
    pub reviewed_by: Address,
}

// Issues #195/#197/#198/#199: extended storage keys
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum RefundExtKey {
    CategoryWindow(Address, u32),
    PaymentCategoryTag(u64),
    AssignmentConfig,
    RotationIndex,
    RefundTTLConfig,
}

// Issue #230: customer abuse scoring
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum CustomerAbuseKey {
    Profile(Address),
    RefundedMerchant(Address, Address),
    QuarantineThresholdBps,
}

// Issue #195: Batch decision types
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum BatchDecisionType {
    Approve,
    Reject,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchRefundDecision {
    pub refund_ids: Vec<u64>,
    pub decision: BatchDecisionType,
    pub note_hash: BytesN<32>,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchDecisionResult {
    pub succeeded: Vec<u64>,
    pub failed: Vec<u64>,
}

// Issue #197: Payment categories
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum PaymentCategory {
    DigitalGoods,
    PhysicalGoods,
    Subscription,
    Service,
    Other,
}

impl PaymentCategory {
    pub fn to_index(&self) -> u32 {
        match self {
            PaymentCategory::DigitalGoods => 0,
            PaymentCategory::PhysicalGoods => 1,
            PaymentCategory::Subscription => 2,
            PaymentCategory::Service => 3,
            PaymentCategory::Other => 4,
        }
    }
}

#[derive(Clone)]
#[contracttype]
pub struct CategoryRefundWindow {
    pub category: PaymentCategory,
    pub window_seconds: u64,
    pub merchant: Address,
}

// Issue #198: Arbitrator auto-assignment
#[derive(Clone)]
#[contracttype]
pub struct ArbitratorAssignmentConfig {
    pub rotation_index: u32,
    pub panel_size: u32,
}

// Issue #199: Refund TTL
#[derive(Clone)]
#[contracttype]
pub struct RefundTTLConfig {
    pub default_ttl_seconds: u64,
    pub active: bool,
}

/// Event emitted when platform fee is deducted from a refund
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundFeeDeducted {
    pub refund_id: u64,
    pub fee_amount: i128,
    pub net_refund_amount: i128,
    /// Issue #71: the reconciled gross -> net breakdown behind `fee_amount`.
    pub processing_fee: i128,
    /// Issue #71: the reconciled gross -> net breakdown behind `fee_amount`.
    pub network_fee: i128,
    pub treasury: Address,
}

/// Event emitted when refund fee configuration is updated
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundFeeConfigUpdated {
    pub fee_bps: u32,
    pub min_fee: i128,
    pub max_fee: i128,
    /// Issue #71: network share of the fee, in basis points of the total fee.
    pub network_fee_share_bps: u32,
    pub updated_by: Address,
}

/// Event emitted when customer refund cooldown is enforced
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefundCooldownEnforced {
    pub customer: Address,
    pub last_refund_at: u64,
    pub cooldown_seconds: u64,
    pub available_at: u64,
}

/// Event emitted when the global refund rate limit config is updated
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RateLimitUpdated {
    pub admin: Address,
    pub new_window_seconds: u64,
    pub new_max_refunds: u32,
    pub effective_at: u64,
}

/// Event emitted when the current admin proposes a new admin.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminRotationProposed {
    pub current_admin: Address,
    pub pending_admin: Address,
}

/// Event emitted when a proposed admin accepts the role, completing rotation.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminRotationAccepted {
    pub previous_admin: Address,
    pub new_admin: Address,
}

/// Event emitted when the current admin withdraws a pending rotation.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdminRotationCancelled {
    pub admin: Address,
    pub cancelled_admin: Address,
}

/// Event emitted when a payment's merchant overrides a denial of its refund.
#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantOverrideApplied {
    pub refund_id: u64,
    pub payment_id: u64,
    pub merchant: Address,
    pub previous_status: RefundStatus,
}

// Gas estimation constants used by the dry-run migration helper (Issue #89).
// These model the dominant cost drivers of a schema migration: a fixed base
// cost for opening the migration plus a per-record cost for converting each
// stored record to the new schema layout.
pub(crate) const MIGRATION_BASE_GAS: u64 = 50_000;
pub(crate) const MIGRATION_GAS_PER_RECORD: u64 = 1_500;

/// Read-only impact report produced by [`RefundContract::dry_run_migrate_schema`].
///
/// The report lets admins estimate the cost and blast radius of a schema
/// migration on mainnet or testnet without committing irreversible storage
/// changes.
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct MigrationReport {
    /// Schema version recorded before the migration.
    pub current_version: u32,
    /// Schema version the migration would move storage to.
    pub target_version: u32,
    /// Number of stored records that would be converted by the migration.
    pub converted_records: u64,
    /// Estimated gas, in instructions, the migration would consume.
    pub gas_estimate: u64,
    /// Always `true` for dry-run reports, distinguishing them from real runs.
    pub dry_run: bool,
}

/// Progress of a batched schema migration (`migrate_schema_step`). Refunds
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

/// Highest schema version this code migrates to.
pub const LATEST_SCHEMA_VERSION: u32 = 3;
/// Most refunds `migrate_schema_step` migrates per call.
pub const MAX_MIGRATION_BATCH: u32 = 25;

#[contract]
pub struct RefundContract;

mod impl_part_1;
mod impl_part_2;
mod impl_part_3;
mod impl_part_4;
mod impl_part_5;
mod impl_part_6;
mod impl_part_7;

mod test;
mod test_policy;
mod test_process;
#[cfg(test)]
mod test_rma;
#[cfg(test)]
mod test_buyer_protection;
mod test_rate_limit;

#[cfg(test)]
mod test_payment_refund_cap;

#[cfg(test)]
mod test_circuit_breaker;

#[cfg(test)]
mod test_versioning;

#[cfg(test)]
mod test_batch;

#[cfg(test)]
mod test_cross_contract;

#[cfg(test)]
mod test_storage_keys;

#[cfg(test)]
mod test_arbitration_fees;

#[cfg(test)]
mod test_arbitration_stake;
mod test_refund_cooldown;

#[cfg(test)]
mod test_arbitrator_reputation;

#[cfg(test)]
mod test_auto_refund;

#[cfg(test)]
mod test_inheritance;

mod test_customer_history;
#[cfg(test)]
mod test_notification_hooks;

#[cfg(test)]
mod test_arbitration_timeout;

#[cfg(test)]
mod test_merchant_eligibility;

#[cfg(test)]
mod test_customer_tier_policy;

#[cfg(test)]
mod test_voucher_expiry;

#[cfg(test)]
mod schema_version_test;

#[cfg(test)]
mod test_schema_migration;

#[cfg(test)]
mod test_paginated_queries;

#[cfg(test)]
mod test_merchant_override_and_error_codes;

#[cfg(test)]
mod test_admin_rotation;

#[cfg(test)]
mod test_refund_events;

#[cfg(test)]
mod test_storage_ttl;
