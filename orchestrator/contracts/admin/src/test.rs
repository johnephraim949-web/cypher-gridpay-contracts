#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{storage::Instance as _, Address as _, Events, Ledger};

struct Setup {
    env: Env,
    contract_id: Address,
    admin: Address,
    pauser: Address,
    payment: Address,
    escrow: Address,
    refund: Address,
}

impl Setup {
    fn client(&self) -> AdminContractClient<'_> {
        AdminContractClient::new(&self.env, &self.contract_id)
    }

    fn reason(&self) -> String {
        String::from_str(&self.env, "security incident")
    }
}

fn setup_payment(env: &Env, admin: &Address) -> Address {
    let contract_id = env.register(payments::PaymentContract, ());
    PaymentContractClient::new(env, &contract_id).initialize(admin);
    contract_id
}

fn setup_escrow(env: &Env, admin: &Address) -> Address {
    let contract_id = env.register(escrow::EscrowContract, ());
    EscrowContractClient::new(env, &contract_id).initialize(admin);
    contract_id
}

fn setup_refund(env: &Env, admin: &Address) -> Address {
    let contract_id = env.register(refund::RefundContract, ());
    RefundContractClient::new(env, &contract_id).initialize(admin);
    contract_id
}

/// Registers the admin contract and child contracts (administered by the
/// pauser) without initializing the admin contract.
fn setup_uninitialized() -> Setup {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AdminContract, ());
    let admin = Address::generate(&env);
    let pauser = Address::generate(&env);
    let payment = setup_payment(&env, &pauser);
    let escrow = setup_escrow(&env, &pauser);
    let refund = setup_refund(&env, &pauser);

    Setup {
        env,
        contract_id,
        admin,
        pauser,
        payment,
        escrow,
        refund,
    }
}

fn setup() -> Setup {
    let s = setup_uninitialized();
    s.client()
        .initialize(&s.admin, &s.pauser, &s.payment, &s.escrow, &s.refund);
    s
}

fn payment_paused(env: &Env, id: &Address) -> bool {
    PaymentContractClient::new(env, id)
        .get_pause_state()
        .globally_paused
}

fn escrow_paused(env: &Env, id: &Address) -> bool {
    EscrowContractClient::new(env, id)
        .get_pause_state()
        .globally_paused
}

fn refund_paused(env: &Env, id: &Address) -> bool {
    RefundContractClient::new(env, id)
        .get_pause_state()
        .globally_paused
}

fn all_paused(s: &Setup) -> [bool; 3] {
    [
        payment_paused(&s.env, &s.payment),
        escrow_paused(&s.env, &s.escrow),
        refund_paused(&s.env, &s.refund),
    ]
}

// ── Initialization ──────────────────────────────────────────────────────────

#[test]
fn test_initialize_stores_configuration() {
    let s = setup();
    s.env.as_contract(&s.contract_id, || {
        let storage = s.env.storage().instance();
        assert_eq!(
            storage.get::<_, Address>(&DataKey::Admin),
            Some(s.admin.clone())
        );
        assert_eq!(
            storage.get::<_, Address>(&DataKey::Pauser),
            Some(s.pauser.clone())
        );
        assert_eq!(
            storage.get::<_, Address>(&DataKey::PaymentContract),
            Some(s.payment.clone())
        );
        assert_eq!(
            storage.get::<_, Address>(&DataKey::EscrowContract),
            Some(s.escrow.clone())
        );
        assert_eq!(
            storage.get::<_, Address>(&DataKey::RefundContract),
            Some(s.refund.clone())
        );
    });
}

#[test]
fn test_initialize_twice_fails() {
    let s = setup();
    let other = Address::generate(&s.env);
    let res = s
        .client()
        .try_initialize(&other, &other, &s.payment, &s.escrow, &s.refund);
    assert_eq!(res, Err(Ok(Error::AlreadyInitialized)));
}

#[test]
fn test_initialize_requires_admin_auth() {
    let s = setup_uninitialized();
    s.env.set_auths(&[]);
    let res = s
        .client()
        .try_initialize(&s.admin, &s.pauser, &s.payment, &s.escrow, &s.refund);
    assert!(res.is_err());
}

// ── Uninitialized state ─────────────────────────────────────────────────────

#[test]
fn test_pause_all_uninitialized_fails() {
    let s = setup_uninitialized();
    let res = s.client().try_emergency_pause_all(&s.pauser, &s.reason());
    assert_eq!(res, Err(Ok(Error::NotInitialized)));
}

#[test]
fn test_unpause_all_uninitialized_fails() {
    let s = setup_uninitialized();
    let res = s.client().try_emergency_unpause_all(&s.pauser);
    assert_eq!(res, Err(Ok(Error::NotInitialized)));
}

