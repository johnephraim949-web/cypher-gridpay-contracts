// This contract uses a multi-level enum structure for DataKey and Error to stay within
// Soroban's 50-variant XDR limit. Each sub-enum must have <= 50 variants.
#![no_std]

#[cfg(test)]
extern crate std;
use escrow::EscrowContractClient;
use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, token, xdr::ToXdr, Address,
    Bytes, BytesN, Env, String, Symbol, TryFromVal, U256, Val, Vec,
};

pub use gridpay_common::{fixed_math, reentrancy};
pub mod storage;
use storage::StorageTier;
mod archival;
pub mod channels;
mod finality;
pub mod splits;
pub mod subscriptions;
mod reconciliation;
pub use archival::{ArchivalConfig, CompactArchivedPayment};
pub use channels::DomainSeparator;
pub use finality::{FinalityFlag, FinalityRiskConfig};

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum Currency {
    XLM,
    USDC,
    USDT,
    BTC,
    ETH,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum PayoutFrequency {
    Immediate,
    Daily,
    Weekly,
    Monthly,
}

#[derive(Clone)]
#[contracttype]
pub enum ConfigKey {
    Admin,
    MultiSigConfig,
    FeeConfig,
    RateLimitConfig,
    DunningConfig,
    LoyaltyConfig,
    RiskFeeConfig,
    FinalityConfig,
    FeeRebateConfig,
    TierThresholds,
    LargePaymentThreshold,
    GlobalMerchantCount,
    PauseStateKey,
    MinSplitAmount,
    SchemaVersion,
    /// Legacy (schema < 3): the whole whitelist as one instance `Vec`.
    AllowedTokens,
    MaxForwardDepth,
    RelayerStipendBps,
    /// Persistent: progress of a batched schema migration.
    MigrationCursor,
    /// Instance: true while a batched migration is running.
    MigrationInProgress,
    /// Sharded token whitelist: number of shards (persistent).
    TokenWhitelistCount,
    /// Sharded token whitelist: a single shard of addresses.
    TokenWhitelistShard(u32),
    TokenLifecycle(Address),
    TokenLiability(Address),
    AddonBeneficiaryAllowed(Address),
    RoundingAddonConfig(Address),
}

#[derive(Clone)]
#[contracttype]
pub enum PaymentKey {
    Data(u64),
    Counter,
    Metadata(u64),
    Memo(u64),
    MemoVersion(u64),
    Tag(u64),
    Invoice(u64),
    InvoiceCounter,
    InvoicePaymentId(u64),
    PartialPaymentCounter(u64),
    OutstandingBalance(u64),
    PendingSettlement(u64),
    AccumulatedFees,
    LargePaymentCounter,
    Discount(u64),
    TotalPendingSettlement(Address), // Track total pending settlement amount per token
    PrivatePaymentCommitment(u64),
    PaymentFee(u64),
    UsedPrivatePaymentCommitment(BytesN<32>),
}

pub const MAX_MEMO_VERSIONS: u32 = 10;

#[derive(Clone)]
#[contracttype]
pub enum SubscriptionKey {
    Data(u64),
    Counter,
    Metered(u64),
    MeteredCounter,
    Group(u64),
    GroupCounter,
    GroupMembership(u64),
}

#[derive(Clone)]
#[contracttype]
pub enum FeatureKey {
    PaymentAnalytics,
    PlatformAnalyticsDaily(u64),
    PaymentForwardConfig(Address),
    OracleRateConfig(Currency),
    ConversionRate(Currency),
    MerchantRateLimit(Address),
    CustomerLoyaltyBalance(Address),
    CustomerSpendLimit(Address),
    PaymentChannel(u64),
    PaymentChannelCounter,
    SplitConfig(u64),
    SweepRecipient,
    SweepCounter,
    SweepHistory(u64),
    RouteOptions(Address, Address),
    RelayerStipend(Address, Address),
    StreamingPaymentChannel(u64),
    StreamingPaymentChannelCounter,
    PrepaidVault(u64),
    PrepaidVaultCounter,
    PrepaidLiability(Address),
    TariffSchedule(u64),
    TariffScheduleCounter,
    SubscriptionTariff(u64),
}

#[derive(Clone)]
#[contracttype]
pub enum DataKey {
    Config(ConfigKey),
    Payment(PaymentKey),
    Subscription(SubscriptionKey),
    Feature(FeatureKey),
    Customer(CustomerDataKey),
    Merchant(MerchantDataKey),
    State(StateDataKey),
    StorefrontConfig(Address, Symbol),
    /// Isolated balance for (merchant, storefront_id, token), issue #428.
    StorefrontBalance(Address, Symbol, Address),
}

/// Protocol-level administrative and execution errors for PaymentContract.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum BasicError {
    /// Admin authentication required. The caller is not a registered admin.
    Unauthorized = 100,
    /// Payment metadata exceeds the maximum allowed size.
    MetadataTooLarge = 101,
    /// Payment notes exceed the maximum allowed size.
    NotesTooLarge = 102,
    /// Unsupported currency specified. Use XLM, USDC, USDT, BTC, or ETH.
    InvalidCurrency = 103,
    /// Batch size is invalid. Use a batch size between 1 and 100.
    InvalidBatchSize = 104,
    /// Some payments in the batch failed. Check individual payment statuses.
    BatchPartialFailure = 105,
    /// Rate limit exceeded for this address. Wait for the rate limit window to reset.
    RateLimitExceeded = 106,
    /// Daily volume limit exceeded. Wait for the next day or contact admin.
    DailyVolumeExceeded = 107,
    /// Address has been flagged for suspicious activity. Contact support to resolve.
    AddressFlagged = 108,
    /// Address is already flagged. No action needed.
    AddressAlreadyFlagged = 109,
    /// Payment amount exceeds the maximum allowed. Reduce payment amount.
    AmountExceedsLimit = 110,
    /// Multi-signature not initialized. Initialize multi-sig configuration first.
    MultiSigNotInitialized = 111,
    /// Not enough admin signatures. Collect the required number of admin signatures.
    InsufficientAdmins = 112,
    /// Caller is not an admin. Use an admin account.
    NotAnAdmin = 113,
    /// Admin has already approved this proposal. No action needed.
    AlreadyApproved = 114,
    /// Price oracle call failed. Retry or check oracle configuration.
    OracleCallFailed = 115,
    /// Contract is paused. Wait for the contract to be unpaused.
    ContractPaused = 116,
    /// This function is paused. Use an alternative function.
    FunctionPaused = 117,
    /// Tier threshold configuration is invalid. Fix tier threshold values.
    InvalidTierThresholds = 118,
    /// Oracle price feed is stale. Wait for the next oracle update.
    OracleFeedStale = 119,
    /// Oracle is not configured. Configure the oracle first.
    OracleNotConfigured = 120,
    /// Payment amount is invalid. Use a positive amount.
    InvalidAmount = 121,
    /// Verification level not found. Use a valid verification level.
    VerificationLevelNotFound = 122,
    /// Tier limits are not configured. Configure tier limits first.
    TierLimitsNotConfigured = 123,
    /// Invalid interval specified. Use a valid interval.
    InvalidInterval = 124,
    /// Invalid basis points value. Use bps between 0 and 10000.
    InvalidBps = 125,
    /// Schema is already at the target version. No migration needed.
    SchemaAlreadyAtTarget = 126,
    // Issue #88: a data migration step failed, so the schema version must
    // not be bumped (the whole transaction is reverted).
    SchemaMigrationFailed = 127,
    // Issue #3: a string field contains raw PII (email, phone, or tax ID)
    // that must not be stored on the immutable public ledger.
    PiiDetected = 128,
    /// A reentrant call was detected during a fund-moving entry point.
    ReentrantCallDetected = 129,
    /// `migrate_schema_step` was called with a batch size of 0.
    InvalidMigrationBatch = 130,
    /// A batched schema migration is running; state-changing entry points are blocked.
    MigrationInProgress = 131,
    /// Daily tier volume limit exceeded for this merchant.
    DailyTierLimitExceeded = 132,
}

