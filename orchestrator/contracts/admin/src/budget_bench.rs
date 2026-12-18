//! Soroban CPU / memory / footprint budget benchmarks for `AdminContract`
//! (issue #577).
//!
//! Each benchmark measures one critical cross-contract admin operation with
//! `env.cost_estimate().resources()` (CPU instructions, memory bytes, and
//! read/write ledger-entry footprint), prints a markdown row, and asserts
//! conservative ceilings. In particular `emergency_pause_all` must stay
//! below 40% of the 100M-instruction single-transaction CPU budget, so
//! operators can always halt the protocol during an active exploit.
//! `harvest_all_protocol_fees` is benchmarked at `MAX_HARVEST_TOKENS` to
//! prove worst-case safety at the enforced token cap.
//!
//! Note: contracts registered natively in tests run as Rust, so these
//! figures exclude WASM VM overhead and are regression ceilings, not
//! network quotes. Tighten them once WASM-registered baselines exist.
//!
//! Run: `make -C orchestrator budget-bench`, or
//! `cargo test --manifest-path orchestrator/Cargo.toml -- budget_bench --nocapture`.
#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

/// 40% of the 100M-instruction single-transaction CPU budget.
const MAX_EMERGENCY_CPU: u64 = 40_000_000;
const MAX_SYNC_CPU: u64 = 40_000_000;
const MAX_UPGRADE_CPU: u64 = 40_000_000;
/// Harvest at the token cap fans out to three child contracts per token.
const MAX_HARVEST_CPU: u64 = 100_000_000;
/// Half the 40 MiB per-transaction memory limit.
const MAX_MEM_BYTES: u64 = 20_000_000;
const MAX_READ_ENTRIES: u64 = 100;
const MAX_WRITE_ENTRIES: u64 = 50;

struct Measurement {
    cpu: u64,
    mem: u64,
    read_entries: u64,
    write_entries: u64,
}

/// Runs `f` as the measured top-level invocation and reads back its
/// resource footprint.
fn measure<R>(env: &Env, f: impl FnOnce() -> R) -> Measurement {
    env.cost_estimate().budget().reset_default();
    let _ = f();
    let resources = env.cost_estimate().resources();
    Measurement {
        cpu: resources.instructions as u64,
        mem: resources.mem_bytes as u64,
        read_entries: (resources.disk_read_entries + resources.memory_read_entries) as u64,
        write_entries: resources.write_entries as u64,
    }
}

fn report_and_assert(name: &str, m: Measurement, max_cpu: u64) {
    std::println!(
        "| {} | {} | {} | {} | {} | {} |",
        name,
        m.cpu,
        m.mem,
        m.read_entries,
        m.write_entries,
        max_cpu
    );
    assert!(m.cpu < max_cpu, "{name}: cpu {} >= ceiling {max_cpu}", m.cpu);
    assert!(
        m.mem < MAX_MEM_BYTES,
        "{name}: mem {} >= ceiling {MAX_MEM_BYTES}",
        m.mem
    );
    assert!(
        m.read_entries <= MAX_READ_ENTRIES,
        "{name}: read entries {} > ceiling {MAX_READ_ENTRIES}",
        m.read_entries
    );
    assert!(
        m.write_entries <= MAX_WRITE_ENTRIES,
        "{name}: write entries {} > ceiling {MAX_WRITE_ENTRIES}",
        m.write_entries
    );
}

struct Fixture {
    env: Env,
    contract_id: Address,
    admin: Address,
    pauser: Address,
    payment: Address,
    escrow: Address,
    refund: Address,
}

impl Fixture {
    fn client(&self) -> AdminContractClient<'_> {
        AdminContractClient::new(&self.env, &self.contract_id)
    }
}

/// Admin contract wired to fresh child contracts. When
/// `children_admin_is_orchestrator` is set the children are administered by
/// the admin contract itself (as fee harvesting requires); otherwise by the
/// pauser (as emergency pause requires).
fn setup(children_admin_is_orchestrator: bool) -> Fixture {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000_000);
    let contract_id = env.register(AdminContract, ());
    let admin = Address::generate(&env);
    let pauser = Address::generate(&env);
    let child_admin = if children_admin_is_orchestrator {
        contract_id.clone()
    } else {
        pauser.clone()
    };
    let payment = env.register(payments::PaymentContract, ());
    PaymentContractClient::new(&env, &payment).initialize(&child_admin);
    let escrow = env.register(escrow::EscrowContract, ());
    EscrowContractClient::new(&env, &escrow).initialize(&child_admin);
    let refund = env.register(refund::RefundContract, ());
    RefundContractClient::new(&env, &refund).initialize(&child_admin);
    let fixture = Fixture {
        env,
        contract_id,
        admin,
        pauser,
        payment,
        escrow,
        refund,
    };
    fixture.client().initialize(
        &fixture.admin,
        &fixture.pauser,
        &fixture.payment,
        &fixture.escrow,
        &fixture.refund,
    );
    fixture
}