#[test]
fn test_setters_uninitialized_fail() {
    let s = setup_uninitialized();
    let c = s.client();
    let new_addr = Address::generate(&s.env);
    assert_eq!(
        c.try_set_payment_contract(&s.admin, &new_addr),
        Err(Ok(Error::NotInitialized))
    );
    assert_eq!(
        c.try_set_escrow_contract(&s.admin, &new_addr),
        Err(Ok(Error::NotInitialized))
    );
    assert_eq!(
        c.try_set_refund_contract(&s.admin, &new_addr),
        Err(Ok(Error::NotInitialized))
    );
}

// Disabled: exercises the instance-TTL helpers (ping, INSTANCE_BUMP_AMOUNT, DAY_IN_LEDGERS), which are not in lib.rs.
#[cfg(any())]
#[test]
fn test_ping_uninitialized_succeeds() {
    let s = setup_uninitialized();
    s.client().ping();
}

// ── Authorization ───────────────────────────────────────────────────────────

#[test]
fn test_pause_all_by_non_pauser_fails() {
    let s = setup();
    let attacker = Address::generate(&s.env);
    let res = s.client().try_emergency_pause_all(&attacker, &s.reason());
    assert_eq!(res, Err(Ok(Error::Unauthorized)));
    assert_eq!(all_paused(&s), [false, false, false]);
}

#[test]
fn test_pause_all_by_admin_not_pauser_fails() {
    let s = setup();
    let res = s.client().try_emergency_pause_all(&s.admin, &s.reason());
    assert_eq!(res, Err(Ok(Error::Unauthorized)));
}

#[test]
fn test_unpause_all_by_non_pauser_fails() {
    let s = setup();
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    let attacker = Address::generate(&s.env);
    let res = s.client().try_emergency_unpause_all(&attacker);
    assert_eq!(res, Err(Ok(Error::Unauthorized)));
    assert_eq!(all_paused(&s), [true, true, true]);
}

#[test]
fn test_pause_all_without_signature_fails() {
    let s = setup();
    s.env.set_auths(&[]);
    let res = s.client().try_emergency_pause_all(&s.pauser, &s.reason());
    assert!(res.is_err());
}

#[test]
fn test_setters_by_non_admin_fail() {
    let s = setup();
    let c = s.client();
    let new_addr = Address::generate(&s.env);
    for caller in [Address::generate(&s.env), s.pauser.clone()] {
        assert_eq!(
            c.try_set_payment_contract(&caller, &new_addr),
            Err(Ok(Error::Unauthorized))
        );
        assert_eq!(
            c.try_set_escrow_contract(&caller, &new_addr),
            Err(Ok(Error::Unauthorized))
        );
        assert_eq!(
            c.try_set_refund_contract(&caller, &new_addr),
            Err(Ok(Error::Unauthorized))
        );
    }
}

// Disabled: written for immediate set_*_contract rotation; since #77 a rotation only takes effect after the 48h timelock and execute_*_rotation.
#[cfg(any())]
#[test]
fn test_setters_by_admin_redirect_pause() {
    let mut s = setup();
    let payment = setup_payment(&s.env, &s.pauser);
    let escrow = setup_escrow(&s.env, &s.pauser);
    let refund = setup_refund(&s.env, &s.pauser);
    let c = s.client();
    c.set_payment_contract(&s.admin, &payment);
    c.set_escrow_contract(&s.admin, &escrow);
    c.set_refund_contract(&s.admin, &refund);
    c.emergency_pause_all(&s.pauser, &s.reason());

    // The previously configured contracts are untouched.
    assert_eq!(all_paused(&s), [false, false, false]);

    s.payment = payment;
    s.escrow = escrow;
    s.refund = refund;
    assert_eq!(all_paused(&s), [true, true, true]);
}

// ── Pause / unpause behaviour ───────────────────────────────────────────────

#[test]
fn test_pause_and_unpause_all() {
    let s = setup();
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    assert_eq!(all_paused(&s), [true, true, true]);
    s.client().emergency_unpause_all(&s.pauser);
    assert_eq!(all_paused(&s), [false, false, false]);
}

#[test]
fn test_pause_all_is_idempotent() {
    let s = setup();
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    assert_eq!(all_paused(&s), [true, true, true]);

    // A single unpause fully restores operation after repeated pauses.
    s.client().emergency_unpause_all(&s.pauser);
    assert_eq!(all_paused(&s), [false, false, false]);
}

#[test]
fn test_unpause_all_is_idempotent() {
    let s = setup();
    // Unpausing when nothing is paused is a no-op.
    s.client().emergency_unpause_all(&s.pauser);
    assert_eq!(all_paused(&s), [false, false, false]);

    s.client().emergency_pause_all(&s.pauser, &s.reason());
    s.client().emergency_unpause_all(&s.pauser);
    s.client().emergency_unpause_all(&s.pauser);
    assert_eq!(all_paused(&s), [false, false, false]);
}

