/**
 * Cypher GridPay Contract Error Types, Diagnostic Decoders, and Remediation Mappers
 *
 * Provides strongly-typed error definitions and automated decoders for all Soroban
 * contract reverts across Payment, Escrow, Refund, and Admin contracts.
 *
 * @packageDocumentation
 */

export type GridPayContractType = 'payment' | 'escrow' | 'refund' | 'admin';

/**
 * Contextual remediation action surfaced to the UI (e.g. a button in the
 * TransactionReviewDrawer error remediation panel).
 */
export type GridPayErrorAction =
  | 'restore-archived-entry'
  | 'approve-token-allowance'
  | 'retry-higher-fee'
  | 'wait-rate-limit'
  | 'contact-support';

export interface GridPayErrorDescriptor {
  readonly code: number;
  readonly name: string;
  readonly contract: GridPayContractType;
  readonly enumName: string;
  readonly category: string;
  readonly message: string;
  readonly resolution: string;
  readonly retryable: boolean;
  readonly action: GridPayErrorAction;
}

export interface GridPayContractError {
  readonly contract: GridPayContractType | 'unknown';
  readonly code: number;
  readonly name: string;
  readonly enumName: string;
  readonly category: string;
  readonly message: string;
  readonly resolution: string;
  readonly retryable: boolean;
  readonly action: GridPayErrorAction;
  readonly rawError?: unknown;
}

/**
 * Derive the contextual remediation action for a descriptor.
 *
 * Explicit per-entry `action` values take precedence; this helper is used to
 * fill in sensible defaults for the large generated error tables so that every
 * entry carries an action without hand-editing each one.
 */
export function deriveErrorAction(
  descriptor: Omit<GridPayErrorDescriptor, 'action'> & { action?: GridPayErrorAction }
): GridPayErrorAction {
  if (descriptor.action) {
    return descriptor.action;
  }

  const name = descriptor.name;

  // Archived-entry / TTL restoration
  if (
    name === 'NotFound' ||
    name === 'Expired' ||
    name === 'EscrowNotExpired' ||
    name === 'EscrowAlreadyExpired' ||
    name === 'RefundWindowExpired' ||
    name === 'PolicyNotFound' ||
    name === 'PolicyInactive' ||
    name === 'TemplateNotFound' ||
    name === 'TemplateInactive' ||
    name === 'VoucherExpired' ||
    name === 'PointsExpired' ||
    name === 'ChannelExpired' ||
    name === 'GracePeriodExpired' ||
    name === 'TrialExpired' ||
    name === 'ProposalExpired' ||
    name === 'AppealWindowExpired' ||
    name === 'EvidenceDeadlinePassed'
  ) {
    return 'restore-archived-entry';
  }

  // Token allowance / balance / authorization issues
  if (
    name === 'Unauthorized' ||
    name === 'NotAnAdmin' ||
    name === 'InsufficientFees' ||
    name === 'InsufficientPoints' ||
    name === 'InsufficientCollateral' ||
    name === 'InsufficientTreasuryFees' ||
    name === 'InsufficientArbitratorStake' ||
    name === 'InsufficientAdmins' ||
    name === 'InsufficientApprovals' ||
    name === 'TransferFailed' ||
    name === 'TokenNotAllowed' ||
    name === 'UnsupportedRefundToken' ||
    name === 'InvalidSignature' ||
    name === 'InvalidMerkleProof' ||
    name === 'InvalidNonce'
  ) {
    return 'approve-token-allowance';
  }

  // Rate limits, pauses, circuit breakers, transient conditions
  if (
    descriptor.retryable ||
    name === 'RateLimitExceeded' ||
    name === 'MerchantRateLimitExceeded' ||
    name === 'AmountRateLimitExceeded' ||
    name === 'RefundRateLimitExceeded' ||
    name === 'CircuitBreakerTripped' ||
    name === 'ContractPaused' ||
    name === 'FunctionPaused' ||
    name === 'MerchantPaused' ||
    name === 'OracleFeedStale' ||
    name === 'OracleCallFailed' ||
    name === 'RefundCooldownActive' ||
    name === 'RotationTimelockActive'
  ) {
    return 'wait-rate-limit';
  }

  return 'contact-support';
}

/**
 * Normalize a raw descriptor table so every entry carries an `action`.
 */
function withActions(
  table: ReadonlyArray<
    readonly [number, Omit<GridPayErrorDescriptor, 'action'> & { action?: GridPayErrorAction }]
  >
): ReadonlyMap<number, GridPayErrorDescriptor> {
  const map = new Map<number, GridPayErrorDescriptor>();
  for (const [key, entry] of table) {
    map.set(key, { ...entry, action: deriveErrorAction(entry) });
  }
  return map;
}

// ============================================================================
// PAYMENT CONTRACT ERRORS
// ============================================================================

