#![cfg(test)]

use soroban_sdk::{testutils::Address as _, token, xdr::ToXdr, Address, BytesN, Env, String};
use test_utils::{LedgerClock, ProtocolFixture};

use crate::{Currency, PaymentContract, PaymentContractClient, PaymentStatus};

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
    vault: Address,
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
        let vault = Address::generate(&fixture.env);
        Self {
            fixture,
            contract_id,
            vault,
        }
    }

    fn client(&self) -> PaymentContractClient<'_> {
        PaymentContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    fn create(&self, vault: &Address, secret: &BytesN<32>, amount: i128, expiry: u64) -> u64 {
        self.client().create_private_payment(
            &self.fixture.customer,
            &commitment(&self.fixture.env, vault, secret),
            &amount,
            &self.fixture.usdc,
            &Currency::USDC,
            &expiry,
            &String::from_str(&self.fixture.env, ""),
        )
    }

    fn assert_conservation(&self, parties: &[&Address]) {
        let mut total = self.balance(&self.fixture.customer) + self.balance(&self.contract_id);
        for party in parties {
            total += self.balance(party);
        }
        assert_eq!(total, 10_000);
    }
}

fn commitment(env: &Env, vault: &Address, secret: &BytesN<32>) -> BytesN<32> {
    let mut preimage = vault.clone().to_xdr(env);
    preimage.append(&secret.clone().to_xdr(env));
    env.crypto().sha256(&preimage).to_bytes()
}

fn secret(env: &Env, byte: u8) -> BytesN<32> {
    BytesN::from_array(env, &[byte; 32])
}

#[test]
fn private_payment_hides_vault_until_commitment_reveal() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 0);

    let payment = client.get_payment(&payment_id);
    assert_eq!(payment.merchant, setup.contract_id);

    let wrong_secret = secret(&setup.fixture.env, 8);
    assert!(client
        .try_complete_private_payment(&setup.vault, &wrong_secret, &payment_id)
        .is_err());
    assert_eq!(client.get_payment(&payment_id).merchant, setup.contract_id);
    assert_eq!(setup.balance(&setup.vault), 0);

    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert_eq!(setup.balance(&setup.vault), 500);
    assert_eq!(client.get_payment(&payment_id).merchant, setup.vault);
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_commitment_replay_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let vault = setup.vault.clone();
    let first = setup.create(&vault, &secret, 500, 0);

    // The same stealth invoice commitment cannot be reused, even for a
    // different amount.
    assert!(client
        .try_create_private_payment(
            &setup.fixture.customer,
            &commitment(&setup.fixture.env, &vault, &secret),
            &1,
            &setup.fixture.usdc,
            &Currency::USDC,
            &0,
            &String::from_str(&setup.fixture.env, ""),
        )
        .is_err());
    client.complete_private_payment(&vault, &secret, &first);
    // Nor after the original has settled.
    assert!(client
        .try_create_private_payment(
            &setup.fixture.customer,
            &commitment(&setup.fixture.env, &vault, &secret),
            &500,
            &setup.fixture.usdc,
            &Currency::USDC,
            &0,
            &String::from_str(&setup.fixture.env, ""),
        )
        .is_err());
    assert_eq!(setup.balance(&vault), 500);
    setup.assert_conservation(&[&vault]);
}

#[test]
fn private_payment_wrong_vault_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let impostor = Address::generate(&setup.fixture.env);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 0);

    // Knowing the secret is not enough: the reveal binds the vault too.
    assert!(client
        .try_complete_private_payment(&impostor, &secret, &payment_id)
        .is_err());
    assert!(client
        .try_complete_private_payment(&setup.fixture.customer, &secret, &payment_id)
        .is_err());
    assert_eq!(setup.balance(&impostor), 0);
    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert_eq!(setup.balance(&setup.vault), 500);
    setup.assert_conservation(&[&setup.vault, &impostor]);
}

