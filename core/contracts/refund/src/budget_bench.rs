//! Soroban CPU / memory / ledger-footprint budget benchmark suite for the
//! refund contract (issue #559).
//!
//! Each benchmark runs under a deterministic `Env::default()`, resets the
//! budget to the default limits immediately before the single measured
//! entry-point call, records CPU instructions, memory bytes, and ledger
//! read/write footprint (entries and bytes), prints one markdown row, and
//! asserts every metric is below its ceiling and within the Soroban
//! Mainnet single-transaction caps (100M CPU instructions, 40 read /
//! 25 write footprint entries). Hard maximums mean a PR introducing an
//! O(n^2) loop in a benchmarked flow fails the gate instead of silently
//! raising resource fees.
//!
//! When `BUDGET_METRICS_OUT` is set, each benchmark appends one JSON Lines
//! record consumed by `scripts/compare-budget-bench.py` alongside the
//! payment and escrow suites.
//!
//! Entrypoint naming note: this contract has no `commit_vote` /
//! `reveal_vote` / `finalize_case` / `process_batch_refund` /
//! `verify_rma_and_refund` / `claim_buyer_protection` entry points. The
//! benchmarks cover the actual equivalents: `cast_arbitration_vote`,
//! `close_arbitration_case`, `process_refund_batch`,
//! `confirm_rma_delivery`, and `claim_buyer_protection_payout`.
//!
//! Run: `cargo test --manifest-path core/Cargo.toml -p refund --
//! budget_bench --nocapture`, or `make budget-bench` from `core/`.
#![cfg(test)]

extern crate std;

use crate::{
    AutoRefundCondition, BuyerProtectionConfig, ExternalCurrency, ExternalPayment,
    ExternalPaymentStatus, FulfillmentTimeoutCondition, RefundContract, RefundContractClient,
    RefundReasonCode,
};
use soroban_sdk::{
    contract, contractimpl,
    testutils::{Address as _, Ledger as _},
    token, Address, BytesN, Env, String, Vec,
};

struct Fixture {
    env: Env,
    admin: Address,
    merchant: Address,
    customer: Address,
    contract_id: Address,
    refund: RefundContractClient<'static>,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(10_000);
    let admin = Address::generate(&env);
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let contract_id = env.register(RefundContract, ());
    let refund = RefundContractClient::new(&env, &contract_id);
    refund.initialize(&admin);
    Fixture {
        env,
        admin,
        merchant,
        customer,
        contract_id,
        refund,
    }
}

fn request_refund(f: &Fixture, payment_id: u64) -> u64 {
    let token = Address::generate(&f.env);
    f.refund.request_refund(
        &f.merchant,
        &payment_id,
        &f.customer,
        &500i128,
        &1_000i128,
        &token,
        &String::from_str(&f.env, "bench"),
        &RefundReasonCode::Other,
        &0u64,
    )
}

#[test]
fn budget_bench_refund_request_refund() {
    let f = setup();
    print_header();
    let token = Address::generate(&f.env);
    let reason = String::from_str(&f.env, "bench");
    let (_, m) = measure(&f.env, || {
        f.refund.request_refund(
            &f.merchant,
            &1u64,
            &f.customer,
            &500i128,
            &1_000i128,
            &token,
            &reason,
            &RefundReasonCode::Other,
            &0u64,
        )
    });
    report_and_assert("refund", "request_refund", m, HEAVY);
}

/// Minimal stand-in for the payment contract consulted by
/// `evaluate_auto_refund`, following `test_auto_refund.rs`.
#[contract]
struct BenchMockPaymentContract;

#[contractimpl]
impl BenchMockPaymentContract {
    pub fn set_payment(env: Env, payment: ExternalPayment) {
        env.storage().instance().set(&0u32, &payment);
    }

    pub fn get_payment(env: Env, payment_id: u64) -> ExternalPayment {
        let payment: ExternalPayment = env.storage().instance().get(&0u32).unwrap();
        assert_eq!(payment.id, payment_id);
        payment
    }

    pub fn check_payment_customer(env: Env, payment_id: u64, customer: Address) -> bool {
        let payment: ExternalPayment = env.storage().instance().get(&0u32).unwrap();
        payment.id == payment_id
            && payment.customer == customer
            && payment.status == ExternalPaymentStatus::Completed
    }
}

