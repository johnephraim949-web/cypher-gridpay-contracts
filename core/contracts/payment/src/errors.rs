//! Error types for the payment contract.
//!
//! The contract uses a multi-level enum structure to stay within Soroban's
//! 50-variant XDR limit: each sub-enum is a `#[contracterror]` enum with its
//! own numeric discriminant range, and [`Error`] wraps them. These are the
//! authoritative definitions; `lib.rs` re-exports them so the public
//! `crate::Error` (etc.) paths and discriminants are unchanged.

use soroban_sdk::{contracterror, Env, TryFromVal, Val};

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
    RebatePoolNotFound = 553,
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
    InvalidTokenLifecycleTransition = 554,
    /// Token still has outstanding on-chain liabilities and cannot be removed.
    TokenStillHasLiabilities = 555,
    /// Token removal or reactivation requires explicit multisig approval.
    TokenLifecycleRequiresMultiSig = 556,
    /// Insufficient or invalid multisig approvals supplied for a token lifecycle override.
    InvalidTokenLifecycleApprovals = 557,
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
            if code >= 500 && code <= 557 {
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
