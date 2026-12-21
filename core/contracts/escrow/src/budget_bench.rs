//! Soroban CPU / memory / ledger-footprint budget benchmark suite for the
//! escrow contract's high-complexity flows (issue #560).
//!
//! Each benchmark runs under a deterministic `Env::default()` with fresh
//! state (no shared global state between runs), resets the budget to the
//! default limits immediately before the single measured entry-point call,
//! records CPU instructions, memory bytes, and ledger read/write footprint
//! (entries and bytes), prints one markdown row, and asserts every metric
//! is below its ceiling and within the Soroban Mainnet
//! single-transaction caps (100M CPU instructions, 40 read / 25 write
//! footprint entries).
//!
//! When `BUDGET_METRICS_OUT` is set, each benchmark appends one JSON Lines
//! record consumed by `scripts/compare-budget-bench.py` alongside the
//! payment and refund suites.
//!
//! Entrypoint naming note: the issue's `batch_release`,
//! `calculate_and_release_vested`, `draw_retainer`, and
//! `tally_multi_party_dispute` correspond to this contract's
//! `batch_release_escrows`, `release_vested_amount`,
//! `draw_retainer_funds`, and `resolve_multi_party_dispute` entry points.
//!
//! Safe batch maximum: `batch_release_escrows` rejects more than 20
//! escrow ids (`BatchReleaseSizeLimitExceeded`), so 20 is the hard
//! maximum batch size; the 5- and 15-escrow benchmarks below assert the
//! footprint ceilings at representative sizes under that cap. Do not
//! raise the contract cap without re-measuring at the new maximum.
//!
//! Run: `cargo test --manifest-path core/Cargo.toml -p escrow --
//! budget_bench --nocapture`, or `make budget-bench` from `core/`.
#![cfg(test)]

extern crate std;

use crate::{
    BatchReleaseRequest, DisputeConfig, EscrowContract, EscrowContractClient, LiquidationConfig,
    OracleConfig, OraclePriceData, Participant, ParticipantRole, TokenEntry, VestingMilestone,
};
use soroban_sdk::{
    contract, contractimpl,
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
    escrow: EscrowContractClient<'static>,
}

fn setup() -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let admin = Address::generate(&env);
    let customer = Address::generate(&env);
    let merchant = Address::generate(&env);
    let token_id = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    let contract_id = env.register(EscrowContract, ());
    let escrow = EscrowContractClient::new(&env, &contract_id);
    escrow.initialize(&admin);
    let issuer = token::StellarAssetClient::new(&env, &token_id);
    issuer.mint(&customer, &100_000_000i128);
    // `create_escrow` records the obligation without pulling funds, so
    // pre-fund the contract for the release-side transfers.
    issuer.mint(&contract_id, &100_000_000i128);
    Fixture {
        env,
        admin,
        customer,
        merchant,
        token: token_id,
        contract_id,
        escrow,
    }
}

fn create_escrow(f: &Fixture) -> u64 {
    let now = f.env.ledger().timestamp();
    f.escrow.create_escrow(
        &f.customer,
        &f.merchant,
        &10_000i128,
        &f.token,
        &now,
        &0u64,
        &(now + 10_000_000),
        &false,
    )
}

#[test]
fn budget_bench_escrow_create_and_release() {
    let f = setup();
    print_header();
    let now = f.env.ledger().timestamp();
    let (escrow_id, m) = measure(&f.env, || {
        f.escrow.create_escrow(
            &f.customer,
            &f.merchant,
            &10_000i128,
            &f.token,
            &now,
            &0u64,
            &(now + 10_000_000),
            &false,
        )
    });
    report_and_assert("escrow", "create_escrow", m, LIGHT);

    let (_, m) = measure(&f.env, || {
        f.escrow.release_escrow(&f.admin, &escrow_id, &false)
    });
    report_and_assert("escrow", "release_escrow", m, HEAVY);

    let reason = String::from_str(&f.env, "bench");
    let (_, m) = measure(&f.env, || f.escrow.pause_contract(&f.admin, &reason));
    report_and_assert(
        "escrow",
        "pause_contract",
        m,
        Ceilings::new(15_000_000, 8_000_000),
    );
}