#[test]
fn budget_bench_refund_evaluate_auto_refund() {
    let f = setup();
    print_header();
    let token = Address::generate(&f.env);
    let mock_id = f.env.register(BenchMockPaymentContract, ());
    BenchMockPaymentContractClient::new(&f.env, &mock_id).set_payment(&ExternalPayment {
        id: 7,
        customer: f.customer.clone(),
        merchant: f.merchant.clone(),
        amount: 10_000,
        token,
        currency: ExternalCurrency::USDC,
        status: ExternalPaymentStatus::Completed,
        created_at: 1_000,
        expires_at: 0,
        metadata: String::from_str(&f.env, ""),
        notes: String::from_str(&f.env, ""),
        refunded_amount: 0,
    });
    f.refund
        .set_payment_contract_address(&f.admin, &mock_id);
    let trigger_id = f.refund.register_auto_refund_trigger(
        &f.merchant,
        &7u64,
        &AutoRefundCondition::FulfillmentTimeout(FulfillmentTimeoutCondition {
            fulfillment_deadline: 9_000,
        }),
        &2_500u32,
    );
    let (triggered, m) = measure(&f.env, || f.refund.evaluate_auto_refund(&trigger_id));
    assert!(triggered);
    report_and_assert("refund", "evaluate_auto_refund", m, HEAVY);
}

/// Create a rejected refund and escalate it to an arbitration case.
fn make_arbitration_case(f: &Fixture, payment_id: u64) -> u64 {
    let refund_id = request_refund(f, payment_id);
    f.refund
        .reject_refund(&f.admin, &refund_id, &String::from_str(&f.env, "rejected"));
    let fee_token_admin = Address::generate(&f.env);
    let fee_token = f
        .env
        .register_stellar_asset_contract_v2(fee_token_admin)
        .address();
    token::StellarAssetClient::new(&f.env, &fee_token).mint(&f.customer, &1_000i128);
    f.refund
        .escalate_to_arbitration(&f.customer, &refund_id, &fee_token, &300i128)
}

#[test]
fn budget_bench_refund_select_arbitration_panel() {
    // 55 registered arbitrators: panel selection must stay comfortably
    // below the Mainnet CPU/footprint caps even with a large registry.
    let f = setup();
    print_header();
    for _ in 0..55 {
        let arbitrator = Address::generate(&f.env);
        f.refund.register_arbitrator(&f.admin, &arbitrator);
    }
    for (panel_size, name) in [
        (3u32, "select_arbitration_panel_3_of_55"),
        (5u32, "select_arbitration_panel_5_of_55"),
        (7u32, "select_arbitration_panel_7_of_55"),
    ] {
        let case_id = make_arbitration_case(&f, u64::from(panel_size));
        let seed = BytesN::from_array(&f.env, &[7u8; 32]);
        let (panel, m) = measure(&f.env, || {
            f.refund
                .select_arbitration_panel(&f.admin, &case_id, &panel_size, &seed)
        });
        assert_eq!(panel.len(), panel_size);
        report_and_assert("refund", name, m, BATCH);
    }
}

#[test]
fn budget_bench_refund_arbitration_vote_and_close() {
    let f = setup();
    print_header();
    let mut arbitrators = Vec::new(&f.env);
    for _ in 0..3 {
        let arbitrator = Address::generate(&f.env);
        f.refund.register_arbitrator(&f.admin, &arbitrator);
        arbitrators.push_back(arbitrator);
    }
    let case_id = make_arbitration_case(&f, 1);
    let reasoning = BytesN::from_array(&f.env, &[0u8; 32]);
    let first = arbitrators.get(0).unwrap();
    let (_, m) = measure(&f.env, || {
        f.refund
            .cast_arbitration_vote(&first, &case_id, &true, &reasoning)
    });
    report_and_assert("refund", "cast_arbitration_vote", m, LIGHT);
    for i in 1..3 {
        let arbitrator = arbitrators.get(i).unwrap();
        f.refund
            .cast_arbitration_vote(&arbitrator, &case_id, &true, &reasoning);
    }
    let (_, m) = measure(&f.env, || f.refund.close_arbitration_case(&case_id));
    report_and_assert("refund", "close_arbitration_case", m, HEAVY);
}

#[test]
fn budget_bench_refund_process_batch_10() {
    let f = setup();
    print_header();
    let mut ids = Vec::new(&f.env);
    for payment_id in 1..=10u64 {
        ids.push_back(request_refund(&f, payment_id));
    }
    f.refund.approve_refund_batch(&f.admin, &ids);
    let (results, m) = measure(&f.env, || f.refund.process_refund_batch(&f.admin, &ids));
    assert_eq!(results.len(), 10);
    report_and_assert("refund", "process_refund_batch_10", m, BATCH);
}