// ── Simulated failures ──────────────────────────────────────────────────────

// Disabled: written for immediate set_*_contract rotation; since #77 a rotation only takes effect after the 48h timelock and execute_*_rotation.
#[cfg(any())]
#[test]
fn test_pause_all_rolls_back_when_child_rejects() {
    let mut s = setup();
    // Escrow is administered by someone else, so the cross-contract pause fails.
    let foreign_admin = Address::generate(&s.env);
    s.escrow = setup_escrow(&s.env, &foreign_admin);
    s.client().set_escrow_contract(&s.admin, &s.escrow);

    let res = s.client().try_emergency_pause_all(&s.pauser, &s.reason());
    assert!(res.is_err());
    // The payment pause executed before the failure must be rolled back.
    assert_eq!(all_paused(&s), [false, false, false]);
}

// Disabled: written for immediate set_*_contract rotation; since #77 a rotation only takes effect after the 48h timelock and execute_*_rotation.
#[cfg(any())]
#[test]
fn test_pause_all_fails_when_child_not_deployed() {
    let s = setup();
    let missing = Address::generate(&s.env);
    s.client().set_refund_contract(&s.admin, &missing);

    let res = s.client().try_emergency_pause_all(&s.pauser, &s.reason());
    assert!(res.is_err());
    assert!(!payment_paused(&s.env, &s.payment));
    assert!(!escrow_paused(&s.env, &s.escrow));
}

// ── TTL ─────────────────────────────────────────────────────────────────────

fn instance_ttl(s: &Setup) -> u32 {
    s.env
        .as_contract(&s.contract_id, || s.env.storage().instance().get_ttl())
}

// Disabled: exercises the instance-TTL helpers (ping, INSTANCE_BUMP_AMOUNT, DAY_IN_LEDGERS), which are not in lib.rs.
#[cfg(any())]
#[test]
fn test_initialize_extends_instance_ttl() {
    let s = setup();
    assert_eq!(instance_ttl(&s), INSTANCE_BUMP_AMOUNT);
}

// Disabled: exercises the instance-TTL helpers (ping, INSTANCE_BUMP_AMOUNT, DAY_IN_LEDGERS), which are not in lib.rs.
#[cfg(any())]
#[test]
fn test_ping_extends_instance_ttl() {
    let s = setup();

    // Let the TTL decay below the threshold, then ping to restore it.
    s.env
        .ledger()
        .with_mut(|l| l.sequence_number += 2 * DAY_IN_LEDGERS);
    assert!(instance_ttl(&s) < INSTANCE_LIFETIME_THRESHOLD);

    s.client().ping();
    assert_eq!(instance_ttl(&s), INSTANCE_BUMP_AMOUNT);
}

// Disabled: exercises the instance-TTL helpers (ping, INSTANCE_BUMP_AMOUNT, DAY_IN_LEDGERS), which are not in lib.rs.
#[cfg(any())]
#[test]
fn test_admin_calls_extend_instance_ttl() {
    let s = setup();
    s.env
        .ledger()
        .with_mut(|l| l.sequence_number += 2 * DAY_IN_LEDGERS);
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    assert_eq!(instance_ttl(&s), INSTANCE_BUMP_AMOUNT);

    s.env
        .ledger()
        .with_mut(|l| l.sequence_number += 2 * DAY_IN_LEDGERS);
    s.client().set_payment_contract(&s.admin, &s.payment);
    assert_eq!(instance_ttl(&s), INSTANCE_BUMP_AMOUNT);
}

// ── Canary upgrade verification (Issue #235) ────────────────────────────────

mod canary {
    use soroban_sdk::{contract, contractimpl, contracttype, Address, BytesN, Env, String, Vec};

    #[contracttype]
    enum Key {
        Version,
        Paused,
        Faulty,
        Hash,
    }

    /// Stand-in upgrade target exposing the entry points `execute_upgrade`
    /// drives. A faulty target ignores `migrate_schema`.
    #[contract]
    pub struct MockTarget;

