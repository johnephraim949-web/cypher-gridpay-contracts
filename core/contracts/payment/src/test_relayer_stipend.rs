#![cfg(test)]

use soroban_sdk::{testutils::Address as _, token, Address, String};
use test_utils::ProtocolFixture;

use crate::{Currency, FeeConfig, PaymentContract, PaymentContractClient};

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
}

impl Setup {
    /// 1% protocol fee; relayers accrue `stipend_bps` of each fee.
    fn new(stipend_bps: u32) -> Self {
        let mut fixture = ProtocolFixture::with_funding(10_000);
        let admin = fixture.admin.clone();
        let contract_id = fixture.deploy_payment(|env| {
            let contract_id = env.register(PaymentContract, ());
            PaymentContractClient::new(env, &contract_id).initialize(&admin);
            contract_id
        });
        let setup = Self {
            fixture,
            contract_id,
        };
        setup.set_fee_active(true);
        setup
            .client()
            .set_relayer_stipend_bps(&setup.fixture.admin, &stipend_bps);
        setup
    }

    fn set_fee_active(&self, active: bool) {
        self.client().set_fee_config(
            &self.fixture.admin,
            &FeeConfig {
                fee_bps: 100,
                min_fee: 0,
                max_fee: 0,
                treasury: self.fixture.admin.clone(),
                fee_token: self.fixture.usdc.clone(),
                active,
            },
        );
    }

    fn client(&self) -> PaymentContractClient<'_> {
        PaymentContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    /// Creates and completes a payment; the admin completes it, so the
    /// admin is the relayer who accrues the stipend.
    fn complete_payment(&self, amount: i128) {
        let client = self.client();
        let payment_id = client.create_payment(
            &self.fixture.customer,
            &self.fixture.merchant,
            &amount,
            &self.fixture.usdc,
            &Currency::USDC,
            &0,
            &String::from_str(&self.fixture.env, ""),
        );
        client.complete_payment(&self.fixture.admin, &payment_id);
    }

    fn assert_conservation(&self) {
        assert_eq!(
            self.balance(&self.fixture.customer)
                + self.balance(&self.fixture.merchant)
                + self.balance(&self.fixture.admin)
                + self.balance(&self.contract_id),
            10_000
        );
    }
}

#[test]
fn completion_relayers_accrue_and_claim_a_share_of_fees() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(1_000);

    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 2);
    assert_eq!(client.get_accumulated_fees(), 8);
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 2);
    assert_eq!(setup.balance(admin), 2);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 0);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_double_claim_rejected() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(1_000);

    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 2);
    // Replay for the same sponsored payment pays nothing twice.
    assert!(client.try_claim_relayer_stipend(admin, &setup.fixture.usdc).is_err());
    assert_eq!(setup.balance(admin), 2);
    assert_eq!(client.get_accumulated_fees(), 8);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_unauthorized_claimants_rejected() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let stranger = Address::generate(&setup.fixture.env);
    setup.complete_payment(1_000);

    for claimant in [&stranger, &setup.fixture.merchant, &setup.fixture.customer] {
        assert!(client.try_claim_relayer_stipend(claimant, &setup.fixture.usdc).is_err());
        assert_eq!(client.get_relayer_stipend(claimant, &setup.fixture.usdc), 0);
    }
    // The real relayer's accrual is untouched by the attempts.
    assert_eq!(
        client.get_relayer_stipend(&setup.fixture.admin, &setup.fixture.usdc),
        2
    );
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_bps_cap_and_admin_only() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    let stranger = Address::generate(&setup.fixture.env);

    assert!(client.try_set_relayer_stipend_bps(admin, &10_001).is_err());
    assert!(client.try_set_relayer_stipend_bps(&stranger, &5_000).is_err());
    assert!(client
        .try_set_relayer_stipend_bps(&setup.fixture.merchant, &5_000)
        .is_err());

    // At the 100% cap the whole fee goes to the relayer, none is retained.
    client.set_relayer_stipend_bps(admin, &10_000);
    setup.complete_payment(1_000);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 10);
    assert_eq!(client.get_accumulated_fees(), 0);
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 10);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_empty_fee_pool_pays_nothing() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;

    // No payments completed yet.
    assert!(client.try_claim_relayer_stipend(admin, &setup.fixture.usdc).is_err());
    // Fees inactive: completion accrues no stipend.
    setup.set_fee_active(false);
    setup.complete_payment(1_000);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 0);
    assert_eq!(client.get_accumulated_fees(), 0);
    assert!(client.try_claim_relayer_stipend(admin, &setup.fixture.usdc).is_err());
    assert_eq!(setup.balance(&setup.fixture.merchant), 1_000);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_zero_bps_accrues_nothing() {
    let setup = Setup::new(0);
    let client = setup.client();
    setup.complete_payment(1_000);
    assert_eq!(
        client.get_relayer_stipend(&setup.fixture.admin, &setup.fixture.usdc),
        0
    );
    assert_eq!(client.get_accumulated_fees(), 10);
    assert!(client
        .try_claim_relayer_stipend(&setup.fixture.admin, &setup.fixture.usdc)
        .is_err());
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_accumulates_across_payments() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(1_000);
    setup.complete_payment(1_000);
    setup.complete_payment(2_000);

    // Fees 10 + 10 + 20; stipend is a quarter of each, floored per payment.
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 9);
    assert_eq!(client.get_accumulated_fees(), 31);
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 9);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_is_share_of_fee_not_principal() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(10_000);

    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 25);
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 25);
    assert_eq!(setup.balance(&setup.fixture.merchant), 9_900);
    assert_eq!(setup.balance(&setup.fixture.customer), 0);
    assert_eq!(setup.balance(&setup.contract_id), 75);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_claim_wrong_token_rejected() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(1_000);

    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.xlm), 0);
    assert!(client.try_claim_relayer_stipend(admin, &setup.fixture.xlm).is_err());
    // The USDC accrual survives the failed XLM claim.
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 2);
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_rounds_down_on_small_fees() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    // Fee is 1; a quarter of it floors to zero.
    setup.complete_payment(100);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 0);
    assert_eq!(client.get_accumulated_fees(), 1);
    assert!(client.try_claim_relayer_stipend(admin, &setup.fixture.usdc).is_err());
    setup.assert_conservation();
}

#[test]
fn relayer_stipend_bps_change_applies_to_future_payments_only() {
    let setup = Setup::new(2_500);
    let client = setup.client();
    let admin = &setup.fixture.admin;
    setup.complete_payment(1_000);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 2);

    client.set_relayer_stipend_bps(admin, &0);
    setup.complete_payment(1_000);
    assert_eq!(client.get_relayer_stipend(admin, &setup.fixture.usdc), 2);
    assert_eq!(client.claim_relayer_stipend(admin, &setup.fixture.usdc), 2);
    setup.assert_conservation();
}