#[test]
fn budget_bench_escrow_multi_token_3() {
    let f = setup();
    print_header();
    let mut tokens = Vec::new(&f.env);
    for _ in 0..3 {
        let token_admin = Address::generate(&f.env);
        let token_id = f
            .env
            .register_stellar_asset_contract_v2(token_admin)
            .address();
        token::StellarAssetClient::new(&f.env, &token_id).mint(&f.customer, &10_000i128);
        tokens.push_back(TokenEntry {
            token: token_id,
            amount: 1_000,
        });
    }
    // NOTE: `create_multi_token_escrow` currently extends storage TTL via
    // the regular-escrow record for the same id, which panics if no regular
    // escrow shares that id. Create one first so this benchmark measures
    // the multi-token flow; the underlying TTL lookup should be fixed to
    // extend the instance directly.
    let _regular_escrow_id = create_escrow(&f);
    let now = f.env.ledger().timestamp();
    let (escrow_id, m) = measure(&f.env, || {
        f.escrow
            .create_multi_token_escrow(&f.customer, &f.merchant, &tokens, &now)
    });
    report_and_assert("escrow", "create_multi_token_escrow_3_tokens", m, HEAVY);

    let (_, m) = measure(&f.env, || f.escrow.release_multi_token_escrow(&escrow_id));
    report_and_assert("escrow", "release_multi_token_escrow_3_tokens", m, HEAVY);
}

#[test]
fn budget_bench_escrow_batch_release_5_and_15() {
    for (count, name) in [
        (5u64, "batch_release_escrows_5"),
        (15u64, "batch_release_escrows_15"),
    ] {
        let f = setup();
        print_header();
        let mut ids = Vec::new(&f.env);
        for _ in 0..count {
            ids.push_back(create_escrow(&f));
        }
        let request = BatchReleaseRequest {
            escrow_ids: ids,
            override_recipient: None,
        };
        let (result, m) = measure(&f.env, || {
            f.escrow.batch_release_escrows(&f.admin, &request)
        });
        assert_eq!(result.succeeded.len(), count as u32);
        report_and_assert("escrow", name, m, BATCH);
    }
}

#[test]
fn budget_bench_escrow_release_vested() {
    // Hybrid schedule: cliff at +100s, linear vesting to +1000s, with two
    // milestones summing to the escrow amount. Measured halfway through
    // the linear window so both the curve and milestone paths execute.
    let f = setup();
    print_header();
    let now = f.env.ledger().timestamp();
    let mut milestones = Vec::new(&f.env);
    milestones.push_back(VestingMilestone {
        milestone_id: 1,
        unlock_timestamp: now + 500,
        amount: 5_000,
        released: false,
        description: String::from_str(&f.env, "half"),
        approved_by: None,
        approved_at: None,
    });
    milestones.push_back(VestingMilestone {
        milestone_id: 2,
        unlock_timestamp: now + 1_000,
        amount: 5_000,
        released: false,
        description: String::from_str(&f.env, "full"),
        approved_by: None,
        approved_at: None,
    });
    let escrow_id = f.escrow.create_vesting_escrow(
        &f.customer,
        &f.merchant,
        &10_000i128,
        &f.token,
        &(now + 100),
        &(now + 1_000),
        &milestones,
    );
    f.env.ledger().set_timestamp(now + 750);
    let (released, m) = measure(&f.env, || {
        f.escrow.release_vested_amount(&f.admin, &escrow_id)
    });
    assert!(released > 0);
    report_and_assert("escrow", "release_vested_amount_hybrid", m, HEAVY);
}

/// Oracle stand-in returning a price that makes the fixture position
/// liquidatable: health = collateral * price / escrow_amount
/// = 100 * 11_000 / 100 = 11_000 bps <= 12_000 bps threshold.
#[contract]
struct BenchOracle;

#[contractimpl]
impl BenchOracle {
    pub fn get_price(env: Env, _feed: BytesN<32>) -> OraclePriceData {
        OraclePriceData {
            price: 11_000,
            timestamp: env.ledger().timestamp(),
        }
    }
}