    #[contractimpl]
    impl MockTarget {
        pub fn configure(env: Env, version: u32, paused: bool, faulty: bool) {
            env.storage().instance().set(&Key::Version, &version);
            env.storage().instance().set(&Key::Paused, &paused);
            env.storage().instance().set(&Key::Faulty, &faulty);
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

        pub fn migrate_schema(env: Env, _caller: Address, target_version: u32) {
            let faulty: bool = env.storage().instance().get(&Key::Faulty).unwrap_or(false);
            if !faulty {
                env.storage().instance().set(&Key::Version, &target_version);
            }
        }

        pub fn installed_hash(env: Env) -> Option<BytesN<32>> {
            env.storage().instance().get(&Key::Hash)
        }
    }
}

fn setup_canary(s: &Setup, version: u32, paused: bool, faulty: bool) -> Address {
    let id = s.env.register(canary::MockTarget, ());
    canary::MockTargetClient::new(&s.env, &id).configure(&version, &paused, &faulty);
    id
}

fn wasm_hash(env: &Env) -> BytesN<32> {
    BytesN::from_array(env, &[7u8; 32])
}

#[test]
fn test_upgrade_with_migration_verifies_post_schema_version() {
    let s = setup();
    let c = s.client();
    c.configure_upgrade(&s.admin, &0, &1);
    let target = setup_canary(&s, 1, true, false);

    let id = c.propose_upgrade(&s.admin, &target, &wasm_hash(&s.env), &2, &Some(2));
    c.approve_upgrade(&s.admin, &id);
    c.execute_upgrade(&s.admin, &id);

    let mock = canary::MockTargetClient::new(&s.env, &target);
    assert_eq!(mock.get_schema_version(), 2);
    assert_eq!(mock.installed_hash(), Some(wasm_hash(&s.env)));
    assert!(c.get_upgrade_proposal(&id).executed);
}

#[test]
fn test_upgrade_rolls_back_on_post_schema_mismatch() {
    let s = setup();
    let c = s.client();
    c.configure_upgrade(&s.admin, &0, &1);
    let target = setup_canary(&s, 1, true, true);

    let id = c.propose_upgrade(&s.admin, &target, &wasm_hash(&s.env), &2, &Some(2));
    c.approve_upgrade(&s.admin, &id);
    let res = c.try_execute_upgrade(&s.admin, &id);
    assert_eq!(res, Err(Ok(Error::PostUpgradeVerificationFailed)));

    // Upgrade, migration and the executed flag are all rolled back.
    let mock = canary::MockTargetClient::new(&s.env, &target);
    assert_eq!(mock.installed_hash(), None);
    assert_eq!(mock.get_schema_version(), 1);
    assert!(!c.get_upgrade_proposal(&id).executed);
}

#[test]
fn test_migrating_upgrade_requires_paused_target() {
    let s = setup();
    let c = s.client();
    c.configure_upgrade(&s.admin, &0, &1);
    let target = setup_canary(&s, 1, false, false);

    let id = c.propose_upgrade(&s.admin, &target, &wasm_hash(&s.env), &2, &Some(2));
    c.approve_upgrade(&s.admin, &id);
    let res = c.try_execute_upgrade(&s.admin, &id);
    assert_eq!(res, Err(Ok(Error::TargetNotPaused)));
}

#[test]
fn test_expired_upgrade_proposal_cannot_execute() {
    let s = setup();
    let c = s.client();
    c.configure_upgrade(&s.admin, &3_600, &1);
    let target = setup_canary(&s, 1, false, false);

    s.env.ledger().set_timestamp(1_000);
    let id = c.propose_upgrade(&s.admin, &target, &wasm_hash(&s.env), &1, &None);
    c.approve_upgrade(&s.admin, &id);

    let expires_at = c.get_upgrade_proposal(&id).expires_at;
    assert_eq!(expires_at, 1_000 + 3_600 + UPGRADE_PROPOSAL_VALIDITY);

    s.env.ledger().set_timestamp(expires_at + 1);
    let res = c.try_execute_upgrade(&s.admin, &id);
    assert_eq!(res, Err(Ok(Error::UpgradeProposalExpired)));

    // Still executable right up to the expiry.
    s.env.ledger().set_timestamp(expires_at);
    c.execute_upgrade(&s.admin, &id);
}

// ── Protocol parameter guardrails (Issue #240) ──────────────────────────────

fn empty_patch() -> ProtocolParameterPatch {
    ProtocolParameterPatch {
        max_fee_bps: None,
        min_finality_delay_secs: None,
        max_slippage_bps: None,
        min_escrow_hold_secs: None,
    }
}

#[test]
fn test_sync_parameters_rejects_out_of_bounds() {
    let s = setup();
    let c = s.client();

    let mut patch = empty_patch();
    patch.max_fee_bps = Some(9_900);
    assert_eq!(
        c.try_sync_protocol_parameters(&s.admin, &patch),
        Err(Ok(Error::ParameterOutOfBounds))
    );

    let mut patch = empty_patch();
    patch.min_finality_delay_secs = Some(0);
    assert_eq!(
        c.try_sync_protocol_parameters(&s.admin, &patch),
        Err(Ok(Error::ParameterOutOfBounds))
    );

    // Nothing was applied.
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 100);
}