export const PAYMENT_ERRORS: ReadonlyMap<number, GridPayErrorDescriptor> = withActions([
  [100, {
    code: 100,
    name: "Unauthorized",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Unauthorized: Unauthorized error in payment contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [101, {
    code: 101,
    name: "MetadataTooLarge",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Metadata Too Large: MetadataTooLarge error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MetadataTooLarge.",
    retryable: false,
  }],
  [102, {
    code: 102,
    name: "NotesTooLarge",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Notes Too Large: NotesTooLarge error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotesTooLarge.",
    retryable: false,
  }],
  [103, {
    code: 103,
    name: "InvalidCurrency",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Currency: InvalidCurrency error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidCurrency.",
    retryable: false,
  }],
  [104, {
    code: 104,
    name: "InvalidBatchSize",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Batch Size: InvalidBatchSize error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidBatchSize.",
    retryable: false,
  }],
  [105, {
    code: 105,
    name: "BatchPartialFailure",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Batch Partial Failure: BatchPartialFailure error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BatchPartialFailure.",
    retryable: false,
  }],
  [106, {
    code: 106,
    name: "RateLimitExceeded",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Rate Limit Exceeded: RateLimitExceeded error in payment contract.",
    resolution: "Wait for the rate limit window to reset before retrying.",
    retryable: true,
  }],
  [107, {
    code: 107,
    name: "DailyVolumeExceeded",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Daily Volume Exceeded: DailyVolumeExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for DailyVolumeExceeded.",
    retryable: false,
  }],
  [108, {
    code: 108,
    name: "AddressFlagged",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Address Flagged: AddressFlagged error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for AddressFlagged.",
    retryable: false,
  }],
  [109, {
    code: 109,
    name: "AddressAlreadyFlagged",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Address Already Flagged: AddressAlreadyFlagged error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [110, {
    code: 110,
    name: "AmountExceedsLimit",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Amount Exceeds Limit: AmountExceedsLimit error in payment contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [111, {
    code: 111,
    name: "MultiSigNotInitialized",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Multi Sig Not Initialized: MultiSigNotInitialized error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MultiSigNotInitialized.",
    retryable: false,
  }],
  [112, {
    code: 112,
    name: "InsufficientAdmins",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Insufficient Admins: InsufficientAdmins error in payment contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [113, {
    code: 113,
    name: "NotAnAdmin",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Not An Admin: NotAnAdmin error in payment contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [114, {
    code: 114,
    name: "AlreadyApproved",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Already Approved: AlreadyApproved error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [115, {
    code: 115,
    name: "OracleCallFailed",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Oracle Call Failed: OracleCallFailed error in payment contract.",
    resolution: "Wait for oracle price feeds to update or check oracle network configuration.",
    retryable: false,
  }],
  [116, {
    code: 116,
    name: "ContractPaused",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Contract Paused: ContractPaused error in payment contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [117, {
    code: 117,
    name: "FunctionPaused",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Function Paused: FunctionPaused error in payment contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [118, {
    code: 118,
    name: "InvalidTierThresholds",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Tier Thresholds: InvalidTierThresholds error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidTierThresholds.",
    retryable: false,
  }],
  [119, {
    code: 119,
    name: "OracleFeedStale",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Oracle Feed Stale: OracleFeedStale error in payment contract.",
    resolution: "Wait for oracle price feeds to update or check oracle network configuration.",
    retryable: true,
  }],
  [120, {
    code: 120,
    name: "OracleNotConfigured",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Oracle Not Configured: OracleNotConfigured error in payment contract.",
    resolution: "Wait for oracle price feeds to update or check oracle network configuration.",
    retryable: false,
  }],
  [121, {
    code: 121,
    name: "InvalidAmount",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Amount: InvalidAmount error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidAmount.",
    retryable: false,
  }],
  [122, {
    code: 122,
    name: "VerificationLevelNotFound",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Verification Level Not Found: VerificationLevelNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [123, {
    code: 123,
    name: "TierLimitsNotConfigured",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Tier Limits Not Configured: TierLimitsNotConfigured error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TierLimitsNotConfigured.",
    retryable: false,
  }],
  [124, {
    code: 124,
    name: "InvalidInterval",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Interval: InvalidInterval error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidInterval.",
    retryable: false,
  }],
  [125, {
    code: 125,
    name: "InvalidBps",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Bps: InvalidBps error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidBps.",
    retryable: false,
  }],
  [126, {
    code: 126,
    name: "SchemaAlreadyAtTarget",
    contract: "payment",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Schema Already At Target: SchemaAlreadyAtTarget error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [200, {
    code: 200,
    name: "NotFound",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Not Found: NotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [201, {
    code: 201,
    name: "InvalidStatus",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Invalid Status: InvalidStatus error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidStatus.",
    retryable: false,
  }],
  [202, {
    code: 202,
    name: "AlreadyProcessed",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Already Processed: AlreadyProcessed error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [203, {
    code: 203,
    name: "Expired",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Expired: Expired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [204, {
    code: 204,
    name: "NotExpired",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Not Expired: NotExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: true,
  }],
  [205, {
    code: 205,
    name: "NoExpiration",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "No Expiration: NoExpiration error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NoExpiration.",
    retryable: false,
  }],
  [206, {
    code: 206,
    name: "TransferFailed",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Transfer Failed: TransferFailed error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TransferFailed.",
    retryable: false,
  }],
  [207, {
    code: 207,
    name: "RefundExceedsPayment",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Refund Exceeds Payment: RefundExceedsPayment error in payment contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [208, {
    code: 208,
    name: "NotYetDue",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Not Yet Due: NotYetDue error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotYetDue.",
    retryable: true,
  }],
  [209, {
    code: 209,
    name: "ScheduledPaymentCancelled",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Scheduled Payment Cancelled: ScheduledPaymentCancelled error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ScheduledPaymentCancelled.",
    retryable: false,
  }],
  [210, {
    code: 210,
    name: "MetadataAlreadySet",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Metadata Already Set: MetadataAlreadySet error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [211, {
    code: 211,
    name: "MetadataNotFound",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Metadata Not Found: MetadataNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [212, {
    code: 212,
    name: "HashMismatch",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Hash Mismatch: HashMismatch error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for HashMismatch.",
    retryable: false,
  }],
  [213, {
    code: 213,
    name: "AlreadyFullyPaid",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Already Fully Paid: AlreadyFullyPaid error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [214, {
    code: 214,
    name: "InstallmentExceedsRemaining",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Installment Exceeds Remaining: InstallmentExceedsRemaining error in payment contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [215, {
    code: 215,
    name: "PartialPaymentNotFound",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Partial Payment Not Found: PartialPaymentNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [216, {
    code: 216,
    name: "MerchantRateLimitExceeded",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Merchant Rate Limit Exceeded: MerchantRateLimitExceeded error in payment contract.",
    resolution: "Wait for the rate limit window to reset before retrying.",
    retryable: true,
  }],
  [217, {
    code: 217,
    name: "AmountRateLimitExceeded",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Amount Rate Limit Exceeded: AmountRateLimitExceeded error in payment contract.",
    resolution: "Wait for the rate limit window to reset before retrying.",
    retryable: true,
  }],
  [218, {
    code: 218,
    name: "PayoutScheduleNotFound",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Payout Schedule Not Found: PayoutScheduleNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [219, {
    code: 219,
    name: "PayoutNotYetDue",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Payout Not Yet Due: PayoutNotYetDue error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PayoutNotYetDue.",
    retryable: true,
  }],
  [220, {
    code: 220,
    name: "NothingToSettle",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Nothing To Settle: NothingToSettle error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NothingToSettle.",
    retryable: false,
  }],
  [221, {
    code: 221,
    name: "BillingOverflow",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Billing Overflow: BillingOverflow error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BillingOverflow.",
    retryable: false,
  }],
  [222, {
    code: 222,
    name: "InvalidLineItem",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Invalid Line Item: InvalidLineItem error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidLineItem.",
    retryable: false,
  }],
  [223, {
    code: 223,
    name: "InvalidScheduleTime",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Invalid Schedule Time: InvalidScheduleTime error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidScheduleTime.",
    retryable: false,
  }],
  [224, {
    code: 224,
    name: "TokenNotAllowed",
    contract: "payment",
    enumName: "PaymentError",
    category: "Payment Lifecycle",
    message: "Token Not Allowed: TokenNotAllowed error in payment contract.",
    resolution: "The selected token is not whitelisted for this merchant. Choose a supported SEP-41 asset or ask the merchant to whitelist it.",
    retryable: false,
  }],
  [300, {
    code: 300,
    name: "NotFound",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Not Found: NotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [301, {
    code: 301,
    name: "NotActive",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Not Active: NotActive error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotActive.",
    retryable: false,
  }],
  [302, {
    code: 302,
    name: "PaymentNotDue",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Payment Not Due: PaymentNotDue error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentNotDue.",
    retryable: false,
  }],
  [303, {
    code: 303,
    name: "MaxRetriesExceeded",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Max Retries Exceeded: MaxRetriesExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxRetriesExceeded.",
    retryable: false,
  }],
  [304, {
    code: 304,
    name: "Ended",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Ended: Ended error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for Ended.",
    retryable: false,
  }],
  [305, {
    code: 305,
    name: "DunningNotFound",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Dunning Not Found: DunningNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [306, {
    code: 306,
    name: "NotInDunning",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Not In Dunning: NotInDunning error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotInDunning.",
    retryable: false,
  }],
  [307, {
    code: 307,
    name: "RetryNotDue",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Retry Not Due: RetryNotDue error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RetryNotDue.",
    retryable: false,
  }],
  [308, {
    code: 308,
    name: "GracePeriodExpired",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Grace Period Expired: GracePeriodExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [309, {
    code: 309,
    name: "RetryTooEarly",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Retry Too Early: RetryTooEarly error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RetryTooEarly.",
    retryable: false,
  }],
  [310, {
    code: 310,
    name: "MeteredNotFound",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Metered Not Found: MeteredNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [311, {
    code: 311,
    name: "BillingCapExceeded",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Billing Cap Exceeded: BillingCapExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BillingCapExceeded.",
    retryable: false,
  }],
  [312, {
    code: 312,
    name: "GroupNotFound",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Group Not Found: GroupNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [313, {
    code: 313,
    name: "AlreadyInGroup",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Already In Group: AlreadyInGroup error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [314, {
    code: 314,
    name: "GroupSizeLimitExceeded",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Group Size Limit Exceeded: GroupSizeLimitExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for GroupSizeLimitExceeded.",
    retryable: false,
  }],
  [315, {
    code: 315,
    name: "TrialExpired",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Trial Expired: TrialExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [316, {
    code: 316,
    name: "MaxTrialDurationExceeded",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Max Trial Duration Exceeded: MaxTrialDurationExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxTrialDurationExceeded.",
    retryable: false,
  }],
  [317, {
    code: 317,
    name: "MerchantPaused",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Merchant Paused: MerchantPaused error in payment contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [318, {
    code: 318,
    name: "UsageCapExceeded",
    contract: "payment",
    enumName: "SubscriptionError",
    category: "Subscription / Recurring",
    message: "Usage Cap Exceeded: UsageCapExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UsageCapExceeded.",
    retryable: false,
  }],
  [400, {
    code: 400,
    name: "NotFound",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Not Found: NotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [401, {
    code: 401,
    name: "Expired",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Expired: Expired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [402, {
    code: 402,
    name: "AlreadyExecuted",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Already Executed: AlreadyExecuted error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [403, {
    code: 403,
    name: "ThresholdNotMet",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Threshold Not Met: ThresholdNotMet error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ThresholdNotMet.",
    retryable: false,
  }],
  [404, {
    code: 404,
    name: "RequiresMultiSig",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Requires Multi Sig: RequiresMultiSig error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RequiresMultiSig.",
    retryable: false,
  }],
  [405, {
    code: 405,
    name: "InsufficientApprovals",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Insufficient Approvals: InsufficientApprovals error in payment contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [406, {
    code: 406,
    name: "ProposalExpired",
    contract: "payment",
    enumName: "ProposalError",
    category: "MultiSig & Governance",
    message: "Proposal Expired: ProposalExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [500, {
    code: 500,
    name: "EscrowMappingNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Escrow Mapping Not Found: EscrowMappingNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [501, {
    code: 501,
    name: "EscrowBridgeFailed",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Escrow Bridge Failed: EscrowBridgeFailed error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EscrowBridgeFailed.",
    retryable: false,
  }],
  [502, {
    code: 502,
    name: "FeeConfigNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Fee Config Not Found: FeeConfigNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [503, {
    code: 503,
    name: "InsufficientFees",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Insufficient Fees: InsufficientFees error in payment contract.",
    resolution: "The customer balance does not cover the amount plus protocol/merchant fees. Top up the token balance or reduce the amount.",
    retryable: false,
  }],
  [504, {
    code: 504,
    name: "ConditionNotMet",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Condition Not Met: ConditionNotMet error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ConditionNotMet.",
    retryable: false,
  }],
  [505, {
    code: 505,
    name: "ConditionAlreadyEvaluated",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Condition Already Evaluated: ConditionAlreadyEvaluated error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [506, {
    code: 506,
    name: "AutoEscrowRuleNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Auto Escrow Rule Not Found: AutoEscrowRuleNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [507, {
    code: 507,
    name: "AutoEscrowBelowMinimum",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Auto Escrow Below Minimum: AutoEscrowBelowMinimum error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for AutoEscrowBelowMinimum.",
    retryable: false,
  }],
  [508, {
    code: 508,
    name: "AutoEscrowAlreadyTriggered",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Auto Escrow Already Triggered: AutoEscrowAlreadyTriggered error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [509, {
    code: 509,
    name: "ConditionEvaluationFailed",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Condition Evaluation Failed: ConditionEvaluationFailed error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ConditionEvaluationFailed.",
    retryable: false,
  }],
  [510, {
    code: 510,
    name: "ConditionRuntimeNotMet",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Condition Runtime Not Met: ConditionRuntimeNotMet error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ConditionRuntimeNotMet.",
    retryable: false,
  }],
  [511, {
    code: 511,
    name: "InvalidFeeConfig",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Fee Config: InvalidFeeConfig error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidFeeConfig.",
    retryable: false,
  }],
  [512, {
    code: 512,
    name: "ChannelNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Channel Not Found: ChannelNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [513, {
    code: 513,
    name: "InvalidSignature",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Signature: InvalidSignature error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidSignature.",
    retryable: false,
  }],
  [514, {
    code: 514,
    name: "InvalidNonce",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Nonce: InvalidNonce error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidNonce.",
    retryable: false,
  }],
  [515, {
    code: 515,
    name: "ChannelClosed",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Channel Closed: ChannelClosed error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ChannelClosed.",
    retryable: false,
  }],
  [516, {
    code: 516,
    name: "ChannelExpired",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Channel Expired: ChannelExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [517, {
    code: 517,
    name: "ChannelNotExpired",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Channel Not Expired: ChannelNotExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: true,
  }],
  [518, {
    code: 518,
    name: "InvalidSplitShares",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Split Shares: InvalidSplitShares error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidSplitShares.",
    retryable: false,
  }],
  [519, {
    code: 519,
    name: "TooManyRecipients",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Too Many Recipients: TooManyRecipients error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TooManyRecipients.",
    retryable: false,
  }],
  [540, {
    code: 540,
    name: "InvalidCounterparty",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Counterparty: InvalidCounterparty error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidCounterparty.",
    retryable: false,
  }],
  [520, {
    code: 520,
    name: "SplitConfigNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Split Config Not Found: SplitConfigNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [521, {
    code: 521,
    name: "SplitAlreadyExecuted",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Split Already Executed: SplitAlreadyExecuted error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [522, {
    code: 522,
    name: "LoyaltyNotConfigured",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Loyalty Not Configured: LoyaltyNotConfigured error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for LoyaltyNotConfigured.",
    retryable: false,
  }],
  [523, {
    code: 523,
    name: "InsufficientPoints",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Insufficient Points: InsufficientPoints error in payment contract.",
    resolution: "The loyalty point balance is too low for the requested redemption. Reduce the points applied or earn more points.",
    retryable: false,
  }],
  [524, {
    code: 524,
    name: "PointsExpired",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Points Expired: PointsExpired error in payment contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [525, {
    code: 525,
    name: "NothingToSweep",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Nothing To Sweep: NothingToSweep error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NothingToSweep.",
    retryable: false,
  }],
  [526, {
    code: 526,
    name: "SweepRecipientNotSet",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Sweep Recipient Not Set: SweepRecipientNotSet error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SweepRecipientNotSet.",
    retryable: false,
  }],
  [527, {
    code: 527,
    name: "SpendLimitExceeded",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Spend Limit Exceeded: SpendLimitExceeded error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SpendLimitExceeded.",
    retryable: false,
  }],
  [528, {
    code: 528,
    name: "SpendLimitNotConfigured",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Spend Limit Not Configured: SpendLimitNotConfigured error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SpendLimitNotConfigured.",
    retryable: false,
  }],
  [529, {
    code: 529,
    name: "SettlementNotReady",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Settlement Not Ready: SettlementNotReady error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SettlementNotReady.",
    retryable: false,
  }],
  [530, {
    code: 530,
    name: "FinalityConfigNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Finality Config Not Found: FinalityConfigNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [531, {
    code: 531,
    name: "SettlementAlreadyFinalized",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Settlement Already Finalized: SettlementAlreadyFinalized error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [532, {
    code: 532,
    name: "RebateThresholdNotMet",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Rebate Threshold Not Met: RebateThresholdNotMet error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RebateThresholdNotMet.",
    retryable: false,
  }],
  [533, {
    code: 533,
    name: "RebateAlreadyClaimed",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Rebate Already Claimed: RebateAlreadyClaimed error in payment contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [534, {
    code: 534,
    name: "RebateConfigNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Rebate Config Not Found: RebateConfigNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [535, {
    code: 535,
    name: "ForwardConfigNotFound",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Forward Config Not Found: ForwardConfigNotFound error in payment contract.",
    resolution: "Verify the provided payment ID or configuration exists.",
    retryable: false,
  }],
  [536, {
    code: 536,
    name: "ForwardLoop",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Forward Loop: ForwardLoop error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ForwardLoop.",
    retryable: false,
  }],
  [537, {
    code: 537,
    name: "InvalidForwardBps",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Invalid Forward Bps: InvalidForwardBps error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidForwardBps.",
    retryable: false,
  }],
  [538, {
    code: 538,
    name: "SenderIsRecipient",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Sender Is Recipient: SenderIsRecipient error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SenderIsRecipient.",
    retryable: false,
  }],
  [539, {
    code: 539,
    name: "BelowMinSplitAmount",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Below Min Split Amount: BelowMinSplitAmount error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BelowMinSplitAmount.",
    retryable: false,
  }],
  [541, {
    code: 541,
    name: "BalanceSumMismatch",
    contract: "payment",
    enumName: "FeatureError",
    category: "Advanced Features / Escrow Bridge",
    message: "Balance Sum Mismatch: BalanceSumMismatch error in payment contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BalanceSumMismatch.",
    retryable: false,
  }],
]);

// ============================================================================
// ESCROW CONTRACT ERRORS
// ============================================================================

export const ESCROW_ERRORS: ReadonlyMap<number, GridPayErrorDescriptor> = withActions([
  [100, {
    code: 100,
    name: "Unauthorized",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Unauthorized: Unauthorized error in escrow contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [101, {
    code: 101,
    name: "NotAnAdmin",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Not An Admin: NotAnAdmin error in escrow contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [102, {
    code: 102,
    name: "AlreadyApproved",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Already Approved: AlreadyApproved error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [103, {
    code: 103,
    name: "ContractPaused",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Contract Paused: ContractPaused error in escrow contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [104, {
    code: 104,
    name: "DuplicateApproval",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Duplicate Approval: DuplicateApproval error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for DuplicateApproval.",
    retryable: false,
  }],
  [105, {
    code: 105,
    name: "MultiSigNotInitialized",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Multi Sig Not Initialized: MultiSigNotInitialized error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MultiSigNotInitialized.",
    retryable: false,
  }],
  [106, {
    code: 106,
    name: "MigrationNotStarted",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Migration Not Started: MigrationNotStarted error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MigrationNotStarted.",
    retryable: false,
  }],
  [107, {
    code: 107,
    name: "AlreadyMigrated",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Already Migrated: AlreadyMigrated error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [108, {
    code: 108,
    name: "ParticipantNotFound",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Participant Not Found: ParticipantNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [109, {
    code: 109,
    name: "InvalidMerkleProof",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Merkle Proof: InvalidMerkleProof error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidMerkleProof.",
    retryable: false,
  }],
  [110, {
    code: 110,
    name: "RootAlreadyCommitted",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Root Already Committed: RootAlreadyCommitted error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [111, {
    code: 111,
    name: "InvalidBps",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Bps: InvalidBps error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidBps.",
    retryable: false,
  }],
  [112, {
    code: 112,
    name: "InsufficientAdmins",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Insufficient Admins: InsufficientAdmins error in escrow contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [113, {
    code: 113,
    name: "InvalidAddress",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Invalid Address: InvalidAddress error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidAddress.",
    retryable: false,
  }],
  [114, {
    code: 114,
    name: "SchemaAlreadyAtTarget",
    contract: "escrow",
    enumName: "BasicError",
    category: "Protocol / Auth",
    message: "Schema Already At Target: SchemaAlreadyAtTarget error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [200, {
    code: 200,
    name: "NotFound",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Not Found: NotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [201, {
    code: 201,
    name: "InvalidStatus",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Invalid Status: InvalidStatus error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidStatus.",
    retryable: false,
  }],
  [202, {
    code: 202,
    name: "AlreadyProcessed",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Already Processed: AlreadyProcessed error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [203, {
    code: 203,
    name: "ReleaseNotYetAvailable",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Release Not Yet Available: ReleaseNotYetAvailable error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ReleaseNotYetAvailable.",
    retryable: false,
  }],
  [204, {
    code: 204,
    name: "TimeoutNotReached",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Timeout Not Reached: TimeoutNotReached error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TimeoutNotReached.",
    retryable: true,
  }],
  [205, {
    code: 205,
    name: "ReleaseOnHoldPeriod",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Release On Hold Period: ReleaseOnHoldPeriod error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ReleaseOnHoldPeriod.",
    retryable: false,
  }],
  [206, {
    code: 206,
    name: "InvalidVestingSchedule",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Invalid Vesting Schedule: InvalidVestingSchedule error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidVestingSchedule.",
    retryable: false,
  }],
  [207, {
    code: 207,
    name: "CliffPeriodNotPassed",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Cliff Period Not Passed: CliffPeriodNotPassed error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for CliffPeriodNotPassed.",
    retryable: true,
  }],
  [208, {
    code: 208,
    name: "MilestoneAlreadyReleased",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Milestone Already Released: MilestoneAlreadyReleased error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [209, {
    code: 209,
    name: "EscrowNotExpired",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Escrow Not Expired: EscrowNotExpired error in escrow contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: true,
  }],
  [210, {
    code: 210,
    name: "EscrowAlreadyExpired",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Escrow Already Expired: EscrowAlreadyExpired error in escrow contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [211, {
    code: 211,
    name: "ExpiryBeforeRelease",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Expiry Before Release: ExpiryBeforeRelease error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ExpiryBeforeRelease.",
    retryable: false,
  }],
  [212, {
    code: 212,
    name: "TemplateNotFound",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Template Not Found: TemplateNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [213, {
    code: 213,
    name: "TemplateInactive",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Template Inactive: TemplateInactive error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TemplateInactive.",
    retryable: false,
  }],
  [214, {
    code: 214,
    name: "SubAccountNotFound",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Sub Account Not Found: SubAccountNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [215, {
    code: 215,
    name: "SubAccountAlreadyReleased",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Sub Account Already Released: SubAccountAlreadyReleased error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [216, {
    code: 216,
    name: "SubAccountFundingExceedsEscrow",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Sub Account Funding Exceeds Escrow: SubAccountFundingExceedsEscrow error in escrow contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [217, {
    code: 217,
    name: "ConditionalEscrowNotFound",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Conditional Escrow Not Found: ConditionalEscrowNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [218, {
    code: 218,
    name: "ParentEscrowNotFound",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Parent Escrow Not Found: ParentEscrowNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [219, {
    code: 219,
    name: "ChildrenNotResolved",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Children Not Resolved: ChildrenNotResolved error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ChildrenNotResolved.",
    retryable: false,
  }],
  [220, {
    code: 220,
    name: "MaxHierarchyDepth",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Max Hierarchy Depth: MaxHierarchyDepth error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxHierarchyDepth.",
    retryable: false,
  }],
  [221, {
    code: 221,
    name: "BatchTooLarge",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Batch Too Large: BatchTooLarge error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BatchTooLarge.",
    retryable: false,
  }],
  [222, {
    code: 222,
    name: "RenewalDisabled",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Renewal Disabled: RenewalDisabled error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RenewalDisabled.",
    retryable: false,
  }],
  [223, {
    code: 223,
    name: "MaxRenewalsReached",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Max Renewals Reached: MaxRenewalsReached error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxRenewalsReached.",
    retryable: false,
  }],
  [224, {
    code: 224,
    name: "NewExpiryNotAfterCurrent",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "New Expiry Not After Current: NewExpiryNotAfterCurrent error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NewExpiryNotAfterCurrent.",
    retryable: false,
  }],
  [225, {
    code: 225,
    name: "RenewalPeriodTooShort",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Renewal Period Too Short: RenewalPeriodTooShort error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RenewalPeriodTooShort.",
    retryable: false,
  }],
  [226, {
    code: 226,
    name: "RenewalPeriodTooLong",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Renewal Period Too Long: RenewalPeriodTooLong error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RenewalPeriodTooLong.",
    retryable: false,
  }],
  [227, {
    code: 227,
    name: "InvalidThreshold",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Invalid Threshold: InvalidThreshold error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidThreshold.",
    retryable: false,
  }],
  [228, {
    code: 228,
    name: "SuccessionPlanExists",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Succession Plan Exists: SuccessionPlanExists error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SuccessionPlanExists.",
    retryable: false,
  }],
  [229, {
    code: 229,
    name: "ClawbackDelayTooShort",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Clawback Delay Too Short: ClawbackDelayTooShort error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ClawbackDelayTooShort.",
    retryable: false,
  }],
  [230, {
    code: 230,
    name: "EvidenceLimitExceeded",
    contract: "escrow",
    enumName: "EscrowError",
    category: "Escrow Lifecycle",
    message: "Evidence Limit Exceeded: EvidenceLimitExceeded error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EvidenceLimitExceeded.",
    retryable: false,
  }],
  [300, {
    code: 300,
    name: "NotReady",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Not Ready: NotReady error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotReady.",
    retryable: false,
  }],
  [301, {
    code: 301,
    name: "NotDisputed",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Not Disputed: NotDisputed error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotDisputed.",
    retryable: false,
  }],
  [302, {
    code: 302,
    name: "ObserverAlreadyAdded",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Observer Already Added: ObserverAlreadyAdded error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [303, {
    code: 303,
    name: "ObserverNotFound",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Observer Not Found: ObserverNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [304, {
    code: 304,
    name: "AccelerationLimitExceeded",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Acceleration Limit Exceeded: AccelerationLimitExceeded error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for AccelerationLimitExceeded.",
    retryable: false,
  }],
  [305, {
    code: 305,
    name: "TransferNotAllowed",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Transfer Not Allowed: TransferNotAllowed error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TransferNotAllowed.",
    retryable: false,
  }],
  [306, {
    code: 306,
    name: "SameBeneficiary",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Same Beneficiary: SameBeneficiary error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SameBeneficiary.",
    retryable: false,
  }],
  [307, {
    code: 307,
    name: "ConditionAlreadyEvaluated",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Condition Already Evaluated: ConditionAlreadyEvaluated error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [308, {
    code: 308,
    name: "StaleThresholdNotConfigured",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Stale Threshold Not Configured: StaleThresholdNotConfigured error in escrow contract.",
    resolution: "Wait for oracle price feeds to update or check oracle network configuration.",
    retryable: true,
  }],
  [309, {
    code: 309,
    name: "SwapConfigNotFound",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Swap Config Not Found: SwapConfigNotFound error in escrow contract.",
    resolution: "Verify the provided escrow ID or configuration exists.",
    retryable: false,
  }],
  [310, {
    code: 310,
    name: "SwapOutputBelowMinimum",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Swap Output Below Minimum: SwapOutputBelowMinimum error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SwapOutputBelowMinimum.",
    retryable: false,
  }],
  [311, {
    code: 311,
    name: "SwapAlreadyExecuted",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Swap Already Executed: SwapAlreadyExecuted error in escrow contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [312, {
    code: 312,
    name: "BatchReleaseSizeLimitExceeded",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Batch Release Size Limit Exceeded: BatchReleaseSizeLimitExceeded error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BatchReleaseSizeLimitExceeded.",
    retryable: false,
  }],
  [313, {
    code: 313,
    name: "EvidenceDeadlinePassed",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Evidence Deadline Passed: EvidenceDeadlinePassed error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EvidenceDeadlinePassed.",
    retryable: false,
  }],
  [314, {
    code: 314,
    name: "ApprovalsThresholdNotMet",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Approvals Threshold Not Met: ApprovalsThresholdNotMet error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ApprovalsThresholdNotMet.",
    retryable: false,
  }],
  [315, {
    code: 315,
    name: "InsufficientCollateral",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Insufficient Collateral: InsufficientCollateral error in escrow contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [316, {
    code: 316,
    name: "ArbitrationRequired",
    contract: "escrow",
    enumName: "ActionError",
    category: "Escrow Actions & Swaps",
    message: "Arbitration Required: ArbitrationRequired error in escrow contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ArbitrationRequired.",
    retryable: false,
  }],
]);

// ============================================================================
// REFUND CONTRACT ERRORS
// ============================================================================

export const REFUND_ERRORS: ReadonlyMap<number, GridPayErrorDescriptor> = withActions([
  [1, {
    code: 1,
    name: "InvalidAmount",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Invalid Amount: InvalidAmount error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidAmount.",
    retryable: false,
  }],
  [2, {
    code: 2,
    name: "RefundNotFound",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Not Found: RefundNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [3, {
    code: 3,
    name: "Unauthorized",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Unauthorized: Unauthorized error in refund contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [4, {
    code: 4,
    name: "InvalidPaymentId",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Invalid Payment Id: InvalidPaymentId error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidPaymentId.",
    retryable: false,
  }],
  [7, {
    code: 7,
    name: "InvalidStatus",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Invalid Status: InvalidStatus error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidStatus.",
    retryable: false,
  }],
  [8, {
    code: 8,
    name: "AlreadyProcessed",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Already Processed: AlreadyProcessed error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [9, {
    code: 9,
    name: "RefundExceedsPayment",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Exceeds Payment: RefundExceedsPayment error in refund contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [10, {
    code: 10,
    name: "TotalRefundsExceedPayment",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Total Refunds Exceed Payment: TotalRefundsExceedPayment error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TotalRefundsExceedPayment.",
    retryable: false,
  }],
  [11, {
    code: 11,
    name: "RefundWindowExpired",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Window Expired: RefundWindowExpired error in refund contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [12, {
    code: 12,
    name: "RefundExceedsPolicy",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Exceeds Policy: RefundExceedsPolicy error in refund contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [13, {
    code: 13,
    name: "PolicyNotFound",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Policy Not Found: PolicyNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [14, {
    code: 14,
    name: "PolicyInactive",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Policy Inactive: PolicyInactive error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PolicyInactive.",
    retryable: false,
  }],
  [15, {
    code: 15,
    name: "QuorumNotReached",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Quorum Not Reached: QuorumNotReached error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for QuorumNotReached.",
    retryable: false,
  }],
  [16, {
    code: 16,
    name: "NotArbitrator",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Not Arbitrator: NotArbitrator error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotArbitrator.",
    retryable: false,
  }],
  [17, {
    code: 17,
    name: "ContractPaused",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Contract Paused: ContractPaused error in refund contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [18, {
    code: 18,
    name: "FunctionPaused",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Function Paused: FunctionPaused error in refund contract.",
    resolution: "The contract or entry point is currently paused; wait for admin reactivation.",
    retryable: true,
  }],
  [19, {
    code: 19,
    name: "CaseNotTimedOut",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Case Not Timed Out: CaseNotTimedOut error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for CaseNotTimedOut.",
    retryable: false,
  }],
  [20, {
    code: 20,
    name: "BatchRefundTooLarge",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Batch Refund Too Large: BatchRefundTooLarge error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for BatchRefundTooLarge.",
    retryable: false,
  }],
  [21, {
    code: 21,
    name: "CircularInheritance",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Circular Inheritance: CircularInheritance error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for CircularInheritance.",
    retryable: false,
  }],
  [22, {
    code: 22,
    name: "MaxInheritanceDepth",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Max Inheritance Depth: MaxInheritanceDepth error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxInheritanceDepth.",
    retryable: false,
  }],
  [23, {
    code: 23,
    name: "RefundNotRejected",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Not Rejected: RefundNotRejected error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RefundNotRejected.",
    retryable: false,
  }],
  [24, {
    code: 24,
    name: "AppealWindowExpired",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Appeal Window Expired: AppealWindowExpired error in refund contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [25, {
    code: 25,
    name: "AppealAlreadyFiled",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Appeal Already Filed: AppealAlreadyFiled error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [26, {
    code: 26,
    name: "RefundRateLimitExceeded",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Rate Limit Exceeded: RefundRateLimitExceeded error in refund contract.",
    resolution: "Wait for the rate limit window to reset before retrying.",
    retryable: true,
  }],
  [27, {
    code: 27,
    name: "PaymentContractNotSet",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Payment Contract Not Set: PaymentContractNotSet error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentContractNotSet.",
    retryable: false,
  }],
  [28, {
    code: 28,
    name: "PaymentOwnershipMismatch",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Payment Ownership Mismatch: PaymentOwnershipMismatch error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentOwnershipMismatch.",
    retryable: false,
  }],
  [29, {
    code: 29,
    name: "CircuitBreakerTripped",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Circuit Breaker Tripped: CircuitBreakerTripped error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for CircuitBreakerTripped.",
    retryable: true,
  }],
  [30, {
    code: 30,
    name: "InvalidFeeConfig",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Invalid Fee Config: InvalidFeeConfig error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidFeeConfig.",
    retryable: false,
  }],
  [31, {
    code: 31,
    name: "InsufficientTreasuryFees",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Insufficient Treasury Fees: InsufficientTreasuryFees error in refund contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [32, {
    code: 32,
    name: "AutoApproveThresholdExceedsCeiling",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Auto Approve Threshold Exceeds Ceiling: AutoApproveThresholdExceedsCeiling error in refund contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
  [33, {
    code: 33,
    name: "RefundCooldownActive",
    contract: "refund",
    enumName: "CoreError",
    category: "Refund Core",
    message: "Refund Cooldown Active: RefundCooldownActive error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RefundCooldownActive.",
    retryable: true,
  }],
  [34, {
    code: 34,
    name: "ArbitratorNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Arbitrator Not Found: ArbitratorNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [35, {
    code: 35,
    name: "InvalidScoreThreshold",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Invalid Score Threshold: InvalidScoreThreshold error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidScoreThreshold.",
    retryable: false,
  }],
  [36, {
    code: 36,
    name: "AutoRefundTriggerNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Auto Refund Trigger Not Found: AutoRefundTriggerNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [37, {
    code: 37,
    name: "DuplicateAutoRefundTrigger",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Duplicate Auto Refund Trigger: DuplicateAutoRefundTrigger error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for DuplicateAutoRefundTrigger.",
    retryable: false,
  }],
  [38, {
    code: 38,
    name: "AddressFlaggedForFraud",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Address Flagged For Fraud: AddressFlaggedForFraud error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for AddressFlaggedForFraud.",
    retryable: false,
  }],
  [40, {
    code: 40,
    name: "FraudSignalNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Fraud Signal Not Found: FraudSignalNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [41, {
    code: 41,
    name: "HookNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Hook Not Found: HookNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [42, {
    code: 42,
    name: "MaxHooksPerEventReached",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Max Hooks Per Event Reached: MaxHooksPerEventReached error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MaxHooksPerEventReached.",
    retryable: false,
  }],
  [43, {
    code: 43,
    name: "HookNotOwnedBySubscriber",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Hook Not Owned By Subscriber: HookNotOwnedBySubscriber error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for HookNotOwnedBySubscriber.",
    retryable: false,
  }],
  [51, {
    code: 51,
    name: "InvalidHookAddress",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Invalid Hook Address: InvalidHookAddress error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidHookAddress.",
    retryable: false,
  }],
  [44, {
    code: 44,
    name: "CustomerBlockedFromRefund",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Customer Blocked From Refund: CustomerBlockedFromRefund error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for CustomerBlockedFromRefund.",
    retryable: false,
  }],
  [45, {
    code: 45,
    name: "EligibilityEntryNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Eligibility Entry Not Found: EligibilityEntryNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [46, {
    code: 46,
    name: "TemplateNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Template Not Found: TemplateNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [47, {
    code: 47,
    name: "TemplateInactive",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Template Inactive: TemplateInactive error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TemplateInactive.",
    retryable: false,
  }],
  [48, {
    code: 48,
    name: "RefundCountCapExceeded",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Refund Count Cap Exceeded: RefundCountCapExceeded error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RefundCountCapExceeded.",
    retryable: false,
  }],
  [49, {
    code: 49,
    name: "RefundAmountCapExceeded",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Refund Amount Cap Exceeded: RefundAmountCapExceeded error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RefundAmountCapExceeded.",
    retryable: false,
  }],
  [50, {
    code: 50,
    name: "UnsupportedRefundToken",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Unsupported Refund Token: UnsupportedRefundToken error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UnsupportedRefundToken.",
    retryable: false,
  }],
  [52, {
    code: 52,
    name: "VoucherNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Voucher Not Found: VoucherNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [53, {
    code: 53,
    name: "VoucherExpired",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Voucher Expired: VoucherExpired error in refund contract.",
    resolution: "The operation deadline has expired. Create a new request or check expiration parameters.",
    retryable: false,
  }],
  [54, {
    code: 54,
    name: "VoucherAlreadyRedeemed",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Voucher Already Redeemed: VoucherAlreadyRedeemed error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [55, {
    code: 55,
    name: "EvidenceAlreadySubmitted",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Evidence Already Submitted: EvidenceAlreadySubmitted error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [56, {
    code: 56,
    name: "CaseAlreadyEscalated",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Case Already Escalated: CaseAlreadyEscalated error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [57, {
    code: 57,
    name: "TierPolicyNotFound",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Tier Policy Not Found: TierPolicyNotFound error in refund contract.",
    resolution: "Verify the provided refund ID or configuration exists.",
    retryable: false,
  }],
  [58, {
    code: 58,
    name: "SchemaAlreadyAtTarget",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Schema Already At Target: SchemaAlreadyAtTarget error in refund contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [59, {
    code: 59,
    name: "NoPendingAdmin",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "No Pending Admin: NoPendingAdmin error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NoPendingAdmin.",
    retryable: false,
  }],
  [60, {
    code: 60,
    name: "NotPendingAdmin",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Not Pending Admin: NotPendingAdmin error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotPendingAdmin.",
    retryable: false,
  }],
  [61, {
    code: 61,
    name: "SchemaMigrationFailed",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Schema Migration Failed: SchemaMigrationFailed error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SchemaMigrationFailed.",
    retryable: false,
  }],
  [62, {
    code: 62,
    name: "PaymentContractCallFailed",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Payment Contract Call Failed: PaymentContractCallFailed error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentContractCallFailed.",
    retryable: false,
  }],
  [63, {
    code: 63,
    name: "PaymentNotCompleted",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Payment Not Completed: PaymentNotCompleted error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentNotCompleted.",
    retryable: false,
  }],
  [64, {
    code: 64,
    name: "PaymentContractUnavailable",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Payment Contract Unavailable: PaymentContractUnavailable error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PaymentContractUnavailable.",
    retryable: false,
  }],
  [65, {
    code: 65,
    name: "MerchantNotEligible",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Merchant Not Eligible: MerchantNotEligible error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MerchantNotEligible.",
    retryable: false,
  }],
  [66, {
    code: 66,
    name: "ActiveRefundExists",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Active Refund Exists: ActiveRefundExists error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ActiveRefundExists.",
    retryable: false,
  }],
  [67, {
    code: 67,
    name: "InvalidReputationDecayConfig",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Invalid Reputation Decay Config: InvalidReputationDecayConfig error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidReputationDecayConfig.",
    retryable: false,
  }],
  [68, {
    code: 68,
    name: "RefundCapExceeded",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Refund Cap Exceeded: RefundCapExceeded error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RefundCapExceeded.",
    retryable: false,
  }],
  [69, {
    code: 69,
    name: "MerchantQuotaExceeded",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Merchant Quota Exceeded: MerchantQuotaExceeded error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for MerchantQuotaExceeded.",
    retryable: false,
  }],
  [70, {
    code: 70,
    name: "TooManyTriggerConditions",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Too Many Trigger Conditions: TooManyTriggerConditions error in refund contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TooManyTriggerConditions.",
    retryable: false,
  }],
  [71, {
    code: 71,
    name: "InsufficientArbitratorStake",
    contract: "refund",
    enumName: "ExtError",
    category: "Refund Extended & Fraud",
    message: "Insufficient Arbitrator Stake: InsufficientArbitratorStake error in refund contract.",
    resolution: "Adjust the amount or balance parameters to comply with configured caps.",
    retryable: false,
  }],
]);

// ============================================================================
// ADMIN CONTRACT ERRORS
// ============================================================================

export const ADMIN_ERRORS: ReadonlyMap<number, GridPayErrorDescriptor> = withActions([
  [1, {
    code: 1,
    name: "AlreadyInitialized",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Already Initialized: AlreadyInitialized error in admin contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [2, {
    code: 2,
    name: "NotInitialized",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Not Initialized: NotInitialized error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for NotInitialized.",
    retryable: false,
  }],
  [3, {
    code: 3,
    name: "Unauthorized",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Unauthorized: Unauthorized error in admin contract.",
    resolution: "Verify the caller has the required authorization or admin keys.",
    retryable: false,
  }],
  [4, {
    code: 4,
    name: "RotationNotPending",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Rotation Not Pending: RotationNotPending error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RotationNotPending.",
    retryable: false,
  }],
  [5, {
    code: 5,
    name: "RotationTimelockActive",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Rotation Timelock Active: RotationTimelockActive error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RotationTimelockActive.",
    retryable: true,
  }],
  [6, {
    code: 6,
    name: "RotationAlreadyPending",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Rotation Already Pending: RotationAlreadyPending error in admin contract.",
    resolution: "The operation has already been executed or applied; no further action required.",
    retryable: false,
  }],
  [7, {
    code: 7,
    name: "SchemaAlreadyAtTarget",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Schema Already At Target: SchemaAlreadyAtTarget error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SchemaAlreadyAtTarget.",
    retryable: false,
  }],
  [8, {
    code: 8,
    name: "SchemaMigrationFailed",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Schema Migration Failed: SchemaMigrationFailed error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for SchemaMigrationFailed.",
    retryable: false,
  }],
  [9, {
    code: 9,
    name: "UpgradeProposalNotFound",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Upgrade Proposal Not Found: UpgradeProposalNotFound error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UpgradeProposalNotFound.",
    retryable: false,
  }],
  [10, {
    code: 10,
    name: "UpgradeTimelockNotExpired",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Upgrade Timelock Not Expired: UpgradeTimelockNotExpired error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UpgradeTimelockNotExpired.",
    retryable: true,
  }],
  [11, {
    code: 11,
    name: "InsufficientApprovals",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Insufficient Approvals: InsufficientApprovals error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InsufficientApprovals.",
    retryable: false,
  }],
  [12, {
    code: 12,
    name: "UpgradeAlreadyExecuted",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Upgrade Already Executed: UpgradeAlreadyExecuted error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UpgradeAlreadyExecuted.",
    retryable: false,
  }],
  [13, {
    code: 13,
    name: "InvalidWasmHash",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Invalid Wasm Hash: InvalidWasmHash error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidWasmHash.",
    retryable: false,
  }],
  [14, {
    code: 14,
    name: "UpgradeProposalExpired",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Upgrade Proposal Expired: UpgradeProposalExpired error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for UpgradeProposalExpired.",
    retryable: false,
  }],
  [15, {
    code: 15,
    name: "TargetNotPaused",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Target Not Paused: TargetNotPaused error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TargetNotPaused.",
    retryable: false,
  }],
  [16, {
    code: 16,
    name: "PostUpgradeVerificationFailed",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Post Upgrade Verification Failed: PostUpgradeVerificationFailed error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PostUpgradeVerificationFailed.",
    retryable: false,
  }],
  [17, {
    code: 17,
    name: "ParameterOutOfBounds",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Parameter Out Of Bounds: ParameterOutOfBounds error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ParameterOutOfBounds.",
    retryable: false,
  }],
  [18, {
    code: 18,
    name: "ParameterStepTooLarge",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Parameter Step Too Large: ParameterStepTooLarge error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ParameterStepTooLarge.",
    retryable: false,
  }],
  [19, {
    code: 19,
    name: "ParameterCooldownActive",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Parameter Cooldown Active: ParameterCooldownActive error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for ParameterCooldownActive.",
    retryable: true,
  }],
  [20, {
    code: 20,
    name: "DependencyStillPaused",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Dependency Still Paused: DependencyStillPaused error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for DependencyStillPaused.",
    retryable: false,
  }],
  [21, {
    code: 21,
    name: "DuplicateApproval",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Duplicate Approval: DuplicateApproval error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for DuplicateApproval.",
    retryable: false,
  }],
  [22, {
    code: 22,
    name: "RotationToCurrentAddress",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Rotation To Current Address: RotationToCurrentAddress error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RotationToCurrentAddress.",
    retryable: false,
  }],
  [23, {
    code: 23,
    name: "RotationTargetNotReady",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Rotation Target Not Ready: RotationTargetNotReady error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for RotationTargetNotReady.",
    retryable: false,
  }],
  [24, {
    code: 24,
    name: "PeerSyncFailed",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Peer Sync Failed: PeerSyncFailed error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for PeerSyncFailed.",
    retryable: true,
  }],
  [25, {
    code: 25,
    name: "InvalidTreasuryAllocation",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Invalid Treasury Allocation: InvalidTreasuryAllocation error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidTreasuryAllocation.",
    retryable: false,
  }],
  [26, {
    code: 26,
    name: "TreasuryAllocationNotSet",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Treasury Allocation Not Set: TreasuryAllocationNotSet error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for TreasuryAllocationNotSet.",
    retryable: false,
  }],
  [27, {
    code: 27,
    name: "FeeHarvestFailed",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Fee Harvest Failed: FeeHarvestFailed error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for FeeHarvestFailed.",
    retryable: true,
  }],
  [28, {
    code: 28,
    name: "FeeHarvestNotReceived",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Fee Harvest Not Received: FeeHarvestNotReceived error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for FeeHarvestNotReceived.",
    retryable: true,
  }],
  [29, {
    code: 29,
    name: "InvalidUpgradeTarget",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Invalid Upgrade Target: InvalidUpgradeTarget error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for InvalidUpgradeTarget.",
    retryable: false,
  }],
  [30, {
    code: 30,
    name: "EmergencyPauserAlreadyRegistered",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Emergency Pauser Already Registered: EmergencyPauserAlreadyRegistered error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EmergencyPauserAlreadyRegistered.",
    retryable: false,
  }],
  [31, {
    code: 31,
    name: "EmergencyPauserLimitReached",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Emergency Pauser Limit Reached: EmergencyPauserLimitReached error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EmergencyPauserLimitReached.",
    retryable: false,
  }],
  [32, {
    code: 32,
    name: "EmergencyPauserNotFound",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Emergency Pauser Not Found: EmergencyPauserNotFound error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for EmergencyPauserNotFound.",
    retryable: false,
  }],
  [33, {
    code: 33,
    name: "LastEmergencyPauser",
    contract: "admin",
    enumName: "Error",
    category: "Admin & Emergency",
    message: "Last Emergency Pauser: LastEmergencyPauser error in admin contract.",
    resolution: "Check parameters and ensure contract prerequisites are satisfied for LastEmergencyPauser.",
    retryable: false,
  }],
]);

// Consolidated map across all contracts
export const ALL_CONTRACT_ERRORS: ReadonlyMap<GridPayContractType, ReadonlyMap<number, GridPayErrorDescriptor>> = new Map([
  ['payment', PAYMENT_ERRORS],
  ['escrow', ESCROW_ERRORS],
  ['refund', REFUND_ERRORS],
  ['admin', ADMIN_ERRORS],
]);

/**
 * Extract a numeric Soroban contract error code from any error representation.
 */
export function extractErrorCode(raw: unknown): number | null {
  if (typeof raw === 'number' && Number.isInteger(raw) && raw >= 0) {
    return raw;
  }

  if (typeof raw === 'string') {
    // Matches: Error(Contract, #123) or Error(Contract, 123)
    const contractMatch = raw.match(/Error\(Contract,\s*#?(\d+)\)/i);
    if (contractMatch && contractMatch[1]) {
      return parseInt(contractMatch[1], 10);
    }

    // Matches: "code": 123 or code: 123
    const codeMatch = raw.match(/\bcode["']?\s*:\s*(\d+)/i);
    if (codeMatch && codeMatch[1]) {
      return parseInt(codeMatch[1], 10);
    }

    // Matches: error code 123 or contract error: 123
    const errMatch = raw.match(/(?:contract\s+error|error\s+code)\s*[:#]?\s*(\d+)/i);
    if (errMatch && errMatch[1]) {
      return parseInt(errMatch[1], 10);
    }

    // Pure number string
    if (/^\d+$/.test(raw.trim())) {
      return parseInt(raw.trim(), 10);
    }
  }

  if (raw && typeof raw === 'object') {
    const obj = raw as Record<string, unknown>;

    // Direct code field
    if (typeof obj['code'] === 'number' && Number.isInteger(obj['code'])) {
      return obj['code'];
    }

    // RPC simulateTransaction / error field
    if (typeof obj['error'] === 'string') {
      const code = extractErrorCode(obj['error']);
      if (code !== null) return code;
    }

    // JS Error object with message
    if (typeof obj['message'] === 'string') {
      const code = extractErrorCode(obj['message']);
      if (code !== null) return code;
    }

    // Nested result object
    if (obj['result'] && typeof obj['result'] === 'object') {
      const code = extractErrorCode(obj['result']);
      if (code !== null) return code;
    }
  }

  return null;
}

/**
 * Known non-contract failure signatures that the checkout widget must surface
 * with actionable recovery instructions (insufficient balance, missing
 * trustline / unwhitelisted token, rate limiting, expired session).
 */
interface KnownFailureSignature {
  readonly name: string;
  readonly category: string;
  readonly message: string;
  readonly resolution: string;
  readonly retryable: boolean;
  readonly pattern: RegExp;
}

const KNOWN_FAILURE_SIGNATURES: readonly KnownFailureSignature[] = [
  {
    name: 'InsufficientBalance',
    category: 'Pre-flight / Balance',
    message: 'Insufficient token balance to cover the payment amount and fees.',
    resolution: 'Top up the customer token balance or reduce the payment amount before retrying.',
    retryable: false,
    pattern: /insufficient\s+(token\s+)?balance|balance\s+(is\s+)?too\s+low|underfunded/i,
  },
  {
    name: 'TrustlineMissing',
    category: 'Pre-flight / Trustline',
    message: 'The customer account has no SEP-41 trustline for the selected token.',
    resolution: 'Establish a trustline for the token in the customer wallet before retrying the payment.',
    retryable: false,
    pattern: /trustline|not\s+trusted|missing\s+trust|no\s+trust\s*line/i,
  },
  {
    name: 'TokenNotWhitelisted',
    category: 'Pre-flight / Token',
    message: 'The selected token is not whitelisted for this merchant.',
    resolution: 'Choose a supported SEP-41 asset or ask the merchant to whitelist the token.',
    retryable: false,
    pattern: /not\s+whitelisted|unwhitelisted|token\s+not\s+allowed|unsupported\s+token/i,
  },
  {
    name: 'AllowanceExceeded',
    category: 'Pre-flight / Allowance',
    message: 'The SEP-41 allowance is insufficient for the requested transfer.',
    resolution: 'Approve a larger allowance for the GridPay payment contract and retry.',
    retryable: false,
    pattern: /allowance|approve\s+amount|insufficient\s+allowance/i,
  },
  {
    name: 'RateLimitReached',
    category: 'Operational / Rate Limit',
    message: 'A rate limit was reached while processing the payment.',
    resolution: 'Wait for the rate limit window to reset before retrying the payment.',
    retryable: true,
    pattern: /rate\s*limit|too\s+many\s+requests|429/i,
  },
  {
    name: 'SessionExpired',
    category: 'Checkout / Session',
    message: 'The checkout session has expired.',
    resolution: 'Ask the merchant to create a new checkout session and retry.',
    retryable: false,
    pattern: /session\s+expired|checkout\s+expired|payment\s+expired/i,
  },
];

function matchKnownFailure(rawError: unknown): KnownFailureSignature | null {
  let text = '';
  if (typeof rawError === 'string') {
    text = rawError;
  } else if (rawError instanceof Error) {
    text = rawError.message;
  } else if (rawError && typeof rawError === 'object') {
    const obj = rawError as Record<string, unknown>;
    const parts: string[] = [];
    if (typeof obj['message'] === 'string') parts.push(obj['message']);
    if (typeof obj['error'] === 'string') parts.push(obj['error']);
    if (typeof obj['status'] === 'number') parts.push(String(obj['status']));
    text = parts.join(' ');
  }

  if (!text) {
    return null;
  }

  for (const signature of KNOWN_FAILURE_SIGNATURES) {
    if (signature.pattern.test(text)) {
      return signature;
    }
  }
  return null;
}

/**
 * Decode any raw error from Soroban RPC simulation or transaction submission
 * into a strongly-typed GridPayContractError.
 *
 * Handles contract reverts (numeric codes) as well as common non-contract
 * failures surfaced by the checkout widget: insufficient balance, missing
 * trustline / unwhitelisted token, allowance exhaustion, rate limiting, and
 * expired sessions. Each result carries a category, human-readable message,
 * remediation guidance, and a retryable flag.
 *
 * @param rawError Any error object, RPC response, string, or code
 * @param targetContract Optional contract hint ('payment' | 'escrow' | 'refund' | 'admin')
 * @returns Decoded GridPayContractError or null if not a recognized error
 */
export function decodeGridPayError(
  rawError: unknown,
  targetContract?: GridPayContractType
): GridPayContractError | null {
  const code = extractErrorCode(rawError);
  if (code !== null) {
    // If contract hint provided, look up in that specific contract first
    if (targetContract) {
      const descriptor = ALL_CONTRACT_ERRORS.get(targetContract)?.get(code);
      if (descriptor) {
        return {
          ...descriptor,
          rawError,
        };
      }
    }

    // Look through contracts in standard priority order: payment -> escrow -> refund -> admin
    const searchOrder: GridPayContractType[] = ['payment', 'escrow', 'refund', 'admin'];
    for (const c of searchOrder) {
      const descriptor = ALL_CONTRACT_ERRORS.get(c)?.get(code);
      if (descriptor) {
        return {
          ...descriptor,
          rawError,
        };
      }
    }

    // Generic fallback if numeric code is recognized as contract error pattern
    return {
      contract: targetContract ?? 'unknown',
      code,
      name: `UnknownContractError_${code}`,
      enumName: 'Unknown',
      category: 'Unmapped',
      message: `Soroban contract reverted with unmapped error code ${code}.`,
      resolution: 'Consult contract source code or docs/ERROR_CODES.md for error resolution.',
      retryable: false,
      action: 'contact-support',
      rawError,
    };
  }

  // Non-contract failures (pre-flight checks, RPC/HTTP errors, wallet errors)
  const signature = matchKnownFailure(rawError);
  if (signature) {
    return {
      contract: targetContract ?? 'unknown',
      code: -1,
      name: signature.name,
      enumName: 'ClientError',
      category: signature.category,
      message: signature.message,
      resolution: signature.resolution,
      retryable: signature.retryable,
      action: 'contact-support',
      rawError,
    };
  }

  return null;
}

/**
 * Determine if an unknown error represents a recognized Soroban contract revert.
 */
export function isContractError(error: unknown): boolean {
  return extractErrorCode(error) !== null;
}

/**
 * Determine if an unknown error is any recognized GridPay failure (contract
 * revert or known client-side failure such as insufficient balance).
 */
export function isRecognizedGridPayError(error: unknown, targetContract?: GridPayContractType): boolean {
  return decodeGridPayError(error, targetContract) !== null;
}

/**
 * Check if a contract error is transient/retryable (rate limits, timeouts, stale feeds).
 */
export function isRetryableError(error: unknown, targetContract?: GridPayContractType): boolean {
  const decoded = decodeGridPayError(error, targetContract);
  return decoded !== null && decoded.retryable;
}

/**
 * Returns a human-friendly error string with remediation guidance.
 */
export function formatDiagnosticError(error: unknown, targetContract?: GridPayContractType): string {
  const decoded = decodeGridPayError(error, targetContract);
  if (!decoded) {
    return error instanceof Error ? error.message : String(error);
  }
  return `[${decoded.contract.toUpperCase()}::${decoded.name} (#${decoded.code})] ${decoded.message}\nRemediation: ${decoded.resolution}`;
}

// ============================================================================
// DIAGNOSTIC REDACTION
// ============================================================================

/**
 * Field names (case-insensitive) that must never leave the client when a user
 * copies debug diagnostics for a support ticket.
 */
const SENSITIVE_FIELD_PATTERNS: ReadonlyArray<RegExp> = [
  /memo/i,
  /auth/i,
  /signature/i,
  /secret/i,
  /private/i,
  /seed/i,
  /passphrase/i,
  /token/i,
  /api[_-]?key/i,
  /authorization/i,
  /credential/i,
];

const REDACTED = '[REDACTED]';

function isSensitiveKey(key: string): boolean {
  return SENSITIVE_FIELD_PATTERNS.some((pattern) => pattern.test(key));
}

/**
 * Recursively strip sensitive memo/auth payload fields from a diagnostics
 * object so it can be safely copied into a support ticket.
 *
 * Handles nested objects, arrays, and circular references. Non-object values
 * are returned unchanged.
 */
export function redactDiagnostics<T>(payload: T): T {
  const seen = new WeakSet<object>();

  const walk = (value: unknown): unknown => {
    if (value === null || typeof value !== 'object') {
      return value;
    }

    if (seen.has(value as object)) {
      return '[Circular]';
    }
    seen.add(value as object);

    if (Array.isArray(value)) {
      return value.map((item) => walk(item));
    }

    const result: Record<string, unknown> = {};
    for (const [key, val] of Object.entries(value as Record<string, unknown>)) {
      result[key] = isSensitiveKey(key) ? REDACTED : walk(val);
    }
    return result;
  };

  return walk(payload) as T;
}