#[test]
fn budget_bench_escrow_liquidate_collateral() {
    let f = setup();
    print_header();
    let liquidator = Address::generate(&f.env);
    f.escrow.set_dispute_config(
        &f.admin,
        &DisputeConfig {
            collateral_token: f.token.clone(),
            collateral_amount: 100,
            collateral_enabled: true,
            min_collateral_ratio_bps: 10_000,
        },
    );
    f.escrow.set_liquidation_config(
        &f.admin,
        &LiquidationConfig {
            enabled: true,
            ltv_threshold_bps: 12_000,
            margin_call_bps: 14_000,
            oracle: OracleConfig {
                oracle_address: f.env.register(BenchOracle, ()),
                price_feed_id: BytesN::from_array(&f.env, &[0u8; 32]),
                staleness_threshold: 3_600,
            },
        },
    );
    let now = f.env.ledger().timestamp();
    let escrow_id = f.escrow.create_escrow(
        &f.customer,
        &f.merchant,
        &100i128,
        &f.token,
        &(now + 10_000),
        &0u64,
        &(now + 20_000),
        &false,
    );
    f.escrow.dispute_escrow(&f.customer, &escrow_id);
    let (_, m) = measure(&f.env, || {
        f.escrow.liquidate_collateral(&liquidator, &escrow_id)
    });
    report_and_assert("escrow", "liquidate_collateral", m, HEAVY);
}

#[test]
fn budget_bench_escrow_draw_retainer() {
    let f = setup();
    print_header();
    let vendor = Address::generate(&f.env);
    let retainer_id = f.escrow.create_retainer_escrow(
        &f.customer,
        &vendor,
        &f.token,
        &300i128,
        &10u64,
        &100i128,
        &false,
    );
    let digest = BytesN::from_array(&f.env, &[1u8; 32]);
    let (_, m) = measure(&f.env, || {
        f.escrow
            .draw_retainer_funds(&vendor, &retainer_id, &40i128, &digest)
    });
    report_and_assert("escrow", "draw_retainer_funds", m, LIGHT);
}

fn vote_commitment(
    env: &Env,
    escrow_id: u64,
    voter: &Address,
    vote_choice: u32,
    salt: &BytesN<32>,
) -> BytesN<32> {
    let mut preimage = escrow_id.to_xdr(env);
    preimage.append(&voter.clone().to_xdr(env));
    preimage.append(&vote_choice.to_xdr(env));
    preimage.append(&salt.clone().to_xdr(env));
    env.crypto().sha256(&preimage).to_bytes()
}

#[test]
fn budget_bench_escrow_resolve_multi_party_dispute_7_voters() {
    let f = setup();
    print_header();
    // 7 participants; shares and weights each sum to 10_000 bps.
    let roles = [
        ParticipantRole::Customer,
        ParticipantRole::Merchant,
        ParticipantRole::ServiceProvider,
        ParticipantRole::Arbitrator,
        ParticipantRole::Arbitrator,
        ParticipantRole::Arbitrator,
        ParticipantRole::Arbitrator,
    ];
    let mut voters = Vec::new(&f.env);
    let mut participants = Vec::new(&f.env);
    for (i, role) in roles.into_iter().enumerate() {
        let voter = Address::generate(&f.env);
        let bps = if i == 0 { 1_432 } else { 1_428 };
        participants.push_back(Participant {
            address: voter.clone(),
            role,
            share_bps: bps,
            weight_bps: bps,
            approved: false,
            approved_at: None,
        });
        voters.push_back(voter);
    }
    let customer = voters.get(0).unwrap();
    token::StellarAssetClient::new(&f.env, &f.token).mint(&customer, &10_000i128);
    let now = f.env.ledger().timestamp();
    let escrow_id = f.escrow.create_multi_party_escrow(
        &customer,
        &participants,
        &1_000i128,
        &f.token,
        &(now + 10_000),
    );
    f.escrow.dispute_multi_party_escrow(&customer, &escrow_id);
    for i in 0..7u32 {
        let voter = voters.get(i).unwrap();
        let salt = BytesN::from_array(&f.env, &[i as u8 + 1; 32]);
        let commitment = vote_commitment(&f.env, escrow_id, &voter, 1, &salt);
        f.escrow.commit_dispute_vote(&escrow_id, &voter, &commitment);
    }
    for i in 0..7u32 {
        let voter = voters.get(i).unwrap();
        let salt = BytesN::from_array(&f.env, &[i as u8 + 1; 32]);
        f.escrow.reveal_dispute_vote(&escrow_id, &voter, &1u32, &salt);
    }
    let (_, m) = measure(&f.env, || f.escrow.resolve_multi_party_dispute(&escrow_id));
    report_and_assert("escrow", "resolve_multi_party_dispute_7_voters", m, HEAVY);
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
