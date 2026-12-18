#![cfg(test)]

use soroban_sdk::{testutils::Address as _, token, Address};
use test_utils::{LedgerClock, ProtocolFixture};

use crate::{PaymentContract, PaymentContractClient};

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
}

impl Setup {
    fn new() -> Self {
        let mut fixture = ProtocolFixture::with_funding(10_000);
        LedgerClock::set_timestamp(&fixture.env, 100);
        let admin = fixture.admin.clone();
        let contract_id = fixture.deploy_payment(|env| {
            let contract_id = env.register(PaymentContract, ());
            PaymentContractClient::new(env, &contract_id).initialize(&admin);
            contract_id
        });
        Self {
            fixture,
            contract_id,
        }
    }

    fn client(&self) -> PaymentContractClient<'_> {
        PaymentContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn open(&self, deposit: i128, rate: i128, start: u64, stop: u64) -> u64 {
        self.client().open_streaming_channel(
            &self.fixture.customer,
            &self.fixture.merchant,
            &self.fixture.usdc,
            &deposit,
            &rate,
            &start,
            &stop,
        )
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    fn assert_conservation(&self) {
        assert_eq!(
            self.balance(&self.fixture.customer)
                + self.balance(&self.fixture.merchant)
                + self.balance(&self.contract_id),
            10_000
        );
    }
}

#[test]
fn streaming_claims_accrue_linearly_and_close_refunds_unearned_funds() {
    let setup = Setup::new();
    let client = setup.client();
    let merchant = &setup.fixture.merchant;
    let customer = &setup.fixture.customer;

    let channel_id = setup.open(1_000, 10, 100, 200);
    LedgerClock::set_timestamp(&setup.fixture.env, 130);
    assert_eq!(client.get_streaming_claimable(&channel_id), 300);
    assert_eq!(client.claim_streaming_channel(merchant, &channel_id), 300);

    LedgerClock::set_timestamp(&setup.fixture.env, 150);
    assert_eq!(client.get_streaming_claimable(&channel_id), 200);
    assert_eq!(client.claim_streaming_channel(merchant, &channel_id), 200);
    LedgerClock::set_timestamp(&setup.fixture.env, 160);
    assert_eq!(client.close_streaming_channel(customer, &channel_id), 400);

    assert_eq!(setup.balance(merchant), 600);
    assert_eq!(setup.balance(customer), 9_400);
    assert_eq!(setup.balance(&setup.contract_id), 0);
    setup.assert_conservation();
}

#[test]
fn streaming_accrual_clamps_at_deposit_exhaustion() {
    let setup = Setup::new();
    let client = setup.client();
    let channel_id = setup.open(100, 10, 100, 200);

    // 50 seconds at 10/sec would accrue 500, but only 100 was deposited.
    LedgerClock::set_timestamp(&setup.fixture.env, 150);
    assert_eq!(client.get_streaming_claimable(&channel_id), 100);
    assert_eq!(
        client.claim_streaming_channel(&setup.fixture.merchant, &channel_id),
        100
    );
    LedgerClock::set_timestamp(&setup.fixture.env, 200);
    assert_eq!(client.get_streaming_claimable(&channel_id), 0);
    assert!(client
        .try_claim_streaming_channel(&setup.fixture.merchant, &channel_id)
        .is_err());
    assert_eq!(
        client.close_streaming_channel(&setup.fixture.customer, &channel_id),
        0
    );
    assert_eq!(setup.balance(&setup.contract_id), 0);
    setup.assert_conservation();
}

#[test]
fn streaming_accrual_clamps_at_stop_time() {
    let setup = Setup::new();
    let client = setup.client();
    let channel_id = setup.open(10_000, 10, 100, 150);

    LedgerClock::set_timestamp(&setup.fixture.env, 500);
    assert_eq!(client.get_streaming_claimable(&channel_id), 500);
    assert_eq!(
        client.close_streaming_channel(&setup.fixture.customer, &channel_id),
        9_500
    );
    assert_eq!(setup.balance(&setup.fixture.merchant), 500);
    setup.assert_conservation();
}

#[test]
fn streaming_multiple_channels_are_independent() {
    let setup = Setup::new();
    let client = setup.client();
    let customer = &setup.fixture.customer;
    let merchant = &setup.fixture.merchant;
    let first = setup.open(100, 10, 100, 200);
    let second = setup.open(1_000, 5, 100, 300);
    assert_ne!(first, second);

    LedgerClock::set_timestamp(&setup.fixture.env, 110);
    // First channel is exhausted; the second keeps accruing at its own rate.
    assert_eq!(client.claim_streaming_channel(merchant, &first), 100);
    assert_eq!(client.get_streaming_claimable(&second), 50);
    assert_eq!(client.close_streaming_channel(customer, &first), 0);
    LedgerClock::set_timestamp(&setup.fixture.env, 130);
    assert_eq!(client.claim_streaming_channel(merchant, &second), 150);
    assert_eq!(client.close_streaming_channel(customer, &second), 850);
    assert_eq!(setup.balance(merchant), 250);
    setup.assert_conservation();
}

#[test]
fn streaming_close_pays_accrued_and_refunds_rest_atomically() {
    let setup = Setup::new();
    let client = setup.client();
    let customer = &setup.fixture.customer;
    let merchant = &setup.fixture.merchant;
    let channel_id = setup.open(1_000, 10, 100, 200);

    LedgerClock::set_timestamp(&setup.fixture.env, 137);
    let merchant_before = setup.balance(merchant);
    let customer_before = setup.balance(customer);
    assert_eq!(client.close_streaming_channel(customer, &channel_id), 630);
    assert_eq!(setup.balance(merchant), merchant_before + 370);
    assert_eq!(setup.balance(customer), customer_before + 630);
    assert_eq!(setup.balance(&setup.contract_id), 0);
    assert_eq!(client.get_streaming_channel(&channel_id).claimed, 370);
    setup.assert_conservation();
}

#[test]
fn streaming_invalid_open_parameters_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let customer = &setup.fixture.customer;
    let merchant = &setup.fixture.merchant;
    let asset = &setup.fixture.usdc;