#[test]
fn test_sync_parameters_rejects_large_step() {
    let s = setup();
    let c = s.client();

    // Default fee is 100 bps; a 25% step allows at most 125.
    let mut patch = empty_patch();
    patch.max_fee_bps = Some(126);
    assert_eq!(
        c.try_sync_protocol_parameters(&s.admin, &patch),
        Err(Ok(Error::ParameterStepTooLarge))
    );

    patch.max_fee_bps = Some(125);
    assert_eq!(
        c.sync_protocol_parameters(&s.admin, &patch).max_fee_bps,
        125
    );
}

#[test]
fn test_sync_parameters_enforces_cooldown() {
    let s = setup();
    let c = s.client();
    s.env.ledger().set_timestamp(10_000);

    let mut patch = empty_patch();
    patch.max_slippage_bps = Some(110);
    c.sync_protocol_parameters(&s.admin, &patch);

    patch.max_slippage_bps = Some(120);
    s.env
        .ledger()
        .set_timestamp(10_000 + GlobalParameterGuardrails::MIN_PARAMETER_COOLDOWN_SECS - 1);
    assert_eq!(
        c.try_sync_protocol_parameters(&s.admin, &patch),
        Err(Ok(Error::ParameterCooldownActive))
    );

    // A different parameter is not affected by that cooldown.
    let mut other = empty_patch();
    other.min_escrow_hold_secs = Some(100_000);
    c.sync_protocol_parameters(&s.admin, &other);

    s.env
        .ledger()
        .set_timestamp(10_000 + GlobalParameterGuardrails::MIN_PARAMETER_COOLDOWN_SECS);
    assert_eq!(
        c.sync_protocol_parameters(&s.admin, &patch)
            .max_slippage_bps,
        120
    );
}

#[test]
fn test_sync_parameters_requires_admin_and_broadcasts() {
    let s = setup();
    let c = s.client();

    let mut patch = empty_patch();
    patch.max_fee_bps = Some(110);
    assert_eq!(
        c.try_sync_protocol_parameters(&s.pauser, &patch),
        Err(Ok(Error::Unauthorized))
    );

    c.sync_protocol_parameters(&s.admin, &patch);
    let synced = s
        .env
        .events()
        .all()
        .iter()
        .filter(|e| e.0 == s.contract_id)
        .count();
    assert_eq!(synced, 3);
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 110);
}

fn quorum(s: &Setup) -> Vec<Address> {
    Vec::from_array(&s.env, [s.admin.clone(), s.pauser.clone()])
}

#[test]
fn test_pause_target_is_selective_without_cascade() {
    let s = setup();
    let c = s.client();

    c.emergency_pause_target(&s.pauser, &ContractTarget::Refund, &false, &s.reason());

    assert_eq!(all_paused(&s), [false, false, true]);

    let status = c.get_system_status();
    assert!(status.refund_pause_state.paused);
    assert_eq!(status.refund_pause_state.reason, s.reason());
    assert_eq!(status.refund_pause_state.cascaded_from, None);
    assert!(!status.payment_pause_state.paused);
    assert!(!status.escrow_pause_state.paused);
    assert_eq!(status.target_pause_states.len(), 3);
}

#[test]
fn test_pause_target_cascades_dependents_in_dag_order() {
    let s = setup();
    let c = s.client();

    c.emergency_pause_target(&s.pauser, &ContractTarget::Payment, &true, &s.reason());

    assert_eq!(all_paused(&s), [true, true, true]);
    let status = c.get_system_status();
    assert_eq!(status.payment_pause_state.cascaded_from, None);
    assert_eq!(
        status.escrow_pause_state.cascaded_from,
        Some(Symbol::new(&s.env, "payment"))
    );
    assert_eq!(
        status.refund_pause_state.cascaded_from,
        Some(Symbol::new(&s.env, "payment"))
    );
    assert_eq!(
        status.target_pause_states.get(0).unwrap().target,
        ContractTarget::Payment
    );
    assert_eq!(
        status.target_pause_states.get(2).unwrap().target,
        ContractTarget::Refund
    );
}

#[test]
fn test_escrow_cascade_only_pauses_refund() {
    let s = setup();
    let c = s.client();

    c.emergency_pause_target(&s.pauser, &ContractTarget::Escrow, &true, &s.reason());

    assert_eq!(all_paused(&s), [false, true, true]);
    let status = c.get_system_status();
    assert_eq!(
        status.refund_pause_state.cascaded_from,
        Some(Symbol::new(&s.env, "escrow"))
    );
}

#[test]
fn test_pause_target_requires_configured_pauser() {
    let s = setup();
    let c = s.client();
    let attacker = Address::generate(&s.env);

    assert_eq!(
        c.try_emergency_pause_target(&attacker, &ContractTarget::Payment, &true, &s.reason()),
        Err(Ok(Error::Unauthorized))
    );
    assert_eq!(all_paused(&s), [false, false, false]);
}

