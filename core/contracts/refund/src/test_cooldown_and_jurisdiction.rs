use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

fn fixture() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let address = env.register(RefundContract, ());
    let contract = RefundContractClient::new(&env, &address);
    let admin = Address::generate(&env);
    env.ledger().set_timestamp(1_000);
    contract.initialize(&admin);
    (env, address, admin)
}

fn tiers(env: &Env, spec: &[(u64, u32)]) -> Vec<RefundTier> {
    let mut out = Vec::new(env);
    for (days, bps) in spec {
        out.push_back(RefundTier {
            days_from_purchase: *days,
            max_refund_bps: *bps,
        });
    }
    out
}

#[test]
fn jurisdiction_floor_validates_codes_bps_and_admin() {
    let (env, address, admin) = fixture();
    let contract = RefundContractClient::new(&env, &address);
    let stranger = Address::generate(&env);
    let de = String::from_str(&env, "DE");
    // Only the admin may register floors.
    assert!(contract
        .try_set_jurisdiction_floor(&stranger, &de, &1_209_600, &5_000, &true)
        .is_err());
    // ISO-3166-1 alpha-2 uppercase only, bps capped at 10,000.
    for bad in ["de", "DEU", "D1", ""] {
        assert!(contract
            .try_set_jurisdiction_floor(
                &admin,
                &String::from_str(&env, bad),
                &1_209_600,
                &5_000,
                &true
            )
            .is_err());
    }
    assert!(contract
        .try_set_jurisdiction_floor(&admin, &de, &1_209_600, &10_001, &true)
        .is_err());

    contract.set_jurisdiction_floor(&admin, &de, &1_209_600, &5_000, &true);
    let floor = contract.get_jurisdiction_floor(&de).unwrap();
    assert_eq!(floor.min_refund_window_seconds, 1_209_600);
    assert_eq!(floor.min_refund_percentage_bps, 5_000);
    assert!(floor.allow_no_reason_return);
    assert!(floor.active);
}

#[test]
fn merchant_policy_cannot_undercut_jurisdiction_floor() {
    let (env, address, admin) = fixture();
    let contract = RefundContractClient::new(&env, &address);
    let merchant = Address::generate(&env);
    let de = String::from_str(&env, "DE");
    // 14-day statutory window at at least 50%.
    contract.set_jurisdiction_floor(&admin, &de, &(14 * 24 * 60 * 60), &5_000, &true);
    contract.set_merchant_jurisdiction(&admin, &merchant, &de);
    assert_eq!(contract.get_merchant_jurisdiction(&merchant), Some(de));

    // Window too short, then percentage too low: both rejected.
    assert!(contract
        .try_set_refund_policy(&merchant, &tiers(&env, &[(7, 10_000)]))
        .is_err());
    assert!(contract
        .try_set_refund_policy(&merchant, &tiers(&env, &[(30, 4_000)]))
        .is_err());
    // A tier covering the statutory window at the statutory percentage is
    // accepted, including alongside a more generous early tier.
    contract.set_refund_policy(&merchant, &tiers(&env, &[(7, 10_000), (30, 5_000)]));
}

#[test]
fn cooldown_blocks_repeat_pair_until_expiry_or_override() {
    let (env, address, admin) = fixture();
    let contract = RefundContractClient::new(&env, &address);
    let arbitrator = Address::generate(&env);
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let other_merchant = Address::generate(&env);
    contract.set_arbitrator_cooldown_config(&admin, &1_000);
    assert_eq!(contract.get_arbitrator_cooldown_config(), 1_000);
    assert!(contract.is_arbitrator_eligible(&arbitrator, &merchant, &customer));

    // Simulate the ArbitrationCaseDecided recording for a decided case.
    env.as_contract(&address, || {
        let panel = Vec::from_array(&env, [arbitrator.clone()]);
        cooldown_registry::record_case_decided(&env, 42, &panel, &merchant, &customer);
    });
    let record = contract
        .get_arbitrator_cooldown(&arbitrator, &merchant)
        .unwrap();
    assert_eq!(record.last_dispute_id, 42);
    assert_eq!(record.total_disputes_handled, 1);
    assert_eq!(record.cooldown_until, 2_000);
    // Blocked against either party, still eligible for unrelated pairs.
    assert!(!contract.is_arbitrator_eligible(&arbitrator, &merchant, &customer));
    assert!(!contract.is_arbitrator_eligible(
        &arbitrator,
        &other_merchant,
        &customer
    ));
    assert!(contract.is_arbitrator_eligible(
        &arbitrator,
        &other_merchant,
        &Address::generate(&env)
    ));

    // Eligibility returns once the cooldown elapses.
    env.ledger().set_timestamp(2_000);
    assert!(contract.is_arbitrator_eligible(&arbitrator, &merchant, &customer));

    // A fresh record can be cleared early only by the admin override.
    env.as_contract(&address, || {
        let panel = Vec::from_array(&env, [arbitrator.clone()]);
        cooldown_registry::record_case_decided(&env, 43, &panel, &merchant, &customer);
    });
    assert!(!contract.is_arbitrator_eligible(&arbitrator, &merchant, &customer));
    let stranger = Address::generate(&env);
    assert!(contract
        .try_admin_override_arbitrator_cooldown(&stranger, &arbitrator, &merchant)
        .is_err());
    contract.admin_override_arbitrator_cooldown(&admin, &arbitrator, &merchant);
    contract.admin_override_arbitrator_cooldown(&admin, &arbitrator, &customer);
    assert!(contract.is_arbitrator_eligible(&arbitrator, &merchant, &customer));
    assert_eq!(
        contract
            .get_arbitrator_cooldown(&arbitrator, &merchant)
            .map(|r| r.total_disputes_handled),
        None
    );
}
