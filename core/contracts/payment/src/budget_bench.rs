//! Soroban CPU / memory / ledger-footprint budget regression gate for the
//! payment contract (issues #252, #378, #558).
//!
//! Each benchmark runs under a deterministic `Env::default()`, resets the
//! budget to the default limits immediately before the single measured
//! entry-point call, records CPU instructions, memory bytes, and ledger
//! read/write footprint (entries and bytes), prints one markdown row, and
//! asserts every metric is below its ceiling and within the Soroban
//! Mainnet single-transaction caps (100M CPU instructions, 40 read /
//! 25 write footprint entries).
//!
//! When `BUDGET_METRICS_OUT` is set, each benchmark appends one JSON Lines
//! record consumed by `scripts/compare-budget-bench.py`:
//!
//! ```jsonc
//! {"contract":"payment","entrypoint":"create_payment","cpu_insns":0,"mem_bytes":0,"wasm_bytes":0,"cpu_ceiling":25000000,"mem_ceiling":10000000,"read_entries":0,"write_entries":0,"read_bytes":0,"write_bytes":0,"read_entries_ceiling":40,"write_entries_ceiling":25,"read_bytes_ceiling":200000,"write_bytes_ceiling":100000}
//! ```
//!
//! Entrypoint naming note: the issue's `batch_settle_payments` and
//! `claim_merkle_rebate` correspond to this contract's
//! `create_payment_batch_optimized` and `claim_rebate` (Merkle rebate
//! pool) entry points; the split benchmark covers
//! `create_split_payment` / `execute_split_settlement` with 5 recipients
//! (the contract's split model is a flat share list, not a DAG).
//!
//! Escrow benchmarks previously hosted here moved to
//! `core/contracts/escrow/src/budget_bench.rs` (issue #560) so each
//! contract's metrics are emitted by its own crate without duplicate
//! `(contract, entrypoint)` records.
//!
//! Run: `make budget-bench` (from `core/`), or
//! `cargo test -p payments budget_bench -- --nocapture --test-threads=1`.
#![cfg(test)]

extern crate std;

use crate::{
    BatchPaymentEntry, Currency, FeeConfig, PaymentContract, PaymentContractClient,
    SplitRecipient,
};
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    token, xdr::ToXdr, Address, BytesN, Env, String, Vec,
};

struct Fixture {
    env: Env,
    admin: Address,
    customer: Address,
    merchant: Address,
    token: Address,
    contract_id: Address,
    payment: PaymentContractClient<'static>,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let admin = Address::generate(&env);
    let customer = Address::generate(&env);
    let merchant = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(token_admin)
        .address();
    let contract_id = env.register(PaymentContract, ());
    let payment = PaymentContractClient::new(&env, &contract_id);
    payment.initialize(&admin);
    payment.set_fee_config(
        &admin,
        &FeeConfig {
            fee_bps: 100,
            min_fee: 0,
            max_fee: 0,
            treasury: admin.clone(),
            fee_token: token_id.clone(),
            active: true,
        },
    );
    let issuer = token::StellarAssetClient::new(&env, &token_id);
    issuer.mint(&customer, &100_000_000i128);
    issuer.mint(&admin, &100_000_000i128);
    token::Client::new(&env, &token_id).approve(
        &customer,
        &contract_id,
        &100_000_000i128,
        &u32::MAX,
    );
    Fixture {
        env,
        admin,
        customer,
        merchant,
        token: token_id,
        contract_id,
        payment,
    }
}

#[test]
fn budget_bench_payment_core_flows() {
    let f = setup();
    print_header();
    let meta = String::from_str(&f.env, "");

    let (id, m) = measure(&f.env, || {
        f.payment.create_payment(
            &f.customer,
            &f.merchant,
            &10_000i128,
            &f.token,
            &Currency::USDC,
            &0u64,
            &meta,
        )
    });
    report_and_assert("payment", "create_payment", m, LIGHT);

    let (_, m) = measure(&f.env, || f.payment.complete_payment(&f.admin, &id));
    report_and_assert("payment", "complete_payment", m, HEAVY);

    let reason = String::from_str(&f.env, "bench");
    let (_, m) = measure(&f.env, || f.payment.pause_contract(&f.admin, &reason));
    report_and_assert(
        "payment",
        "pause_contract",
        m,
        Ceilings::new(15_000_000, 8_000_000),
    );
}

fn batch_entries(f: &Fixture, count: u32) -> Vec<BatchPaymentEntry> {
    let mut entries = Vec::new(&f.env);
    for _ in 0..count {
        entries.push_back(BatchPaymentEntry {
            customer: f.customer.clone(),
            merchant: f.merchant.clone(),
            amount: 1_000,
            token: f.token.clone(),
            currency: Currency::USDC,
            expiration_duration: 0,
            metadata: String::from_str(&f.env, ""),
        });
    }
    entries
}