/// Errors relating to payment lifecycle, settlement, and scheduling.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum PaymentError {
    /// Payment not found. Verify the payment ID.
    NotFound = 200,
    /// Payment is not in a valid status for this operation.
    InvalidStatus = 201,
    /// Payment has already been processed. No action needed.
    AlreadyProcessed = 202,
    /// Payment has expired. Create a new payment.
    Expired = 203,
    /// Payment has not expired yet. Wait for expiration.
    NotExpired = 204,
    /// Payment has no expiration set.
    NoExpiration = 205,
    /// Token transfer failed. Check token balance and allowances.
    TransferFailed = 206,
    /// Refund amount exceeds the original payment amount.
    RefundExceedsPayment = 207,
    /// Payment is not yet due. Wait for the scheduled time.
    NotYetDue = 208,
    /// Scheduled payment has been cancelled.
    ScheduledPaymentCancelled = 209,
    /// Metadata has already been set for this payment.
    MetadataAlreadySet = 210,
    /// Metadata not found for this payment.
    MetadataNotFound = 211,
    /// Hash mismatch. The provided hash does not match the stored hash.
    HashMismatch = 212,
    /// Payment has already been fully paid.
    AlreadyFullyPaid = 213,
    /// Installment amount exceeds the remaining balance.
    InstallmentExceedsRemaining = 214,
    /// Partial payment not found. Verify the partial payment ID.
    PartialPaymentNotFound = 215,
    /// Merchant rate limit exceeded. Wait for the rate limit window to reset.
    MerchantRateLimitExceeded = 216,
    /// Amount rate limit exceeded. Reduce the payment amount.
    AmountRateLimitExceeded = 217,
    /// Payout schedule not found. Configure a payout schedule first.
    PayoutScheduleNotFound = 218,
    /// Payout is not yet due. Wait for the scheduled time.
    PayoutNotYetDue = 219,
    /// Nothing to settle. The payment has no outstanding balance.
    NothingToSettle = 220,
    /// Billing overflow. The billing amount exceeds the maximum allowed.
    BillingOverflow = 221,
    /// Invalid line item. Check the line item data.
    InvalidLineItem = 222,
    /// Invalid scheduled time. Use a future timestamp.
    InvalidScheduleTime = 223,
    /// Token not allowed. Use an allowed token.
    TokenNotAllowed = 224,
    /// Payment is flagged during its finality window (#196). Clear or resolve the flag first.
    PaymentFlagged = 225,
    /// Payment is not flagged (#196).
    NotFlagged = 226,
    /// Caller is not the payer, risk oracle or emergency pauser (#196).
    NotAuthorizedChallenger = 227,
    /// The finality window for this settlement has already closed (#196).
    FinalityWindowClosed = 228,
    /// Invalid finality risk configuration (#196).
    InvalidFinalityRiskConfig = 229,
    /// Pre-authorization hold not found. Verify the auth ID (#426).
    PreAuthNotFound = 230,
    /// Pre-authorization has already been captured (#426).
    PreAuthAlreadyCaptured = 231,
    /// Pre-authorization has already been voided (#426).
    PreAuthAlreadyVoided = 232,
    /// Pre-authorization has expired (#426).
    PreAuthExpired = 233,
    /// Pre-authorization has not expired yet (#426).
    PreAuthNotExpired = 234,
    /// Capture amount exceeds the authorized maximum (#426).
    CaptureExceedsMax = 235,
    /// Capture amount must be strictly positive (#426).
    InvalidCaptureAmount = 236,
}

/// Errors relating to recurring subscription plans, dunning cycles, and billing.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum SubscriptionError {
    /// Subscription record was not found in storage. Resolution: verify subscription ID before executing operations.
    NotFound = 300,
    /// Subscription is not active (paused, cancelled, or expired). Resolution: resume or renew subscription first.
    PaymentNotDue = 302,
    /// Subscription charge attempted before the scheduled billing cycle date. Resolution: wait until next billing timestamp.
    NotActive = 301,
    /// Maximum permitted failed payment retry attempts reached. Resolution: cancel subscription or update payment method.
    MaxRetriesExceeded = 303,
    /// Subscription has reached its end timestamp or termination condition. Resolution: create a new subscription if desired.
    Ended = 304,
    /// Dunning record for tracking failed payment retries not found. Resolution: initialize dunning process on failed payment.
    DunningNotFound = 305,
    /// Operation requires active dunning status, but subscription is healthy. Resolution: verify subscription dunning status.
    NotInDunning = 306,
    /// Next automated retry attempt is not yet due. Resolution: wait until retry_interval has elapsed.
    RetryNotDue = 307,
    /// Dunning grace period expired without successful payment recovery. Resolution: cancel subscription and notify customer.
    GracePeriodExpired = 308,
    /// Payment retry attempted sooner than backoff interval allows. Resolution: obey retry backoff interval.
    RetryTooEarly = 309,
    /// Metered billing configuration record not found. Resolution: initialize metered subscription parameters first.
    MeteredNotFound = 310,
    /// Invoiced usage or charge would breach configured billing cap. Resolution: increase billing cap or throttle usage.
    BillingCapExceeded = 311,
    /// Subscription group ID not found in storage. Resolution: register subscription group before adding members.
    GroupNotFound = 312,
    /// Customer is already a member of this subscription group. Resolution: cannot add duplicate member to group.
    AlreadyInGroup = 313,
    /// Subscription group has reached its maximum permitted member capacity. Resolution: upgrade group tier or remove members.
    GroupSizeLimitExceeded = 314,
    /// Free trial period has elapsed and requires standard billing activation. Resolution: convert to paid subscription plan.
    TrialExpired = 315,
    /// Requested trial duration exceeds protocol maximum trial period. Resolution: configure trial duration within allowed bounds.
    MaxTrialDurationExceeded = 316,
    /// The merchant for this subscription is currently paused. Resolution: unpause merchant before charging subscribers.
    MerchantPaused = 317,
    /// Metered subscription units consumed exceed period usage cap. Resolution: reset billing period or increase unit cap.
    UsageCapExceeded = 318,
    /// The required trial conversion notice has not been emitted.
    TrialNoticeMissing = 319,
    /// The current time is outside the trial conversion notice window.
    InvalidTrialNoticeWindow = 320,
    /// The proposed conversion amount exceeds customer-authorized consent.
    TrialPriceConsentRequired = 321,
    /// Usage can no longer be reported for the trial conversion grace period.
    TrialUsageWindowClosed = 322,
    /// A trial conversion notice has already been emitted.
    TrialNoticeAlreadyEmitted = 323,
}

/// Errors relating to multi-sig administrative proposals and voting.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum ProposalError {
    /// Proposal ID was not found in storage. Resolution: verify proposal ID or create a new proposal.
    NotFound = 400,
    /// Proposal has passed its expiration deadline (proposal_ttl). Resolution: re-propose with a fresh proposal window.
    Expired = 401,
    /// Proposal has already been executed on-chain. Resolution: no-op; proposal action is already completed.
    AlreadyExecuted = 402,
    /// Required approval threshold not reached among admins. Resolution: collect remaining required admin signatures.
    ThresholdNotMet = 403,
    /// Action amount or sensitivity requires multi-sig proposal workflow. Resolution: submit proposal via propose_admin_action().
    RequiresMultiSig = 404,
    /// Total approvals collected is less than required multi-sig threshold. Resolution: wait for remaining admin approvals.
    InsufficientApprovals = 405,
    /// Proposal is no longer valid due to ledger timestamp exceeding expires_at. Resolution: submit new proposal.
    ProposalExpired = 406,
}