#[test]
fn budget_bench_emergency_pause_and_unpause_all() {
    let f = setup(false);
    let client = f.client();
    std::println!("| entry point | cpu | mem | read entries | write entries | cpu ceiling |");
    let reason = String::from_str(&f.env, "budget bench");

    let m = measure(&f.env, || {
        client.emergency_pause_all(&f.pauser, &reason);
    });
    report_and_assert("emergency_pause_all", m, MAX_EMERGENCY_CPU);

    let m = measure(&f.env, || {
        client.emergency_unpause_all(&f.pauser);
    });
    report_and_assert("emergency_unpause_all", m, MAX_EMERGENCY_CPU);
}

#[test]
fn budget_bench_sync_protocol_parameters() {
    let f = setup(false);
    let client = f.client();
    let patch = ProtocolParameterPatch {
        max_fee_bps: Some(110),
        min_finality_delay_secs: None,
        max_slippage_bps: None,
        min_escrow_hold_secs: None,
    };
    let m = measure(&f.env, || {
        client.sync_protocol_parameters(&f.admin, &patch);
    });
    report_and_assert("sync_protocol_parameters", m, MAX_SYNC_CPU);
}

#[test]
fn budget_bench_harvest_at_max_tokens() {
    let f = setup(true);
    let client = f.client();
    let recipient = Address::generate(&f.env);
    client.set_treasury_allocation(
        &f.admin,
        &TreasuryAllocationConfig {
            insurance_pool_bps: 2_500,
            arbitrator_incentive_bps: 2_500,
            protocol_treasury_bps: 2_500,
            operations_bps: 2_500,
        },
        &TreasuryRecipients {
            insurance_pool: recipient.clone(),
            arbitrator_pool: recipient.clone(),
            protocol_treasury: recipient.clone(),
            operations: recipient,
        },
    );
    // Worst case at the enforced cap: MAX_HARVEST_TOKENS real token
    // contracts, each probed and swept across all three child contracts.
    let mut tokens = Vec::new(&f.env);
    for _ in 0..MAX_HARVEST_TOKENS {
        let token_id = f
            .env
            .register_stellar_asset_contract_v2(f.admin.clone())
            .address();
        tokens.push_back(token_id);
    }
    let mut reports = Vec::new(&f.env);
    let m = measure(&f.env, || {
        reports = client.harvest_all_protocol_fees(&f.admin, &tokens, &true);
    });
    assert_eq!(reports.len(), MAX_HARVEST_TOKENS);
    report_and_assert("harvest_all_protocol_fees", m, MAX_HARVEST_CPU);
}

/// Stand-in upgrade target exposing the entry points `execute_upgrade`
/// drives, mirroring the canary mock in `test.rs`.
mod mock_target {
    use soroban_sdk::{contract, contractimpl, contracttype, Address, BytesN, Env, String, Vec};

    #[contracttype]
    enum Key {
        Version,
        Paused,
        Hash,
    }

    #[contract]
    pub struct MockTarget;

    #[contractimpl]
    impl MockTarget {
        pub fn configure(env: Env, version: u32, paused: bool) {
            env.storage().instance().set(&Key::Version, &version);
            env.storage().instance().set(&Key::Paused, &paused);
        }

        pub fn get_schema_version(env: Env) -> u32 {
            env.storage().instance().get(&Key::Version).unwrap_or(1)
        }

        pub fn get_pause_state(env: Env) -> payments::PauseState {
            payments::PauseState {
                globally_paused: env.storage().instance().get(&Key::Paused).unwrap_or(false),
                paused_functions: Vec::new(&env),
                paused_at: 0,
                paused_by: env.current_contract_address(),
                pause_reason: String::from_str(&env, ""),
            }
        }

        pub fn upgrade(env: Env, _caller: Address, new_wasm_hash: BytesN<32>) -> BytesN<32> {
            env.storage().instance().set(&Key::Hash, &new_wasm_hash);
            new_wasm_hash
        }
    }
}

#[test]
fn budget_bench_execute_upgrade() {
    let f = setup(false);
    let client = f.client();
    client.configure_upgrade(&f.admin, &0, &1);
    let target = f.env.register(mock_target::MockTarget, ());
    mock_target::MockTargetClient::new(&f.env, &target).configure(&1, &true);
    let wasm_hash = BytesN::from_array(&f.env, &[7u8; 32]);
    let proposal_id = client.propose_upgrade(&f.admin, &target, &wasm_hash, &1, &None);
    client.approve_upgrade(&f.admin, &proposal_id);

    let m = measure(&f.env, || {
        client.execute_upgrade(&f.admin, &proposal_id);
    });
    report_and_assert("execute_upgrade", m, MAX_UPGRADE_CPU);
}
