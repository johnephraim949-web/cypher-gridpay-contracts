#![cfg(test)]
use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Address, Env, Vec,
};

// Mock payment contract: the refund contract reads `created_at` from the
// payment contract via a cross-contract `get_payment` call, so policy-tier
// tests install a mock whose stored payment they can re-date per case.
#[contract]
pub struct MockPaymentContract;

#[contractimpl]
impl MockPaymentContract {
    pub fn set_payment(env: Env, payment: ExternalPayment) {
        env.storage().instance().set(&payment.id, &payment);
    }

    pub fn get_payment(env: Env, payment_id: u64) -> ExternalPayment {
        env.storage().instance().get(&payment_id).unwrap()
    }

    pub fn check_payment_customer(env: Env, payment_id: u64, customer: Address) -> bool {
        let payment: ExternalPayment = env.storage().instance().get(&payment_id).unwrap();
        payment.id == payment_id
            && payment.customer == customer
            && payment.status == ExternalPaymentStatus::Completed
    }
}

struct Fixture {
    client: RefundContractClient<'static>,
    admin: Address,
    mock: MockPaymentContractClient<'static>,
}

fn setup_test(env: &Env) -> Fixture {
    env.mock_all_auths();
    let admin = Address::generate(env);
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(env, &contract_id);
    client.initialize(&admin);

    let mock_id = env.register(MockPaymentContract, ());
    let mock = MockPaymentContractClient::new(env, &mock_id);
    client.set_payment_contract_address(&admin, &mock_id);

    Fixture { client, admin, mock }
}

/// Stores a completed payment for `merchant` created at `created_at`.
fn set_payment_created_at(f: &Fixture, env: &Env, merchant: &Address, created_at: u64) {
    f.mock.set_payment(&ExternalPayment {
        id: 1,
        customer: Address::generate(env),
        merchant: merchant.clone(),
        amount: 1000,
        token: Address::generate(env),
        currency: ExternalCurrency::USDC,
        status: ExternalPaymentStatus::Completed,
        created_at,
        expires_at: created_at + 86_400,
        metadata: String::from_str(env, ""),
        notes: String::from_str(env, ""),
        refunded_amount: 0,
    });
}

const DAY: u64 = 24 * 60 * 60;
const NOW: u64 = 1000 * DAY;

#[test]
fn test_tier_selection_logic() {
    let env = Env::default();
    let f = setup_test(&env);
    let merchant = Address::generate(&env);
    env.ledger().set_timestamp(NOW);

    // 7 days (100%), 30 days (50%), 60 days (25%)
    let tiers = Vec::from_array(
        &env,
        [
            RefundTier { days_from_purchase: 7, max_refund_bps: 10000 },
            RefundTier { days_from_purchase: 30, max_refund_bps: 5000 },
            RefundTier { days_from_purchase: 60, max_refund_bps: 2500 },
        ],
    );
    f.client.set_refund_policy(&merchant, &tiers);

    // Day 6: inside the first tier.
    set_payment_created_at(&f, &env, &merchant, NOW - 6 * DAY);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 10000);

    // Boundary: exactly 7 days still matches the 7-day tier.
    set_payment_created_at(&f, &env, &merchant, NOW - 7 * DAY);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 10000);

    // Day 8: falls through to the 30-day tier.
    set_payment_created_at(&f, &env, &merchant, NOW - 8 * DAY);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 5000);

    // Day 31: falls through to the 60-day tier.
    set_payment_created_at(&f, &env, &merchant, NOW - 31 * DAY);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 2500);

    // Day 61: no tier matches.
    set_payment_created_at(&f, &env, &merchant, NOW - 61 * DAY);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 0);
}

#[test]
fn test_zero_tiers_rejection() {
    let env = Env::default();
    let f = setup_test(&env);
    let merchant = Address::generate(&env);
    env.ledger().set_timestamp(NOW);

    f.client.set_refund_policy(&merchant, &Vec::new(&env));
    set_payment_created_at(&f, &env, &merchant, NOW - DAY);

    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 0);
}

#[test]
fn test_tier_update_immediate_effect() {
    let env = Env::default();
    let f = setup_test(&env);
    let merchant = Address::generate(&env);
    env.ledger().set_timestamp(NOW);
    set_payment_created_at(&f, &env, &merchant, NOW - 10 * DAY);

    // Policy 1: 100% up to 7 days, 50% up to 30 days.
    let tiers1 = Vec::from_array(
        &env,
        [
            RefundTier { days_from_purchase: 7, max_refund_bps: 10000 },
            RefundTier { days_from_purchase: 30, max_refund_bps: 5000 },
        ],
    );
    f.client.set_refund_policy(&merchant, &tiers1);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 5000);

    // Update Policy 2: change the 30-day tier to 20%; the new tier applies
    // immediately to the same payment.
    let tiers2 = Vec::from_array(
        &env,
        [
            RefundTier { days_from_purchase: 7, max_refund_bps: 10000 },
            RefundTier { days_from_purchase: 30, max_refund_bps: 2000 },
        ],
    );
    f.client.set_refund_policy(&merchant, &tiers2);
    assert_eq!(f.client.get_applicable_refund_bps(&merchant, &1), 2000);
}

#[test]
fn test_child_merchant_inherits_parent_tiers_until_overridden() {
    let env = Env::default();
    let f = setup_test(&env);
    let parent = Address::generate(&env);
    let child = Address::generate(&env);
    env.ledger().set_timestamp(NOW);
    set_payment_created_at(&f, &env, &child, NOW - 10 * DAY);

    let parent_tiers = Vec::from_array(
        &env,
        [RefundTier { days_from_purchase: 30, max_refund_bps: 5000 }],
    );
    f.client.set_refund_policy(&parent, &parent_tiers);
    f.client.set_merchant_parent(&f.admin, &child, &parent);

    // No policy of its own: the child inherits the parent's tiers.
    assert_eq!(f.client.get_applicable_refund_bps(&child, &1), 5000);

    // An explicit child policy overrides the inherited one.
    let child_tiers = Vec::from_array(
        &env,
        [RefundTier { days_from_purchase: 30, max_refund_bps: 9000 }],
    );
    f.client.set_refund_policy(&child, &child_tiers);
    assert_eq!(f.client.get_applicable_refund_bps(&child, &1), 9000);
}