#[test]
fn budget_bench_refund_confirm_rma_delivery() {
    let f = setup();
    print_header();
    let carrier = Address::generate(&f.env);
    let asset = f
        .env
        .register_stellar_asset_contract_v2(f.admin.clone())
        .address();
    token::StellarAssetClient::new(&f.env, &asset).mint(&f.merchant, &1_000i128);
    let refund_id = f.refund.request_refund(
        &f.merchant,
        &1u64,
        &f.customer,
        &50i128,
        &50i128,
        &asset,
        &String::from_str(&f.env, "defect"),
        &RefundReasonCode::ProductDefect,
        &0u64,
    );
    f.refund
        .approve_refund_with_rma(&f.merchant, &refund_id, &carrier, &20u64);
    let commitment = BytesN::from_array(&f.env, &[1u8; 32]);
    f.refund
        .submit_rma_tracking(&f.customer, &refund_id, &commitment);
    let attestation = BytesN::from_array(&f.env, &[2u8; 32]);
    let (_, m) = measure(&f.env, || {
        f.refund
            .confirm_rma_delivery(&f.merchant, &refund_id, &attestation)
    });
    report_and_assert("refund", "confirm_rma_delivery", m, LIGHT);
}

#[test]
fn budget_bench_refund_claim_buyer_protection() {
    let f = setup();
    print_header();
    let asset = f
        .env
        .register_stellar_asset_contract_v2(f.admin.clone())
        .address();
    let issuer = token::StellarAssetClient::new(&f.env, &asset);
    issuer.mint(&f.admin, &500i128);
    issuer.mint(&f.merchant, &150i128);
    f.refund.set_buyer_protection_config(
        &f.admin,
        &BuyerProtectionConfig {
            enabled: true,
            max_payout_per_claim: 100,
            max_payout_per_merchant: 150,
            fee_allocation_bps: 0,
        },
    );
    f.refund
        .fund_buyer_protection_pool(&f.admin, &asset, &500i128);
    let refund_id = f.refund.request_refund(
        &f.merchant,
        &1u64,
        &f.customer,
        &200i128,
        &200i128,
        &asset,
        &String::from_str(&f.env, "adjudicated refund"),
        &RefundReasonCode::Other,
        &0u64,
    );
    f.refund.approve_refund(&f.admin, &refund_id);
    f.env.as_contract(&f.contract_id, || {
        RefundContract::mark_arbitration_award(&f.env, refund_id)
    });
    let (payout, m) = measure(&f.env, || {
        f.refund.claim_buyer_protection_payout(&f.customer, &refund_id)
    });
    assert_eq!(payout, 100);
    report_and_assert("refund", "claim_buyer_protection_payout", m, HEAVY);
}
// ---------------------------------------------------------------------------
// Shared budget-benchmark harness.
//
// Soroban Mainnet single-transaction hard caps documented by the issue:
// 100M CPU instructions and a ledger footprint of 40 read / 25 write
// entries. Read/write byte caps below are the corresponding per-transaction
// byte budgets used as placeholder ceilings until measured baselines land.
//
// Ceilings are PLACEHOLDERS derived from the pre-existing provisional
// budgets in this repo (single-operation ceilings of 15M-40M CPU /
// 8M-15M memory bytes, scaled for batch sizes and capped at the Mainnet
// limits above). They are not measured baselines. Once CI prints real
// numbers, tighten each ceiling to `baseline * 1.15` (15% regression
// margin) per the issue specification.
// ---------------------------------------------------------------------------

/// Mainnet per-transaction CPU instruction cap.
const MAINNET_CPU_CAP: u64 = 100_000_000;
/// Mainnet per-transaction memory cap (40 MiB).
const MAINNET_MEM_CAP: u64 = 40 * 1024 * 1024;
/// Mainnet ledger footprint cap: read entries per transaction.
const MAINNET_READ_ENTRIES_CAP: u64 = 40;
/// Mainnet ledger footprint cap: write entries per transaction.
const MAINNET_WRITE_ENTRIES_CAP: u64 = 25;
/// Placeholder per-transaction disk-read byte budget.
const READ_BYTES_CAP: u64 = 200_000;
/// Placeholder per-transaction write byte budget.
const WRITE_BYTES_CAP: u64 = 100_000;

#[derive(Clone, Copy)]
struct Ceilings {
    cpu: u64,
    mem: u64,
    read_entries: u64,
    write_entries: u64,
    read_bytes: u64,
    write_bytes: u64,
}

impl Ceilings {
    const fn new(cpu: u64, mem: u64) -> Self {
        Self {
            cpu,
            mem,
            read_entries: MAINNET_READ_ENTRIES_CAP,
            write_entries: MAINNET_WRITE_ENTRIES_CAP,
            read_bytes: READ_BYTES_CAP,
            write_bytes: WRITE_BYTES_CAP,
        }
    }
}

/// Light single-operation placeholder (pre-existing `create_*` budget).
const LIGHT: Ceilings = Ceilings::new(25_000_000, 10_000_000);
/// Heavy single-operation placeholder (pre-existing `complete_*`/`release_*`
/// budget).
const HEAVY: Ceilings = Ceilings::new(40_000_000, 15_000_000);
/// Batch placeholder: scaled toward, but kept below, the Mainnet caps so a
/// batch that would not fit in one Mainnet transaction fails here first.
const BATCH: Ceilings = Ceilings::new(90_000_000, 35_000_000);