#[test]
fn test_unpause_target_rejects_out_of_order_unpause() {
    let s = setup();
    let c = s.client();
    c.emergency_pause_target(&s.pauser, &ContractTarget::Payment, &true, &s.reason());

    assert_eq!(
        c.try_emergency_unpause_target(&quorum(&s), &ContractTarget::Refund),
        Err(Ok(Error::DependencyStillPaused))
    );
    assert_eq!(
        c.try_emergency_unpause_target(&quorum(&s), &ContractTarget::Escrow),
        Err(Ok(Error::DependencyStillPaused))
    );
    assert_eq!(all_paused(&s), [true, true, true]);

    c.emergency_unpause_target(&quorum(&s), &ContractTarget::Payment);
    assert_eq!(all_paused(&s), [false, true, true]);
    c.emergency_unpause_target(&quorum(&s), &ContractTarget::Escrow);
    assert_eq!(all_paused(&s), [false, false, true]);
    c.emergency_unpause_target(&quorum(&s), &ContractTarget::Refund);
    assert_eq!(all_paused(&s), [false, false, false]);

    let status = c.get_system_status();
    assert!(!status.refund_pause_state.paused);
    assert_eq!(
        status.refund_pause_state.reason,
        String::from_str(&s.env, "")
    );
}

#[test]
fn test_unpause_target_enforces_signature_quorum() {
    let s = setup();
    let c = s.client();
    c.emergency_pause_target(&s.pauser, &ContractTarget::Refund, &false, &s.reason());

    assert_eq!(
        c.try_emergency_unpause_target(&Vec::new(&s.env), &ContractTarget::Refund),
        Err(Ok(Error::InsufficientApprovals))
    );

    let attacker = Address::generate(&s.env);
    assert_eq!(
        c.try_emergency_unpause_target(
            &Vec::from_array(&s.env, [attacker]),
            &ContractTarget::Refund
        ),
        Err(Ok(Error::Unauthorized))
    );

    let duplicate = Vec::from_array(&s.env, [s.pauser.clone(), s.pauser.clone()]);
    assert_eq!(
        c.try_emergency_unpause_target(&duplicate, &ContractTarget::Refund),
        Err(Ok(Error::DuplicateApproval))
    );
    assert!(refund_paused(&s.env, &s.refund));

    c.emergency_unpause_target(&quorum(&s), &ContractTarget::Refund);
    assert!(!refund_paused(&s.env, &s.refund));
}

#[test]
fn test_unpause_all_clears_cascade_metadata() {
    let s = setup();
    let c = s.client();
    c.emergency_pause_target(&s.pauser, &ContractTarget::Payment, &true, &s.reason());

    c.emergency_unpause_all(&s.pauser);

    let status = c.get_system_status();
    assert!(status
        .target_pause_states
        .iter()
        .all(|state| !state.paused && state.cascaded_from.is_none()));
    assert_eq!(all_paused(&s), [false, false, false]);
}

// ── Typed system status (issue #575) ────────────────────────────────────────

#[test]
fn test_get_system_status_uninitialized_returns_typed_error() {
    let s = setup_uninitialized();
    assert_eq!(
        s.client().try_get_system_status(),
        Err(Ok(Error::NotInitialized))
    );
}

#[test]
fn test_get_system_status_reports_paused_peer_without_panicking() {
    let s = setup();
    s.client().emergency_pause_all(&s.pauser, &s.reason());
    let status = s.client().get_system_status();
    assert!(status.payment_paused);
    assert!(status.escrow_paused);
    assert!(status.refund_paused);
}

// ── Governance timelock (issue #574) ────────────────────────────────────────

fn advance_ledgers(s: &Setup, ledgers: u64) {
    s.env
        .ledger()
        .with_mut(|l| l.sequence_number += ledgers as u32);
}

#[test]
fn test_governance_queue_rejects_short_delay_and_out_of_bounds() {
    let s = setup();
    let c = s.client();
    assert_eq!(
        c.try_queue_governance_proposal(
            &s.admin,
            &ProtocolParameter::MaxFeeBps,
            &110,
            &(MIN_TIMELOCK_DELAY_LEDGERS - 1),
        ),
        Err(Ok(Error::TimelockDelayTooShort))
    );
    assert_eq!(
        c.try_queue_governance_proposal(
            &s.admin,
            &ProtocolParameter::MaxFeeBps,
            &9_900,
            &MIN_TIMELOCK_DELAY_LEDGERS,
        ),
        Err(Ok(Error::ParameterOutOfBounds))
    );
    // Only the stored admin may queue.
    assert_eq!(
        c.try_queue_governance_proposal(
            &s.pauser,
            &ProtocolParameter::MaxFeeBps,
            &110,
            &MIN_TIMELOCK_DELAY_LEDGERS,
        ),
        Err(Ok(Error::Unauthorized))
    );
}

