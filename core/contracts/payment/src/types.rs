//! Domain types for the payment contract.
//!
//! These are the authoritative `#[contracttype]` definitions; `lib.rs`
//! re-exports them so existing `crate::Payment` (etc.) paths, the contract
//! spec/XDR layout, and downstream bindings are unchanged. Storage keys
//! (`DataKey` and friends) stay in `lib.rs`/`storage.rs`.

use soroban_sdk::{contracttype, Address, Bytes, BytesN, String, Symbol, Vec};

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