#[test]
fn budget_bench_payment_batch_10_and_25() {
    // The contract caps batches at 50 entries (`validate_batch_size`); 10
    // and 25 are the issue's representative sizes. A fresh fixture per
    // size keeps rate-limit / velocity state from leaking between runs.
    for (count, name) in [
        (10u32, "create_payment_batch_optimized_10"),
        (25u32, "create_payment_batch_optimized_25"),
    ] {
        let f = setup();
        print_header();
        let entries = batch_entries(&f, count);
        let (results, m) = measure(&f.env, || {
            f.payment
                .create_payment_batch_optimized(&f.admin, &entries)
        });
        assert_eq!(results.len(), count);
        report_and_assert("payment", name, m, BATCH);
    }
}

#[test]
fn budget_bench_payment_split_5_recipients() {
    let f = setup();
    print_header();
    let mut recipients = Vec::new(&f.env);
    for _ in 0..5 {
        recipients.push_back(SplitRecipient {
            address: Address::generate(&f.env),
            share_bps: 2_000,
        });
    }
    let (payment_id, m) = measure(&f.env, || {
        f.payment.create_split_payment(
            &f.customer,
            &f.merchant,
            &100_000i128,
            &f.token,
            &recipients,
        )
    });
    report_and_assert("payment", "create_split_payment_5_recipients", m, HEAVY);

    let (_, m) = measure(&f.env, || {
        f.payment.execute_split_settlement(&f.admin, &payment_id)
    });
    report_and_assert("payment", "execute_split_settlement_5_recipients", m, HEAVY);
}

#[test]
fn budget_bench_payment_capture_preauth() {
    let f = setup();
    print_header();
    let now = f.env.ledger().timestamp();
    let auth_id = f.payment.authorize_payment(
        &f.customer,
        &f.merchant,
        &f.token,
        &5_000i128,
        &(now + 3_600),
        &String::from_str(&f.env, "bench"),
    );
    let (_, m) = measure(&f.env, || {
        f.payment.capture_payment(&f.merchant, &auth_id, &5_000i128)
    });
    report_and_assert("payment", "capture_payment", m, HEAVY);
}

#[test]
fn budget_bench_payment_close_streaming_channel() {
    let f = setup();
    print_header();
    let channel_id = f.payment.open_streaming_channel(
        &f.customer,
        &f.merchant,
        &f.token,
        &1_000i128,
        &10i128,
        &1_000u64,
        &1_100u64,
    );
    f.env.ledger().set_timestamp(1_060);
    let (_, m) = measure(&f.env, || {
        f.payment.close_streaming_channel(&f.customer, &channel_id)
    });
    report_and_assert("payment", "close_streaming_channel", m, HEAVY);
}

fn rebate_leaf_hash(
    env: &Env,
    contract: &Address,
    pool_id: u64,
    index: u32,
    claimant: &Address,
    amount: i128,
) -> BytesN<32> {
    let mut data = soroban_sdk::Bytes::new(env);
    data.extend_from_slice(b"GRIDPAY_REBATE_V1");
    data.append(&contract.clone().to_xdr(env));
    data.extend_from_array(&pool_id.to_be_bytes());
    data.extend_from_array(&index.to_be_bytes());
    data.append(&claimant.clone().to_xdr(env));
    data.extend_from_array(&amount.to_be_bytes());
    env.crypto().sha256(&data).into()
}

fn rebate_hash_pair(env: &Env, a: &BytesN<32>, b: &BytesN<32>) -> BytesN<32> {
    let mut left = a.clone();
    let mut right = b.clone();
    if right.to_array() < left.to_array() {
        core::mem::swap(&mut left, &mut right);
    }
    let mut data = soroban_sdk::Bytes::from_array(env, &[0x01u8]);
    data.extend_from_array(&left.to_array());
    data.extend_from_array(&right.to_array());
    env.crypto().sha256(&data).into()
}

#[test]
fn budget_bench_payment_claim_merkle_rebate() {
    let f = setup();
    print_header();
    // Two-leaf Merkle tree; the claimant's proof is the sibling leaf.
    let claimant = Address::generate(&f.env);
    let other = Address::generate(&f.env);
    let leaf0 = rebate_leaf_hash(&f.env, &f.contract_id, 1, 0, &claimant, 100);
    let leaf1 = rebate_leaf_hash(&f.env, &f.contract_id, 1, 1, &other, 50);
    let root = rebate_hash_pair(&f.env, &leaf0, &leaf1);
    let pool_id = f
        .payment
        .create_rebate_pool(&f.admin, &f.token, &root, &150i128, &2_000u64);
    assert_eq!(pool_id, 1);
    let mut proof = Vec::new(&f.env);
    proof.push_back(leaf1);
    let (_, m) = measure(&f.env, || {
        f.payment
            .claim_rebate(&claimant, &pool_id, &0u32, &100i128, &proof)
    });
    report_and_assert("payment", "claim_rebate_merkle", m, HEAVY);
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