    for (deposit, rate, start, stop) in [
        (0, 10, 100, 200),
        (-100, 10, 100, 200),
        (100, 0, 100, 200),
        (100, -10, 100, 200),
        (100, 10, 99, 200),
        (100, 10, 100, 100),
        (100, 10, 200, 100),
    ] {
        assert!(client
            .try_open_streaming_channel(customer, merchant, asset, &deposit, &rate, &start, &stop)
            .is_err());
    }
    assert_eq!(setup.balance(&setup.contract_id), 0);
    setup.assert_conservation();
}

#[test]
fn streaming_overflow_rate_clamps_to_deposit() {
    let setup = Setup::new();
    let client = setup.client();
    let channel_id = setup.open(1_000, i128::MAX / 2, 100, 200);

    LedgerClock::set_timestamp(&setup.fixture.env, 101);
    assert_eq!(client.get_streaming_claimable(&channel_id), 1_000);
    assert_eq!(
        client.claim_streaming_channel(&setup.fixture.merchant, &channel_id),
        1_000
    );
    setup.assert_conservation();
}

#[test]
fn streaming_unauthorized_claim_and_close_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let stranger = Address::generate(&setup.fixture.env);
    let channel_id = setup.open(1_000, 10, 100, 200);
    LedgerClock::set_timestamp(&setup.fixture.env, 110);

    assert!(client.try_claim_streaming_channel(&stranger, &channel_id).is_err());
    assert!(client
        .try_claim_streaming_channel(&setup.fixture.customer, &channel_id)
        .is_err());
    assert!(client.try_close_streaming_channel(&stranger, &channel_id).is_err());
    assert!(client
        .try_close_streaming_channel(&setup.fixture.merchant, &channel_id)
        .is_err());
    assert_eq!(setup.balance(&setup.contract_id), 1_000);

    assert_eq!(
        client.claim_streaming_channel(&setup.fixture.merchant, &channel_id),
        100
    );
    setup.assert_conservation();
}

#[test]
fn streaming_claim_before_start_and_double_claim_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let merchant = &setup.fixture.merchant;
    let channel_id = setup.open(1_000, 10, 200, 300);

    assert_eq!(client.get_streaming_claimable(&channel_id), 0);
    assert!(client.try_claim_streaming_channel(merchant, &channel_id).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 210);
    assert_eq!(client.claim_streaming_channel(merchant, &channel_id), 100);
    // Stale-state replay: nothing new has accrued at the same timestamp.
    assert!(client.try_claim_streaming_channel(merchant, &channel_id).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 211);
    assert_eq!(client.claim_streaming_channel(merchant, &channel_id), 10);
    setup.assert_conservation();
}

#[test]
fn streaming_closed_and_unknown_channel_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let customer = &setup.fixture.customer;
    let merchant = &setup.fixture.merchant;
    let channel_id = setup.open(1_000, 10, 100, 200);
    LedgerClock::set_timestamp(&setup.fixture.env, 110);
    assert_eq!(client.close_streaming_channel(customer, &channel_id), 900);
    assert!(!client.get_streaming_channel(&channel_id).open);

    assert!(client.try_close_streaming_channel(customer, &channel_id).is_err());
    assert!(client.try_claim_streaming_channel(merchant, &channel_id).is_err());
    assert!(client.try_get_streaming_channel(&999).is_err());
    assert!(client.try_get_streaming_claimable(&999).is_err());
    assert!(client.try_claim_streaming_channel(merchant, &999).is_err());
    assert!(client.try_close_streaming_channel(customer, &999).is_err());
    setup.assert_conservation();
}