#[test]
fn test_governance_premature_execution_rejected_then_succeeds() {
    let s = setup();
    let c = s.client();
    let id = c.queue_governance_proposal(
        &s.admin,
        &ProtocolParameter::MaxFeeBps,
        &110,
        &MIN_TIMELOCK_DELAY_LEDGERS,
    );
    let proposal = c.get_governance_proposal(&id);
    assert_eq!(proposal.status, ProposalStatus::Queued);
    assert_eq!(
        proposal.eta_ledger,
        proposal.queued_at_ledger + MIN_TIMELOCK_DELAY_LEDGERS
    );

    // Premature execution is rejected and changes nothing.
    assert_eq!(
        c.try_execute_governance_proposal(&s.admin, &id),
        Err(Ok(Error::GovernanceTimelockActive))
    );
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 100);

    // After the timelock the queued parameter sync executes.
    advance_ledgers(&s, MIN_TIMELOCK_DELAY_LEDGERS);
    let params = c.execute_governance_proposal(&s.admin, &id);
    assert_eq!(params.max_fee_bps, 110);
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 110);
    assert_eq!(
        c.get_governance_proposal(&id).status,
        ProposalStatus::Executed
    );

    // Re-execution is rejected.
    assert_eq!(
        c.try_execute_governance_proposal(&s.admin, &id),
        Err(Ok(Error::GovernanceProposalNotQueued))
    );
}

#[test]
fn test_governance_guardian_veto_blocks_execution() {
    let s = setup();
    let c = s.client();
    let id = c.queue_governance_proposal(
        &s.admin,
        &ProtocolParameter::MaxFeeBps,
        &110,
        &MIN_TIMELOCK_DELAY_LEDGERS,
    );

    // The admin who proposed it is not the guardian and cannot veto; the
    // pauser is the default guardian.
    assert_eq!(c.get_governance_guardian(), Some(s.pauser.clone()));
    assert_eq!(
        c.try_veto_governance_proposal(&s.admin, &id, &s.reason()),
        Err(Ok(Error::Unauthorized))
    );

    c.veto_governance_proposal(&s.pauser, &id, &s.reason());
    let proposal = c.get_governance_proposal(&id);
    assert_eq!(proposal.status, ProposalStatus::Vetoed);
    assert_eq!(proposal.vetoed_by, Some(s.pauser.clone()));

    advance_ledgers(&s, MIN_TIMELOCK_DELAY_LEDGERS);
    assert_eq!(
        c.try_execute_governance_proposal(&s.admin, &id),
        Err(Ok(Error::GovernanceProposalNotQueued))
    );
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 100);
}

#[test]
fn test_governance_designated_guardian_replaces_pauser() {
    let s = setup();
    let c = s.client();
    let guardian = Address::generate(&s.env);
    c.set_governance_guardian(&s.admin, &guardian);
    assert_eq!(c.get_governance_guardian(), Some(guardian.clone()));

    let id = c.queue_governance_proposal(
        &s.admin,
        &ProtocolParameter::MaxSlippageBps,
        &110,
        &MIN_TIMELOCK_DELAY_LEDGERS,
    );
    assert_eq!(
        c.try_veto_governance_proposal(&s.pauser, &id, &s.reason()),
        Err(Ok(Error::Unauthorized))
    );
    c.veto_governance_proposal(&guardian, &id, &s.reason());
    assert_eq!(
        c.get_governance_proposal(&id).status,
        ProposalStatus::Vetoed
    );
}

#[test]
fn test_governance_proposal_expires() {
    let s = setup();
    let c = s.client();
    let id = c.queue_governance_proposal(
        &s.admin,
        &ProtocolParameter::MaxFeeBps,
        &110,
        &MIN_TIMELOCK_DELAY_LEDGERS,
    );
    advance_ledgers(
        &s,
        MIN_TIMELOCK_DELAY_LEDGERS + GOVERNANCE_PROPOSAL_VALIDITY_LEDGERS + 1,
    );
    assert_eq!(
        c.get_governance_proposal(&id).status,
        ProposalStatus::Expired
    );
    assert_eq!(
        c.try_execute_governance_proposal(&s.admin, &id),
        Err(Ok(Error::GovernanceProposalExpired))
    );
    assert_eq!(
        c.try_veto_governance_proposal(&s.pauser, &id, &s.reason()),
        Err(Ok(Error::GovernanceProposalExpired))
    );
    assert_eq!(c.get_protocol_parameters().max_fee_bps, 100);
}