#[test]
fn private_payment_expiry_refunds_payer() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 60);

    LedgerClock::set_timestamp(&setup.fixture.env, 160);
    assert!(!client.is_payment_expired(&payment_id));
    assert!(client.try_expire_payment(&payment_id).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 161);
    assert!(client.is_payment_expired(&payment_id));
    client.expire_payment(&payment_id);

    // Funds never left the payer, and the vault can no longer claim them.
    assert_eq!(setup.balance(&setup.fixture.customer), 10_000);
    assert_eq!(setup.balance(&setup.vault), 0);
    assert_eq!(client.get_payment(&payment_id).status, PaymentStatus::Cancelled);
    assert!(client
        .try_complete_private_payment(&setup.vault, &secret, &payment_id)
        .is_err());
    assert!(client.try_expire_payment(&payment_id).is_err());
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_without_expiry_cannot_expire() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 0);

    LedgerClock::set_timestamp(&setup.fixture.env, 1_000_000);
    assert!(!client.is_payment_expired(&payment_id));
    assert!(client.try_expire_payment(&payment_id).is_err());
    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert_eq!(setup.balance(&setup.vault), 500);
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_same_secret_distinct_vaults_do_not_collide() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let other_vault = Address::generate(&setup.fixture.env);
    assert_ne!(
        commitment(&setup.fixture.env, &setup.vault, &secret),
        commitment(&setup.fixture.env, &other_vault, &secret)
    );

    let first = setup.create(&setup.vault.clone(), &secret, 300, 0);
    let second = setup.create(&other_vault, &secret, 200, 0);
    // Cross-reveals fail; each vault settles only its own invoice.
    assert!(client
        .try_complete_private_payment(&other_vault, &secret, &first)
        .is_err());
    client.complete_private_payment(&setup.vault, &secret, &first);
    client.complete_private_payment(&other_vault, &secret, &second);
    assert_eq!(setup.balance(&setup.vault), 300);
    assert_eq!(setup.balance(&other_vault), 200);
    setup.assert_conservation(&[&setup.vault, &other_vault]);
}

#[test]
fn private_payment_double_complete_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 0);

    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert!(client
        .try_complete_private_payment(&setup.vault, &secret, &payment_id)
        .is_err());
    assert!(client
        .try_complete_payment(&setup.fixture.admin, &payment_id)
        .is_err());
    assert_eq!(setup.balance(&setup.vault), 500);
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_cannot_settle_through_public_path() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    let payment_id = setup.create(&setup.vault.clone(), &secret, 500, 0);

    // The admin completion path must not bypass the commitment reveal.
    assert!(client
        .try_complete_payment(&setup.fixture.admin, &payment_id)
        .is_err());
    assert_eq!(client.get_payment(&payment_id).merchant, setup.contract_id);
    assert_eq!(setup.balance(&setup.vault), 0);
    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert_eq!(setup.balance(&setup.vault), 500);
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_unknown_id_rejected() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    assert!(client
        .try_complete_private_payment(&setup.vault, &secret, &999)
        .is_err());
    assert!(!client.is_payment_expired(&999));
    assert!(client.try_expire_payment(&999).is_err());
    setup.assert_conservation(&[&setup.vault]);
}

#[test]
fn private_payment_insufficient_customer_balance_settles_nothing() {
    let setup = Setup::new();
    let client = setup.client();
    let secret = secret(&setup.fixture.env, 7);
    // Customer holds 10_000; the invoice asks for more than that.
    let payment_id = setup.create(&setup.vault.clone(), &secret, 10_001, 0);
    assert!(client
        .try_complete_private_payment(&setup.vault, &secret, &payment_id)
        .is_err());
    assert_eq!(setup.balance(&setup.vault), 0);
    assert_eq!(setup.balance(&setup.fixture.customer), 10_000);
    assert_eq!(client.get_payment(&payment_id).status, PaymentStatus::Pending);

    setup
        .fixture
        .mint(&setup.fixture.usdc.clone(), &setup.fixture.customer.clone(), 1);
    client.complete_private_payment(&setup.vault, &secret, &payment_id);
    assert_eq!(setup.balance(&setup.vault), 10_001);
    assert_eq!(setup.balance(&setup.fixture.customer), 0);
}