/// Errors relating to specialized features (escrow bridging, payment channels, split payouts, loyalty, limits).
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum FeatureError {
    /// Escrow mapping not found. Create the escrow mapping first.
    EscrowMappingNotFound = 500,
    /// Escrow bridge operation failed. Retry or check bridge configuration.
    EscrowBridgeFailed = 501,
    /// Fee configuration not found. Configure fees first.
    FeeConfigNotFound = 502,
    /// Insufficient fees accumulated. Wait for more fees to accumulate.
    InsufficientFees = 503,
    /// Condition not met. Fulfill the required condition.
    ConditionNotMet = 504,
    /// Condition has already been evaluated. No action needed.
    ConditionAlreadyEvaluated = 505,
    /// Auto-escrow rule not found. Configure the rule first.
    AutoEscrowRuleNotFound = 506,
    /// Auto-escrow amount is below the minimum threshold.
    AutoEscrowBelowMinimum = 507,
    /// Auto-escrow has already been triggered. No action needed.
    AutoEscrowAlreadyTriggered = 508,
    /// Condition evaluation failed. Check the condition configuration.
    ConditionEvaluationFailed = 509,
    /// Condition not met at runtime. Check the condition logic.
    ConditionRuntimeNotMet = 510,
    /// Invalid fee configuration. Fix the fee config values.
    InvalidFeeConfig = 511,
    /// Payment channel not found. Verify the channel ID.
    ChannelNotFound = 512,
    /// Invalid signature. The signature does not match the expected value.
    InvalidSignature = 513,
    /// Invalid nonce. Use a nonce greater than the current sequence.
    InvalidNonce = 514,
    /// Payment channel is closed. Open a new channel.
    ChannelClosed = 515,
    /// Payment channel has expired. Open a new channel.
    ChannelExpired = 516,
    /// Payment channel has not expired yet. Wait for expiration.
    ChannelNotExpired = 517,
    /// Invalid split shares. The shares do not sum to 100%.
    InvalidSplitShares = 518,
    /// Too many recipients. Reduce the number of recipients.
    TooManyRecipients = 519,
    /// Invalid counterparty. Use a valid counterparty address.
    InvalidCounterparty = 540,
    /// Split configuration not found. Configure splitting first.
    SplitConfigNotFound = 520,
    /// Split has already been executed. No action needed.
    SplitAlreadyExecuted = 521,
    /// Loyalty program not configured. Configure loyalty first.
    LoyaltyNotConfigured = 522,
    /// Insufficient loyalty points. Earn more points first.
    InsufficientPoints = 523,
    /// Loyalty points have expired. Earn new points.
    PointsExpired = 524,
    /// No fees to sweep. Accumulate fees first.
    NothingToSweep = 525,
    /// Sweep recipient not set. Set the sweep recipient first.
    SweepRecipientNotSet = 526,
    /// Spend limit exceeded. Reduce the payment amount or increase the limit.
    SpendLimitExceeded = 527,
    /// Spend limit not configured. Configure spend limits first.
    SpendLimitNotConfigured = 528,
    /// Settlement not ready. Wait for settlement conditions to be met.
    SettlementNotReady = 529,
    /// Finality configuration not found. Configure finality first.
    FinalityConfigNotFound = 530,
    /// Settlement has already been finalized. No action needed.
    SettlementAlreadyFinalized = 531,
    /// Rebate threshold not met. Increase the payment amount.
    RebateThresholdNotMet = 532,
    /// Rebate has already been claimed. No action needed.
    RebateAlreadyClaimed = 533,
    /// Rebate configuration not found. Configure rebates first.
    RebateConfigNotFound = 534,
    /// Forward configuration not found. Configure forwarding first.
    ForwardConfigNotFound = 535,
    /// Forward loop detected. Check the forwarding configuration.
    ForwardLoop = 536,
    /// Invalid forward basis points. Use bps between 0 and 10000.
    InvalidForwardBps = 537,
    /// Sender is the recipient. Use a different recipient.
    SenderIsRecipient = 538,
    /// Amount is below the minimum split amount. Increase the amount.
    BelowMinSplitAmount = 539,
    /// Balance sum mismatch. The settlement amounts do not sum to the deposit.
    BalanceSumMismatch = 541,
    InsufficientBalanceForSweep = 542,
    /// Structuring / smurfing detected: cumulative payment volume within the rolling window
    /// exceeds the large-payment threshold. Split the transaction or wait for the window to reset.
    StructuringDetected = 543,
    /// Rebate pool not found.
    RebatePoolNotFound = 548,
    /// Rebate pool has not expired yet.
    RebatePoolNotExpired = 549,
    /// Invalid or tampered rebate Merkle proof.
    InvalidRebateProof = 550,
    /// Rebate claim index already claimed.
    RebateClaimed = 551,
    /// Rebate pool has insufficient unclaimed funds.
    RebatePoolInsufficientFunds = 552,
    /// Prepaid vault not found.
    PrepaidVaultNotFound = 544,
    /// Prepaid vault transfer is not allowed.
    PrepaidVaultNotTransferable = 545,
    /// Prepaid vault has insufficient balance.
    PrepaidVaultInsufficientBalance = 546,
    /// Prepaid vault is expired.
    PrepaidVaultExpired = 547,
    /// Prepaid vault merchant restriction mismatch.
    PrepaidVaultMerchantMismatch = 548,
    /// Token lifecycle transition is invalid for the token's current status.
    InvalidTokenLifecycleTransition = 544,
    /// Token still has outstanding on-chain liabilities and cannot be removed.
    TokenStillHasLiabilities = 545,
    /// Token removal or reactivation requires explicit multisig approval.
    TokenLifecycleRequiresMultiSig = 546,
    /// Insufficient or invalid multisig approvals supplied for a token lifecycle override.
    InvalidTokenLifecycleApprovals = 547,
}

/// Issue #428: storefront sub-ledger errors. Kept in a separate enum because
/// Soroban caps each `#[contracterror]` enum at 50 variants.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum StorefrontError {
    /// Storefront is not registered under this merchant.
    NotFound = 600,
    /// Storefront is deactivated; incoming payments are rejected.
    Inactive = 601,
    /// Merchant has reached the maximum number of storefronts.
    LimitExceeded = 602,
    /// Storefront ID is already registered under this merchant.
    AlreadyExists = 603,
    /// Storefront has less than the requested sweep amount.
    InsufficientBalance = 604,
    /// Sweep amount must be positive.
    InvalidAmount = 605,
}

/// Issue #427: time-of-use tariff errors.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
#[contracterror]
pub enum TariffError {
    /// Bands must be bounded, disjoint, and cover [0, 1440) exactly once.
    InvalidSchedule = 700,
    /// Schedule not found or no longer active.
    ScheduleNotFound = 701,
    /// Tariff cannot reprice usage already reported in the current cycle.
    NotAttachable = 702,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Basic(BasicError),
    Payment(PaymentError),
    Subscription(SubscriptionError),
    Proposal(ProposalError),
    Feature(FeatureError),
    Storefront(StorefrontError),
    Tariff(TariffError),
}