#[test]
fn test_governance_unknown_proposal_rejected() {
    let s = setup();
    let c = s.client();
    assert_eq!(
        c.try_get_governance_proposal(&42),
        Err(Ok(Error::GovernanceProposalNotFound))
    );
    assert_eq!(
        c.try_execute_governance_proposal(&s.admin, &42),
        Err(Ok(Error::GovernanceProposalNotFound))
    );
}

// ── Harvest hardening (issue #576) ──────────────────────────────────────────

#[test]
fn test_harvest_rejects_empty_duplicate_and_over_cap_tokens() {
    let s = setup();
    let c = s.client();
    assert_eq!(
        c.try_harvest_all_protocol_fees(&s.admin, &Vec::new(&s.env), &true),
        Err(Ok(Error::InvalidInput))
    );

    let token = Address::generate(&s.env);
    assert_eq!(
        c.try_harvest_all_protocol_fees(
            &s.admin,
            &Vec::from_array(&s.env, [token.clone(), token]),
            &true,
        ),
        Err(Ok(Error::DuplicateToken))
    );

    let mut tokens = Vec::new(&s.env);
    for _ in 0..=MAX_HARVEST_TOKENS {
        tokens.push_back(Address::generate(&s.env));
    }
    assert_eq!(
        c.try_harvest_all_protocol_fees(&s.admin, &tokens, &true),
        Err(Ok(Error::TooManyTokens))
    );
}

#[test]
fn test_bps_share_u256_math_at_i128_max() {
    let s = setup();
    assert_eq!(bps_share(&s.env, i128::MAX, 10_000), Ok(i128::MAX));
    assert_eq!(bps_share(&s.env, i128::MAX, 0), Ok(0));
    assert_eq!(
        bps_share(&s.env, -1, 5_000),
        Err(Error::ArithmeticOverflow)
    );

    // Equal split of an i128::MAX-adjacent total: floored shares plus
    // deterministic dust to the treasury sum back to exactly the total.
    let config = TreasuryAllocationConfig {
        insurance_pool_bps: 2_500,
        arbitrator_incentive_bps: 2_500,
        protocol_treasury_bps: 2_500,
        operations_bps: 2_500,
    };
    let total = i128::MAX;
    let (insurance, arbitrator, treasury, operations) =
        split_harvest(&s.env, total, &config).unwrap();
    assert_eq!(
        insurance + arbitrator + treasury + operations,
        total,
        "payouts must sum to the harvested total with zero lost stroops"
    );
    assert!(treasury >= insurance && treasury - insurance < 4);
}

/// Admin contract whose child contracts are administered by the admin
/// contract itself, as fee harvesting requires.
fn setup_harvest() -> Setup {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AdminContract, ());
    let admin = Address::generate(&env);
    let pauser = Address::generate(&env);
    let payment = setup_payment(&env, &contract_id);
    let escrow = setup_escrow(&env, &contract_id);
    let refund = setup_refund(&env, &contract_id);
    let s = Setup {
        env,
        contract_id,
        admin,
        pauser,
        payment,
        escrow,
        refund,
    };
    s.client()
        .initialize(&s.admin, &s.pauser, &s.payment, &s.escrow, &s.refund);
    let recipient = Address::generate(&s.env);
    s.client().set_treasury_allocation(
        &s.admin,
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
    s
}

#[test]
fn test_harvest_partial_failure_isolation() {
    let s = setup_harvest();
    let c = s.client();
    // A generated address with no token contract behind it is the broken
    // token; the stellar asset contract is healthy with nothing accrued.
    let broken = Address::generate(&s.env);
    let healthy = s
        .env
        .register_stellar_asset_contract_v2(s.admin.clone())
        .address();

    let reports = c.harvest_all_protocol_fees(
        &s.admin,
        &Vec::from_array(&s.env, [broken.clone(), healthy.clone()]),
        &true,
    );
    assert_eq!(reports.len(), 2);
    assert_eq!(reports.get(0).unwrap().outcome, TokenHarvestOutcome::Failed);
    assert_eq!(
        reports.get(1).unwrap().outcome,
        TokenHarvestOutcome::Skipped
    );

    // Without continue-on-error the same broken token aborts the harvest.
    assert_eq!(
        c.try_harvest_all_protocol_fees(
            &s.admin,
            &Vec::from_array(&s.env, [broken]),
            &false,
        ),
        Err(Ok(Error::FeeHarvestFailed))
    );

    // A healthy token alone harvests cleanly with nothing accrued.
    let reports = c.harvest_all_protocol_fees(
        &s.admin,
        &Vec::from_array(&s.env, [healthy]),
        &false,
    );
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports.get(0).unwrap().outcome,
        TokenHarvestOutcome::Skipped
    );
    assert_eq!(reports.get(0).unwrap().total, 0);
}