#[derive(Clone, Copy, Default)]
struct Metrics {
    cpu: u64,
    mem: u64,
    read_entries: u64,
    write_entries: u64,
    read_bytes: u64,
    write_bytes: u64,
}

/// Reset the budget to the deterministic default limits (no unlimited-budget
/// bypass on the measured invocation), run exactly one entry-point call,
/// and capture CPU, memory, and ledger read/write footprint for it.
///
/// `resources()` describes the last top-level invocation, so the closure
/// must contain only the measured call; all fixture setup belongs outside.
fn measure<R>(env: &Env, f: impl FnOnce() -> R) -> (R, Metrics) {
    env.cost_estimate().budget().reset_default();
    let result = f();
    let budget = env.cost_estimate().budget();
    let resources = env.cost_estimate().resources();
    let metrics = Metrics {
        cpu: budget.cpu_instruction_cost(),
        mem: budget.memory_bytes_cost(),
        read_entries: resources.disk_read_entries as u64
            + resources.memory_read_entries as u64,
        write_entries: resources.write_entries as u64,
        read_bytes: resources.disk_read_bytes as u64,
        write_bytes: resources.write_bytes as u64,
    };
    (result, metrics)
}

/// Read the compiled WASM size (bytes) for a contract from the
/// `WASM_BYTES_<CONTRACT_UPPER>` env var set by CI. Defaults to 0 when unset
/// so the test runs standalone without a WASM build.
fn wasm_bytes_for(contract: &str) -> u64 {
    let key = std::format!("WASM_BYTES_{}", contract.to_ascii_uppercase());
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Append one JSON Lines record to `BUDGET_METRICS_OUT` when that env var is
/// set. No-op otherwise. Records are appended (never truncated) so the
/// payment, escrow, and refund suites can share one output file in a single
/// `make budget-bench` run; the Makefile removes any stale file first.
/// Built by hand so no `serde` dev-dependency is required.
fn write_metric_jsonl(contract: &str, entrypoint: &str, m: &Metrics, c: &Ceilings) {
    use std::io::Write;
    let Some(path) = std::env::var("BUDGET_METRICS_OUT").ok().filter(|p| !p.is_empty()) else {
        return;
    };
    let line = std::format!(
        concat!(
            "{{\"contract\":\"{}\",\"entrypoint\":\"{}\",",
            "\"cpu_insns\":{},\"mem_bytes\":{},\"wasm_bytes\":{},",
            "\"cpu_ceiling\":{},\"mem_ceiling\":{},",
            "\"read_entries\":{},\"write_entries\":{},",
            "\"read_bytes\":{},\"write_bytes\":{},",
            "\"read_entries_ceiling\":{},\"write_entries_ceiling\":{},",
            "\"read_bytes_ceiling\":{},\"write_bytes_ceiling\":{}}}"
        ),
        contract,
        entrypoint,
        m.cpu,
        m.mem,
        wasm_bytes_for(contract),
        c.cpu,
        c.mem,
        m.read_entries,
        m.write_entries,
        m.read_bytes,
        m.write_bytes,
        c.read_entries,
        c.write_entries,
        c.read_bytes,
        c.write_bytes
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = std::writeln!(f, "{line}");
    }
}

fn report_and_assert(contract: &str, name: &str, m: Metrics, c: Ceilings) {
    std::println!(
        "| {} | {} | {} | {} | {} | {} | {} |",
        name, m.cpu, m.mem, m.read_entries, m.write_entries, m.read_bytes, m.write_bytes
    );
    write_metric_jsonl(contract, name, &m, &c);
    assert!(c.cpu <= MAINNET_CPU_CAP, "{name}: cpu ceiling above Mainnet cap");
    assert!(c.mem <= MAINNET_MEM_CAP, "{name}: mem ceiling above Mainnet cap");
    assert!(m.cpu < c.cpu, "{name}: cpu {} >= ceiling {}", m.cpu, c.cpu);
    assert!(m.mem < c.mem, "{name}: mem {} >= ceiling {}", m.mem, c.mem);
    assert!(
        m.read_entries <= c.read_entries,
        "{name}: read entries {} > ceiling {}",
        m.read_entries, c.read_entries
    );
    assert!(
        m.write_entries <= c.write_entries,
        "{name}: write entries {} > ceiling {}",
        m.write_entries, c.write_entries
    );
    assert!(
        m.read_bytes <= c.read_bytes,
        "{name}: read bytes {} > ceiling {}",
        m.read_bytes, c.read_bytes
    );
    assert!(
        m.write_bytes <= c.write_bytes,
        "{name}: write bytes {} > ceiling {}",
        m.write_bytes, c.write_bytes
    );
}

fn print_header() {
    std::println!("| entry point | cpu | mem | read entries | write entries | read bytes | write bytes |");
}