impl Error {
    /// Converts this error variant to its raw `u32` discriminant for Soroban's
    /// `InvokeError` compatibility.
    ///
    /// # Returns
    /// The `u32` discriminant corresponding to this error variant.
    pub fn to_u32(&self) -> u32 {
        match self {
            Error::Basic(e) => *e as u32,
            Error::Payment(e) => *e as u32,
            Error::Subscription(e) => *e as u32,
            Error::Proposal(e) => *e as u32,
            Error::Feature(e) => *e as u32,
            Error::Storefront(e) => *e as u32,
            Error::Tariff(e) => *e as u32,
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
            if code >= 600 && code <= 605 {
                return Ok(Error::Storefront(unsafe { core::mem::transmute(code) }));
            }
            if code >= 700 && code <= 702 {
                return Ok(Error::Tariff(unsafe { core::mem::transmute(code) }));
            }
            if code >= 500 && code <= 552 {
            if code >= 500 && code <= 548 {
                return Ok(Error::Feature(unsafe { core::mem::transmute(code) }));
            }
            if code >= 400 && code <= 406 {
                return Ok(Error::Proposal(unsafe { core::mem::transmute(code) }));
            }
            if code >= 300 && code <= 323 {
                return Ok(Error::Subscription(unsafe { core::mem::transmute(code) }));
            }
            if code >= 200 && code <= 236 {
                return Ok(Error::Payment(unsafe { core::mem::transmute(code) }));
            }
            if code >= 100 && code <= 132 {
                return Ok(Error::Basic(unsafe { core::mem::transmute(code) }));
            }
        }
        Err(error)
    }
}

// impl FromVal<Env, Error> for Val {
//     fn from_val(env: &Env, v: &Error) -> Self {
//         soroban_sdk::Error::from(v).into_val(env)
//     }
// }

impl TryFromVal<Env, Val> for Error {
    type Error = soroban_sdk::ConversionError;
    fn try_from_val(env: &Env, val: &Val) -> Result<Self, Self::Error> {
        let error: soroban_sdk::Error =
            soroban_sdk::Error::try_from_val(env, val).map_err(|_| soroban_sdk::ConversionError)?;
        Error::try_from(error).map_err(|_| soroban_sdk::ConversionError)
    }
}

// Core payment data keys (≤50 variants for Soroban XDR spec limit)

// Customer-specific data keys
#[derive(Clone)]
#[contracttype]
pub enum CustomerDataKey {
    Payments(Address, u64),
    PaymentCount(Address),
    Subscriptions(Address, u64),
    SubscriptionCount(Address),
    Analytics(Address),
    RateLimit(Address),
    FlagReason(Address),
    Allowlist(Address),
    FeeWaiver(Address),
    MerchantVolume(Address, Address),
    MerchantList(Address, u64),
    MerchantCount(Address),
    MonthlyVolume(Address, u64),
    HourCount(Address, u32),
    /// Waived-transaction counter per promotional campaign and customer address.
    FeeWaiverUses(u64, Address),
    /// Rolling velocity-window start timestamp for structuring detection.
    VelocityWindowStart(Address),
    /// Accumulated volume within the rolling velocity window.
    VelocityWindowVolume(Address),
}

// Merchant-specific data keys
#[derive(Clone)]
#[contracttype]
pub enum MerchantDataKey {
    Payments(Address, u64),
    PaymentCount(Address),
    Subscriptions(Address, u64),
    SubscriptionCount(Address),
    Analytics(Address),
    FeeRecord(Address),
    AnalyticsBucket(Address, u64),
    GlobalList(u64),
    PayoutSchedule(Address),
    RebateAccrual(Address),
    PendingSettlementCount(Address),
    PendingSettlementIndex(Address, u64),
    VerificationLevel(Address),
    VerificationTierLimit(MerchantVerificationLevel),
    MerchantPaymentsPage(Address, u64),
    MerchantPaused(Address),
    MerchantActiveSubscriptions(Address, u64),
    MerchantActiveSubscriptionCount(Address),
    ActiveSubscriptionIndex(u64),
    // Issue #23: 24-hour aggregate transaction volume per merchant, bucketed by day
    DailyVolume(Address, u64),
    // Issue #428: storefront cap and payment→storefront routing.
    StorefrontCount(Address),
    StorefrontPayment(u64),
}

// State and proposal data keys
#[derive(Clone)]
#[contracttype]
pub enum StateDataKey {
    DunningState(u64),
    EscrowedPayment(u64),
    EscrowedPaymentDispute(u64),
    ConditionalPayment(u64),
    ScheduledPayment(u64),
    AdminProposal(String),
    LargePaymentProposal(u64),
    PauseHistoryEntry(u64),
    PauseHistoryCount,
    // Auto-escrow
    AutoEscrowRule(Address),
    AutoEscrowTriggered(u64),
    PartialPaymentRecord(u64, u32), // payment_id, installment_number
    SettlementFinalized(u64),
    ScheduledPaymentCounter,
    // Pre-authorization holds (#426)
    PreAuth(u64),
    PreAuthCounter,
    RebatePool(u64),
    RebatePoolCounter,
    RebateClaimedBitmap(u64, u32),
}

#[derive(Clone)]
#[contracttype]
pub struct PayoutSchedule {
    pub merchant: Address,
    pub token: Address,
    pub frequency: PayoutFrequency,
    pub next_payout_at: u64,
    pub accumulated: i128,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum PaymentStatus {
    Pending,
    Completed,
    Refunded,
    PartialRefunded,
    Cancelled,
}

/// Lifecycle status of a pre-authorization hold (#426).
#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum PreAuthStatus {
    /// Funds are locked in the contract awaiting capture or void.
    Authorized,
    /// A partial or full capture has been settled; remainder refunded.
    Captured,
    /// The hold was voided and all locked funds returned to the customer.
    Voided,
    /// The hold expired without capture; funds released back to the customer.
    Expired,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum SubscriptionStatus {
    Active,
    Paused,
    Cancelled,
    Expired,
    InDunning,
    Suspended,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum ConditionType {
    TimestampAfter(u64),
    TimestampBefore(u64),
    OraclePrice(Address, String, i128, PriceComparison),
    CrossContractState(Address, BytesN<32>),
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub enum PriceComparison {
    GreaterThan,
    LessThan,
    EqualTo,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct SubscriptionTrialData {
    pub period_seconds: u64,
    pub ends_at: u64,
    pub converted: bool,
    pub locked_conversion_amount: i128,
    pub notice_emitted_at: Option<u64>,
    pub min_notice_lead_secs: u64,
    pub post_trial_cancel_grace_secs: u64,
    pub conversion_charge_amount: Option<i128>,
    pub conversion_charged_at: Option<u64>,
    pub post_conversion_usage_units: u64,
    pub conversion_charge_reversed: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct SubscriptionPauseData {
    pub last_paused_at: u64,
    pub total_pause_duration: u64,
    pub proration_enabled: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct Subscription {
    pub id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub currency: Currency,
    pub interval: u64, // seconds between payments
    pub duration: u64, // total seconds the subscription lives (0 = indefinite)
    pub status: SubscriptionStatus,
    pub created_at: u64,
    pub next_payment_at: u64,
    pub ends_at: u64,       // 0 = no hard end
    pub payment_count: u64, // successful executions so far
    pub retry_count: u64,   // consecutive failed attempts on current cycle
    pub max_retries: u64,   // max retries before marking failed cycle skipped
    pub metadata: String,
    pub trial_data: SubscriptionTrialData,
    pub pause_data: SubscriptionPauseData,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TestError {
    PaymentNotFound = 1,
    InvalidStatus = 2,
    AlreadyProcessed = 3,
    Unauthorized = 4,
    PaymentExpired = 5,
    NotExpired = 6,
    NoExpiration = 7,
    TransferFailed = 8,
    MetadataTooLarge = 9,
    NotesTooLarge = 10,
    InvalidCurrency = 11,
    RefundExceedsPayment = 12,
    SubscriptionNotFound = 13,
    SubscriptionNotActive = 14,
    PaymentNotDue = 15,
    MaxRetriesExceeded = 16,
    SubscriptionEnded = 17,
    InvalidBatchSize = 18,
    BatchPartialFailure = 19,
    RateLimitExceeded = 20,
    DailyVolumeExceeded = 21,
    AddressFlagged = 60,
    AddressAlreadyFlagged = 61,
    AmountExceedsLimit = 23,
    DunningNotFound = 24,
    SubscriptionNotInDunning = 25,
    RetryNotDue = 26,
    GracePeriodExpired = 27,
    EscrowMappingNotFound = 28,
    EscrowBridgeFailed = 29,
    MultiSigNotInitialized = 30,
    ProposalNotFound = 31,
    ProposalExpired = 32,
    ProposalAlreadyExecuted = 33,
    MultiSigThresholdNotMet = 34,
    InsufficientAdmins = 35,
    NotAnAdmin = 36,
    AlreadyApproved = 37,
    FeeConfigNotFound = 38,
    InsufficientFees = 39,
    ConditionNotMet = 40,
    ConditionAlreadyEvaluated = 41,
    OracleCallFailed = 42,
    ContractPaused = 43,
    FunctionPaused = 44,
    InvalidTierThresholds = 45,
    AutoEscrowRuleNotFound = 46,
    AutoEscrowBelowMinimum = 47,
    AutoEscrowAlreadyTriggered = 48,
    PaymentNotYetDue = 54,
    ScheduledPaymentCancelled = 55,
    OracleFeedStale = 58,
    OracleNotConfigured = 59,
    ConditionEvaluationFailed = 62,
    ConditionRuntimeNotMet = 63,
    RetryTooEarly = 56,
    PaymentRequiresMultiSig = 64,
    InsufficientPaymentApprovals = 65,
    PaymentProposalExpired = 66,
    MetadataAlreadySet = 67,
    MetadataNotFound = 68,
    HashMismatch = 69,
    PaymentAlreadyFullyPaid = 52,
    InstallmentExceedsRemaining = 53,
    PartialPaymentNotFound = 70,
    MerchantRateLimitExceeded = 50,
    AmountRateLimitExceeded = 51,
    InvalidFeeConfig = 71,
    InvalidAmount = 72,
    ChannelNotFound = 73,
    InvalidSignature = 74,
    InvalidNonce = 75,
    ChannelClosed = 76,
    ChannelExpired = 77,
    ChannelNotExpired = 78,
    MeteredSubscriptionNotFound = 79,
    BillingCapExceeded = 80,
    InvalidSplitShares = 85,
    TooManyRecipients = 86,
    SplitConfigNotFound = 87,
    SplitAlreadyExecuted = 88,
    LoyaltyNotConfigured = 100,
    InsufficientPoints = 101,
    PointsExpired = 102,
    // Fee sweep (#216)
    NothingToSweep = 114,
    SweepRecipientNotSet = 115,
    // Customer spend limits (#217)
    SpendLimitExceeded = 116,
    SpendLimitNotConfigured = 117,
    // Subscription groups (#218)
    GroupNotFound = 118,
    SubscriptionAlreadyInGroup = 119,
    GroupSizeLimitExceeded = 120,
    // Finality delay (#219)
    SettlementNotReady = 121,
    FinalityConfigNotFound = 122,
    SettlementAlreadyFinalized = 123,
    VerificationLevelNotFound = 95,
    TierLimitsNotConfigured = 96,
    // Fee rebate programme
    RebateThresholdNotMet = 106,
    RebateAlreadyClaimed = 107,
    RebateConfigNotFound = 108,
    PayoutScheduleNotFound = 89,
    PayoutNotYetDue = 90,
    NothingToSettle = 91,
    // Payment forwarding (#220)
    ForwardConfigNotFound = 109,
    ForwardLoop = 110,
    InvalidForwardBps = 111,
    // Arithmetic safety
    BillingOverflow = 124,
    InvalidInterval = 125,
}

// Manual trait implementations replacing #[contracterror] (105 variants exceed the 50-variant XDR spec limit)
// impl From<Error> for soroban_sdk::Error {
//     #[inline(always)]
//     fn from(val: Error) -> soroban_sdk::Error {
//         <_ as From<&Error>>::from(&val)
//     }
// }
// impl From<&Error> for soroban_sdk::Error {
//     #[inline(always)]
//     fn from(val: &Error) -> soroban_sdk::Error {
//         soroban_sdk::Error::from_contract_error(*val.to_u32())
//     }
// }
// impl TryFrom<soroban_sdk::Error> for Error {
//     type Error = soroban_sdk::Error;
//     #[inline(always)]
//     fn try_from(error: soroban_sdk::Error) -> Result<Self, soroban_sdk::Error> {
//         if error.is_type(soroban_sdk::xdr::ScErrorType::Contract) {
//             let code = error.get_code();
//             if matches!(code, 1..=21 | 23..=48 | 50..=56 | 58..=80 | 85..=91 | 95..=96 | 100..=102 | 106..=111 | 114..=125)
//             {
//                 // SAFETY: Error is #[repr(u32)] and all valid discriminants are covered by the matches! guard above
//                 Ok(unsafe { core::mem::transmute::<u32, Error>(code) })
//             } else {
//                 Err(error)
//             }
//         } else {
//             Err(error)
//         }
//     }
// }
impl TryFrom<&soroban_sdk::Error> for Error {
    type Error = soroban_sdk::Error;
    #[inline(always)]
    fn try_from(error: &soroban_sdk::Error) -> Result<Self, soroban_sdk::Error> {
        <_ as TryFrom<soroban_sdk::Error>>::try_from(*error)
    }
}
impl From<Error> for soroban_sdk::InvokeError {
    #[inline(always)]
    fn from(val: Error) -> soroban_sdk::InvokeError {
        <_ as From<&Error>>::from(&val)
    }
}
// impl From<&Error> for soroban_sdk::InvokeError {
//     #[inline(always)]
//     fn from(val: &Error) -> soroban_sdk::InvokeError {
//         soroban_sdk::InvokeError::Contract(*val as u32)
//     }
// }

impl From<&Error> for soroban_sdk::InvokeError {
    fn from(e: &Error) -> Self {
        soroban_sdk::InvokeError::Contract(e.to_u32())
    }
}

impl TryFrom<soroban_sdk::InvokeError> for Error {
    type Error = soroban_sdk::InvokeError;
    #[inline(always)]
    fn try_from(error: soroban_sdk::InvokeError) -> Result<Self, soroban_sdk::InvokeError> {
        match error {
            soroban_sdk::InvokeError::Abort => Err(error),
            soroban_sdk::InvokeError::Contract(code) => {
                soroban_sdk::Error::from_contract_error(code)
                    .try_into()
                    .map_err(|_| error)
            }
        }
    }
}
impl TryFrom<&soroban_sdk::InvokeError> for Error {
    type Error = soroban_sdk::InvokeError;
    #[inline(always)]
    fn try_from(error: &soroban_sdk::InvokeError) -> Result<Self, soroban_sdk::InvokeError> {
        <_ as TryFrom<soroban_sdk::InvokeError>>::try_from(*error)
    }
}
// impl soroban_sdk::TryFromVal<soroban_sdk::Env, soroban_sdk::Val> for Error {
//     type Error = soroban_sdk::ConversionError;
//     #[inline(always)]
//     fn try_from_val(
//         env: &soroban_sdk::Env,
//         val: &soroban_sdk::Val,
//     ) -> Result<Self, soroban_sdk::ConversionError> {
//         use soroban_sdk::TryIntoVal;
//         let error: soroban_sdk::Error = val.try_into_val(env)?;
//         error.try_into().map_err(|_| soroban_sdk::ConversionError)
//     }
// }
impl soroban_sdk::TryFromVal<soroban_sdk::Env, Error> for soroban_sdk::Val {
    type Error = soroban_sdk::ConversionError;
    #[inline(always)]
    fn try_from_val(
        _env: &soroban_sdk::Env,
        val: &Error,
    ) -> Result<Self, soroban_sdk::ConversionError> {
        let error: soroban_sdk::Error = val.into();
        Ok(error.into())
    }
}
impl soroban_sdk::TryFromVal<soroban_sdk::Env, &Error> for soroban_sdk::Val {
    type Error = soroban_sdk::ConversionError;
    #[inline(always)]
    fn try_from_val(
        env: &soroban_sdk::Env,
        val: &&Error,
    ) -> Result<Self, soroban_sdk::ConversionError> {
        <_ as soroban_sdk::TryFromVal<soroban_sdk::Env, Error>>::try_from_val(env, *val)
    }
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentCreated {
    pub payment_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorefrontPaymentCreated {
    pub payment_id: u64,
    pub merchant: Address,
    pub storefront_id: Symbol,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorefrontBalanceSwept {
    pub merchant: Address,
    pub storefront_id: Symbol,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TariffScheduleCreated {
    pub schedule_id: u64,
    pub merchant: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TariffAttached {
    pub subscription_id: u64,
    pub schedule_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TouUsageReported {
    pub subscription_id: u64,
    pub units: u64,
    pub cost: i128,
    pub band_start_minute_utc: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentCompleted {
    pub payment_id: u64,
    pub merchant: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentRefunded {
    pub payment_id: u64,
    pub customer: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentCancelled {
    pub payment_id: u64,
    pub cancelled_by: Address,
    pub timestamp: u64,
}

// ── Pre-authorization hold events (#426) ────────────────────────────────────

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreAuthCreated {
    pub auth_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub token: Address,
    pub max_amount: i128,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreAuthCaptured {
    pub auth_id: u64,
    pub merchant: Address,
    pub capture_amount: i128,
    pub fee_amount: i128,
    pub refund_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreAuthVoided {
    pub auth_id: u64,
    pub voided_by: Address,
    pub refund_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentAddonRouted {
    pub payment_id: u64,
    pub beneficiary: Address,
    pub token: Address,
    pub addon_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentExpired {
    pub payment_id: u64,
    pub customer: Address,
    pub refunded_amount: i128,
    pub expired_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenDeprecated {
    pub token: Address,
    pub reason: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenRemoved {
    pub token: Address,
    pub forced: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TokenReactivated {
    pub token: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstallmentPaid {
    pub payment_id: u64,
    pub installment_number: u32,
    pub amount: i128,
    pub remaining: i128,
    pub payer: Address,
    pub paid_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentFullyPaid {
    pub payment_id: u64,
    pub total_installments: u32,
    pub completed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowedPaymentCreated {
    pub payment_id: u64,
    pub escrow_id: u64,
    pub escrow_contract: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowedPaymentCompleted {
    pub payment_id: u64,
    pub escrow_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowedPaymentCancelled {
    pub payment_id: u64,
    pub escrow_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EscrowedPaymentDisputed {
    pub payment_id: u64,
    pub raised_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentDisputeResolved {
    pub payment_id: u64,
    pub favor_customer: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionCreated {
    pub subscription_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub interval: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecurringPaymentExecuted {
    pub subscription_id: u64,
    pub payment_count: u64,
    pub amount: i128,
    pub next_payment_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecurringPaymentFailed {
    pub subscription_id: u64,
    pub retry_count: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionCancelled {
    pub subscription_id: u64,
    pub cancelled_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RiskFeeApplied {
    pub payment_id: u64,
    pub base_fee_bps: u32,
    pub risk_surcharge_bps: u32,
    pub total_fee_bps: u32,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentChannel {
    pub channel_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub token: Address,
    pub deposited: i128,
    pub settled: i128,
    pub settled_nonce: u64,
    pub open: bool,
    pub expires_at: u64,
    pub customer_pk: BytesN<32>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct StreamingPaymentChannel {
    pub channel_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub token: Address,
    pub deposited: i128,
    pub claimed: i128,
    pub flow_rate_per_sec: i128,
    pub start_ts: u64,
    pub stop_ts: u64,
    pub open: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct MeteredSubscription {
    pub subscription_id: u64,
    pub merchant: Address,
    pub customer: Address,
    pub token: Address,
    pub price_per_unit: i128,
    pub unit_name: String,
    pub accumulated_units: u64,
    pub billing_cap: Option<i128>,
    pub last_reset_at: u64,
    pub max_units_per_period: Option<u64>,
    /// TOU-accrued cost for the current cycle; 0 when no tariff is attached.
    pub accumulated_cost: i128,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct StorefrontConfig {
    pub storefront_id: Symbol,
    pub parent_merchant: Address,
    pub payout_destination: Address,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct StorefrontPaymentRoute {
    pub parent_merchant: Address,
    pub storefront_id: Symbol,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct TariffBand {
    pub start_minute_utc: u32,
    pub end_minute_utc: u32,
    pub rate_per_unit: i128,
    pub weekend_discount_bps: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct TariffSchedule {
    pub schedule_id: u64,
    pub bands: Vec<TariffBand>,
    pub effective_from: u64,
    pub active: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct SplitRecipient {
    pub address: Address,
    pub share_bps: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentSplitConfig {
    pub payment_id: u64,
    pub recipients: Vec<SplitRecipient>,
    pub executed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct PaymentForwardConfig {
    pub merchant: Address,
    pub forward_to: Address,
    pub forward_bps: u32,
    pub active: bool,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelOpened {
    pub channel_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelToppedUp {
    pub channel_id: u64,
    pub amount: i128,
    pub new_deposited: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelSettled {
    pub channel_id: u64,
    pub merchant_amount: i128,
    pub customer_refund: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelExpiredClosed {
    pub channel_id: u64,
    pub refunded_to: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrepaidVaultDeposited {
    pub vault_id: u64,
    pub funder: Address,
    pub beneficiary: Address,
    pub token: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrepaidVaultSpent {
    pub vault_id: u64,
    pub owner: Address,
    pub merchant: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrepaidVaultWithdrawn {
    pub vault_id: u64,
    pub owner: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PrepaidVaultTransferred {
    pub vault_id: u64,
    pub from: Address,
    pub to: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageReported {
    pub subscription_id: u64,
    pub units: u64,
    pub accumulated: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MeteredBillingExecuted {
    pub subscription_id: u64,
    pub amount: i128,
    pub units_billed: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BillingCapReached {
    pub subscription_id: u64,
    pub cap: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionPaused {
    pub subscription_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionResumed {
    pub subscription_id: u64,
    pub next_payment_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionResumedProrated {
    pub subscription_id: u64,
    pub pause_duration: u64,
    pub new_next_billing_date: u64,
    pub prorated_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialStarted {
    pub subscription_id: u64,
    pub trial_ends_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialConverted {
    pub subscription_id: u64,
    pub converted_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialConversionNoticeEmitted {
    pub subscription_id: u64,
    pub conversion_amount: i128,
    pub notice_emitted_at: u64,
    pub trial_ends_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialConversionChargeReversed {
    pub subscription_id: u64,
    pub amount: i128,
    pub reversed_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialConversionUsageReported {
    pub subscription_id: u64,
    pub units: u64,
    pub accumulated_units: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrialCancelled {
    pub subscription_id: u64,
    pub cancelled_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddressFlagged {
    pub address: Address,
    pub reason: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AddressUnflagged {
    pub address: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RateLimitBreached {
    pub address: Address,
    pub payment_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionEnteredDunning {
    pub subscription_id: u64,
    pub attempt: u32,
    pub next_retry_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DunningRetryScheduled {
    pub subscription_id: u64,
    pub retry_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubscriptionSuspended {
    pub subscription_id: u64,
    pub reason: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DunningResolved {
    pub subscription_id: u64,
    pub resolved_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct RateLimitConfig {
    pub max_payments_per_window: u32,
    pub window_duration: u64,
    pub max_payment_amount: i128,
    pub max_daily_volume: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct AddressRateLimit {
    pub address: Address,
    pub payment_count: u32,
    pub window_start: u64,
    pub daily_volume: i128,
    pub last_payment_at: u64,
    pub flagged: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantRateLimit {
    pub merchant: Address,
    pub max_transactions_per_hour: u32,
    pub max_amount_per_hour: i128,
    pub current_transactions: u32,
    pub current_amount: i128,
    pub window_start: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum MerchantVerificationLevel {
    Unverified,
    Basic,
    Standard,
    Premium,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub struct VerificationTierLimits {
    pub level: MerchantVerificationLevel,
    pub tx_per_period: u32,
    pub volume_limit: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct DunningConfig {
    pub initial_backoff_seconds: u64,
    pub max_retries: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct DunningState {
    pub subscription_id: u64,
    pub retry_count: u32,
    pub next_retry_at: u64,
    pub backoff_seconds: u64,
    pub max_retries: u32,
    pub last_failed_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct PartialPaymentRecord {
    pub payment_id: u64,
    pub installment_number: u32,
    pub amount_paid: i128,
    pub total_amount: i128,
    pub remaining: i128,
    pub paid_at: u64,
    pub payer: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct Payment {
    pub id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub currency: Currency,
    pub status: PaymentStatus,
    pub created_at: u64,
    pub expires_at: u64,
    pub metadata: String,
    pub notes: String,
    pub refunded_amount: i128,
}

/// Pre-authorization hold record (#426).
///
/// Reserves `max_amount` of the customer's tokens inside the contract. A
/// later `capture_payment` settles only the consumed `captured_amount` (net of
/// protocol fee) and atomically refunds the remainder. `void_authorization`
/// releases the full hold.
#[derive(Clone)]
#[contracttype]
pub struct PreAuthPayment {
    /// Unique identifier returned by `authorize_payment`.
    pub auth_id: u64,
    /// The customer whose tokens are locked.
    pub customer: Address,
    /// The merchant authorised to capture from the hold.
    pub merchant: Address,
    /// The token whose `max_amount` was locked.
    pub token: Address,
    /// Maximum amount reserved upfront.
    pub max_amount: i128,
    /// Amount actually captured (0 until `capture_payment` runs).
    pub captured_amount: i128,
    /// Protocol fee charged on `captured_amount` only, never `max_amount`.
    pub fee_amount: i128,
    /// Ledger timestamp after which the hold may be expired/reclaimed.
    pub expires_at: u64,
    /// Ledger timestamp the hold was created.
    pub created_at: u64,
    /// Current lifecycle state.
    pub status: PreAuthStatus,
    /// Arbitrary merchant/customer reference string.
    pub metadata: String,
}

#[derive(Clone)]
#[contracttype]
pub struct EphemeralInvoiceRoute {
    pub ephemeral_invoice_commitment: BytesN<32>,
}

/// Issue #70: primitive-only cross-contract verification result consumed by the
/// refund contract. Deliberately contains no `PaymentStatus` or `Payment` field
/// so a schema change on this side cannot break decoding on the other side.
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct PaymentVerification {
    /// `false` when the payment contract is paused and therefore cannot vouch
    /// for any state. Callers must treat this as a hard failure.
    pub payment_contract_available: bool,
    /// The payment ID resolves to a stored payment.
    pub exists: bool,
    /// The stored payment's status is `Completed`.
    pub is_completed: bool,
    /// The stored payment belongs to the queried customer.
    pub owned_by_customer: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowedPayment {
    pub payment_id: u64,
    pub escrow_id: u64,
    pub escrow_contract: Address,
    pub auto_release_on_complete: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct EscrowedPaymentDispute {
    pub payment_id: u64,
    pub raised_by: Address,
    pub reason: String,
    pub raised_at: u64,
    pub resolved: bool,
    pub resolved_at: Option<u64>,
    pub favor_customer: Option<bool>,
}

#[derive(Clone)]
#[contracttype]
pub struct ConditionalPayment {
    pub payment_id: u64,
    pub condition: ConditionType,
    pub condition_met: bool,
    pub evaluated_at: Option<u64>,
}

#[derive(Clone)]
#[contracttype]
pub struct AutoEscrowRule {
    pub merchant: Address,
    pub escrow_bps: u32,
    pub min_amount: i128,
    pub token: Address,
    pub active: bool,
    pub escrow_contract: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct ScheduledPayment {
    pub payment_id: u64,
    pub customer: Address,
    pub merchant: Address,
    pub token: Address,
    pub amount: i128,
    pub scheduled_at: u64,
    pub executed: bool,
    pub cancelled: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct OracleRateConfig {
    pub oracle_address: Address,
    pub currency: Currency,
    pub price_feed_id: BytesN<32>,
    pub max_staleness_seconds: u64,
    pub enabled: bool,
}

// Dynamic fee calculation structures (#124)
#[derive(Clone)]
#[contracttype]
pub struct RiskFeeConfig {
    pub base_fee_bps: u32,
    pub large_amount_threshold: i128,
    pub large_amount_surcharge_bps: u32,
    pub new_customer_surcharge_bps: u32,
    pub high_risk_currency_surcharge: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct AnalyticsBucket {
    pub bucket_start: u64,
    pub bucket_end: u64,
    pub total_payments: u64,
    pub total_volume: i128,
    pub total_refunds: i128,
    pub failed_count: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct LoyaltyConfig {
    pub points_per_unit: u32,
    pub redemption_rate: u32,
    pub expiry_seconds: u64,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct CustomerLoyaltyBalance {
    pub customer: Address,
    pub points: u64,
    pub last_updated: u64,
    pub expires_at: u64,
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
pub struct LargePaymentProposal {
    pub payment_id: u64,
    pub approvals: Vec<Address>,
    pub required: u32,
    pub proposed_at: u64,
    pub expires_at: u64,
    pub executed: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchPaymentEntry {
    pub customer: Address,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub currency: Currency,
    pub expiration_duration: u64,
    pub metadata: String,
}

#[derive(Clone)]
#[contracttype]
pub struct BatchResult {
    pub payment_id: u64,
    pub success: bool,
    pub error_code: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum FeeTier {
    Standard,
    Premium,    // >= configured premium volume
    Enterprise, // >= configured enterprise volume
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[contracttype]
pub enum TokenLifecycleStatus {
    Active,
    DrainOnly,
    Removed,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub enum RoundingMode {
    RoundUpToUnit(i128),
    FixedBps(u32),
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct RoundingAddonConfig {
    pub beneficiary: Address,
    pub mode: RoundingMode,
    pub max_addon_amount: i128,
    pub enabled: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct FeeConfig {
    pub fee_bps: u32,
    pub min_fee: i128,
    pub max_fee: i128,
    pub treasury: Address,
    pub fee_token: Address,
    pub active: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantFeeRecord {
    pub merchant: Address,
    pub total_fees_paid: i128,
    pub total_volume: i128,
    pub fee_tier: FeeTier,
    /// Volume baseline set on manual tier downgrade; automatic upgrades only
    /// consider volume earned after this point.
    pub tier_volume_baseline: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct FeeWaiver {
    pub merchant: Address,
    pub waiver_bps: u32, // reduction in basis points
    /// Identifier of the promotional campaign this waiver belongs to.
    pub campaign_id: u64,
    /// Aggregate ceiling on fees the campaign may waive.
    pub max_total_waived_fee: i128,
    /// Fees waived so far under this campaign.
    pub accumulated_waived_fee: i128,
    /// Maximum number of waived transactions per customer address.
    pub max_uses_per_address: u32,
    /// Timestamp from which the waiver becomes active.
    pub valid_from: u64,
    /// Timestamp at which the waiver expires.
    pub valid_until: u64,
    pub reason: String,
    pub granted_by: Address,
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct RebatePool {
    pub pool_id: u64,
    pub sponsor: Address,
    pub token: Address,
    pub merkle_root: BytesN<32>,
    pub total_funded: i128,
    pub total_claimed: i128,
    pub expires_at: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct FeeRebateConfig {
    pub threshold_volume: i128,
    pub rebate_bps: u32,
    pub rebate_period_seconds: u64,
    pub active: bool,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantRebateAccrual {
    pub merchant: Address,
    pub accrued_rebate: i128,
    pub period_start: u64,
    pub period_volume: i128,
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
pub struct RebatePoolCreated {
    pub pool_id: u64,
    pub sponsor: Address,
    pub token: Address,
    pub total_funded: i128,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebateClaimed {
    pub pool_id: u64,
    pub claimant: Address,
    pub index: u32,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RebatePoolReclaimed {
    pub pool_id: u64,
    pub sponsor: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeCollected {
    pub payment_id: u64,
    pub fee_amount: i128,
    pub merchant: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeesWithdrawn {
    pub amount: i128,
    pub treasury: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantTierUpgraded {
    pub merchant: Address,
    pub old_tier: FeeTier,
    pub new_tier: FeeTier,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeWaiverGranted {
    pub merchant: Address,
    pub waiver_bps: u32,
    pub valid_until: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeWaiverRevoked {
    pub merchant: Address,
    pub revoked_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeWaiverExpired {
    pub merchant: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeWaiverApplied {
    pub payment_id: u64,
    pub campaign_id: u64,
    pub waived_amount: i128,
    pub remaining_budget: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConditionEvaluated {
    pub payment_id: u64,
    pub met: bool,
    pub evaluated_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConditionalPaymentCreated {
    pub payment_id: u64,
    pub condition_type: String,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FeeConfigUpdated {
    pub fee_bps: u32,
    pub treasury: Address,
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

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoEscrowTriggered {
    pub payment_id: u64,
    pub merchant: Address,
    pub escrow_id: u64,
    pub amount: i128,
    pub escrow_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LargePaymentProposed {
    pub payment_id: u64,
    pub proposer: Address,
    pub required_approvals: u32,
    pub expires_at: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LargePaymentApproved {
    pub payment_id: u64,
    pub approver: Address,
    pub approval_count: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LargePaymentExecuted {
    pub payment_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LargePaymentThresholdUpdated {
    pub threshold: i128,
    pub updated_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMetadataSet {
    pub payment_id: u64,
    pub content_ref: String,
    pub encrypted: bool,
    pub set_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMetadataUpdated {
    pub payment_id: u64,
    pub content_ref: String,
    pub updated_by: Address,
    pub version: u32,
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentMetadata {
    pub payment_id: u64,
    pub content_ref: String,      // IPFS CID or similar
    pub content_hash: BytesN<32>, // SHA-256 of plaintext for verification
    pub encrypted: bool,
    pub updated_at: u64,
    pub version: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMemoSet {
    pub payment_id: u64,
    pub memo_ref: String,
    pub set_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMemoUpdated {
    pub payment_id: u64,
    pub memo_ref: String,
    pub updated_by: Address,
    pub version: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentMemoVerified {
    pub payment_id: u64,
    pub memo_hash: BytesN<32>,
    pub verified_at: u64,
    pub verified_by: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentForwardConfigSet {
    pub merchant: Address,
    pub forward_to: Address,
    pub forward_bps: u32,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentForwardConfigRemoved {
    pub merchant: Address,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentForwarded {
    pub payment_id: u64,
    pub merchant: Address,
    pub forward_to: Address,
    pub forward_amount: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentMemo {
    pub payment_id: u64,
    pub memo_ref: String,      // Reference to memo content (IPFS CID, URL, etc.)
    pub memo_hash: BytesN<32>, // SHA-256 hash of memo plaintext (immutable)
    pub reference_hash: BytesN<32>, // Hash linking memo to payment (for integrity)
    pub created_at: u64,
    pub updated_at: u64,
    pub version: u32,
    pub created_by: Address,
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentAnalytics {
    pub total_payments_created: u64,
    pub total_payments_completed: u64,
    pub total_payments_cancelled: u64,
    pub total_payments_refunded: u64,
    pub total_volume: i128,
    pub total_refunded_volume: i128,
    pub unique_customers: u64,
    pub unique_merchants: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct NetPosition {
    pub party_a: Address,
    pub party_b: Address,
    /// Net amount: positive = party_a owes party_b, negative = party_b owes party_a.
    pub net_amount: i128,
    /// Token used for settlement.
    pub token: Address,
    /// Timestamp of last position update.
    pub last_updated: u64,
    /// Timestamp of the current netting window start.
    pub window_start: u64,
}

#[derive(Clone)]
#[contracttype]
pub struct MerchantAnalytics {
    pub total_payments: u64,
    pub total_volume: i128,
    pub total_completed: u64,
    pub total_cancelled: u64,
    pub total_refunded: u64,
    pub total_refunded_volume: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct CustomerAnalytics {
    pub total_payments: u64,
    pub total_volume: i128,
    pub total_refunds: i128,
    pub avg_transaction_size: i128,
    pub peak_hour: u32,
    pub top_merchant: Option<Address>,
    pub top_merchant_volume: i128,
    pub first_payment_at: u64,
    pub last_payment_at: u64,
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

#[contracttype]
#[derive(Clone)]
pub struct FeeSweepRecord {
    pub sweep_id: u64,
    pub amount: i128,
    pub token: Address,
    pub recipient: Address,
    pub swept_at: u64,
}

#[derive(Clone, Debug, PartialEq)]
#[contracttype]
pub struct PrepaidVault {
    pub vault_id: u64,
    pub owner: Address,
    pub merchant: Option<Address>,
    pub token: Address,
    pub balance: i128,
    pub expires_at: Option<u64>,
    pub transferable: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct CustomerSpendLimit {
    pub customer: Address,
    pub limit_amount: i128,
    pub period_seconds: u64,
    pub used: i128,
    pub period_start: u64,
}

#[contracttype]
#[derive(Clone)]
pub struct SubscriptionGroup {
    pub group_id: u64,
    pub owner: Address,
    pub subscription_ids: Vec<u64>,
    pub discount_bps: u32,
    pub active: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct FinalityConfig {
    pub delay_seconds: u64,
    pub min_amount_threshold: i128,
    pub active: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct PendingSettlement {
    pub payment_id: u64,
    pub merchant: Address,
    pub amount: i128,
    pub token: Address,
    pub release_at: u64,
}

// Issue #118: Payment routing optimization
#[derive(Clone)]
#[contracttype]
pub struct RouteOption {
    pub input_token: Address,
    pub output_token: Address,
    pub input_amount: i128,
    pub output_amount: i128,
    pub fee_bps: u32,
    pub effective_cost: i128,
}

// Issue #210: Payment tagging system
#[derive(Clone)]
#[contracttype]
pub struct PaymentTagSet {
    pub payment_id: u64,
    pub tags: Vec<BytesN<32>>,
}

// Issue #205: Invoice-based payment with line items
#[derive(Clone)]
#[contracttype]
pub struct LineItem {
    pub description_hash: BytesN<32>,
    pub quantity: u32,
    pub unit_price: i128,
    pub amount: i128,
}

#[derive(Clone)]
#[contracttype]
pub struct PaymentInvoice {
    pub invoice_id: u64,
    pub payment_id: u64,
    pub items: Vec<LineItem>,
    pub subtotal: i128,
    pub tax: i128,
    pub total: i128,
    pub issued_at: u64,
}

/// Progress of a batched schema migration (`migrate_schema_step`). Records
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
/// Most records `migrate_schema_step` migrates per call, keeping a step well
/// inside Soroban's CPU-instruction and write-entry limits.
pub const MAX_MIGRATION_BATCH: u32 = 25;

#[contract]
pub struct PaymentContract;

// Constants for size limits
pub(crate) const MAX_METADATA_SIZE: u32 = 512;
pub(crate) const MAX_NOTES_SIZE: u32 = 1024;
pub(crate) const DEFAULT_MAX_RETRIES: u64 = 3;
pub(crate) const SECONDS_PER_DAY: u64 = 86400;
pub(crate) const MAX_TRIAL_DURATION: u64 = 90 * SECONDS_PER_DAY; // 90 days max trial
pub(crate) const MAX_TRIAL_NOTICE_LEAD_SECS: u64 = 30 * SECONDS_PER_DAY;
pub(crate) const DEFAULT_TRIAL_NOTICE_MIN_LEAD_SECS: u64 = SECONDS_PER_DAY;
pub(crate) const POST_TRIAL_CANCEL_GRACE_SECS: u64 = SECONDS_PER_DAY;
/// Dispute grace period that a pending payment's TTL must outlive beyond its
/// expiry, ensuring the instance stays live long enough for dispute handling.
pub(crate) const PAYMENT_DISPUTE_GRACE_SECS: u64 = 7 * SECONDS_PER_DAY;
/// Maximum number of payment IDs `batch_bump_critical` accepts per call.
pub(crate) const MAX_TTL_BUMP_BATCH: u32 = 50;
pub(crate) const MAX_STOREFRONTS_PER_MERCHANT: u32 = 64;
pub(crate) const MAX_TARIFF_BANDS: u32 = 8;
pub(crate) const MINUTES_PER_DAY: u32 = 1440;

// Fee tier volume thresholds (raw token units)
pub(crate) const PREMIUM_VOLUME_THRESHOLD: i128 = 10_000;
pub(crate) const ENTERPRISE_VOLUME_THRESHOLD: i128 = 100_000;
pub(crate) const INITIAL_SCHEMA_VERSION: u32 = 1;

// Gas estimation constants used by the dry-run migration helper (Issue #89).
// These model the dominant cost drivers of a schema migration: a fixed base
// cost for opening the migration plus a per-record cost for converting each
// stored record to the new schema layout.
pub(crate) const MIGRATION_BASE_GAS: u64 = 50_000;
pub(crate) const MIGRATION_GAS_PER_RECORD: u64 = 1_500;

/// Read-only impact report produced by [`PaymentContract::dry_run_migrate_schema`].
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

mod impl_part_1;
mod impl_part_2;
mod impl_part_3;
mod impl_part_4;
mod impl_part_5;
mod impl_part_6;

mod test;

#[cfg(test)]
mod test_analytics;
#[cfg(test)]
mod test_daily_tier_volume;

#[cfg(test)]
mod test_trial;

mod test_issue_113_115_119_120;
#[cfg(test)]
mod test_metadata;
#[cfg(test)]
mod test_prepaid_vault;

#[cfg(test)]
mod test_payment_channel;
#[cfg(test)]
mod test_replay_prevention;

#[cfg(test)]
mod test_private_payment;

#[cfg(test)]
mod test_relayer_stipend;

#[cfg(test)]
mod test_streaming_channel;

#[cfg(test)]
mod test_cross_contract_escrow_verification;

#[cfg(test)]
mod test_metered_billing;

#[cfg(test)]
mod test_storefront;

#[cfg(test)]
mod test_installment_refund;

mod test_fee_sweep;
#[cfg(test)]
mod test_split_payment;

#[cfg(test)]
mod test_spend_limits;

#[cfg(test)]
mod test_subscription_groups;

#[cfg(test)]
mod test_finality_delay;

#[cfg(test)]
mod test_fixed_math_prop;

#[cfg(test)]
mod budget_bench;

#[cfg(test)]
mod test_fee_rebate;

#[cfg(test)]
mod test_payment_forward;

#[cfg(test)]
mod test_scheduled_payment;

#[cfg(test)]
mod schema_version_test;

#[cfg(test)]
mod test_schema_migration;

#[cfg(test)]
mod test_paginated_queries;

#[cfg(test)]
mod test_storage_keys;

#[cfg(test)]
mod test_storage_ttl;

#[cfg(test)]
mod test_addon;
#[cfg(test)]
mod test_completion_fee_parity;

#[cfg(test)]
mod test_preauth;
mod test_rebate_pool;
