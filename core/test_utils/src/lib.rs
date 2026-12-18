//! Shared test fixtures for the core contracts (#97, #562): a mocked
//! environment, party addresses, funded mock tokens, a multi-contract
//! [`ProtocolFixture`], a malicious [`AdversarialToken`], a [`LedgerClock`],
//! and [`EventAssertions`].
//!
//! This crate is only ever a `dev-dependencies` entry of the contracts, so
//! none of it can leak into production WASM builds.
#![no_std]

#[cfg(test)]
extern crate std;

pub mod adversarial_token;
pub mod clock;
pub mod events;
pub mod fixture;

pub use adversarial_token::{AdversarialToken, AdversarialTokenClient, AdversarialTokenConfig};
pub use clock::LedgerClock;
pub use events::EventAssertions;
pub use fixture::{AuthMode, ProtocolFixture};

use soroban_sdk::{testutils::Address as _, token::StellarAssetClient, Address, Env};

/// A default test environment with every `require_auth` mocked.
pub fn setup_test_env() -> Env {
    let env = Env::default();
    env.mock_all_auths();
    env
}

/// Three distinct generated addresses: `(payer, payee, arbiter)`.
pub fn generate_parties(env: &Env) -> (Address, Address, Address) {
    (
        Address::generate(env),
        Address::generate(env),
        Address::generate(env),
    )
}

/// Registers a Stellar asset contract and mints `amount` to `holder`.
/// Returns the token contract's address.
pub fn create_mock_token(env: &Env, holder: &Address, amount: i128) -> Address {
    let issuer = Address::generate(env);
    let token = env.register_stellar_asset_contract_v2(issuer).address();
    StellarAssetClient::new(env, &token).mint(holder, &amount);
    token
}

#[cfg(test)]
mod tests {
    use super::*;
    use soroban_sdk::testutils::{Ledger, MockAuth, MockAuthInvoke};
    use soroban_sdk::{token, vec, IntoVal};

    #[test]
    fn fixture_funds_customer_and_tracks_deployments() {
        let mut fixture = ProtocolFixture::with_funding(5_000);
        assert_eq!(fixture.customer_balance(&fixture.usdc.clone()), 5_000);
        assert_eq!(fixture.customer_balance(&fixture.xlm.clone()), 5_000);
        assert_eq!(fixture.merchant_balance(&fixture.usdc.clone()), 0);
        assert_ne!(fixture.usdc, fixture.xlm);
        assert_ne!(fixture.customer, fixture.merchant);
        assert_ne!(fixture.merchant, fixture.arbitrator);

        let payment = fixture.deploy_payment(|env| {
            env.register_stellar_asset_contract_v2(Address::generate(env))
                .address()
        });
        let escrow = fixture.deploy_escrow(|env| {
            env.register_stellar_asset_contract_v2(Address::generate(env))
                .address()
        });
        let refund = fixture.deploy_refund(|env| {
            env.register_stellar_asset_contract_v2(Address::generate(env))
                .address()
        });
        assert_eq!(fixture.require_all_deployed(), (payment, escrow, refund));

        fixture.mint(&fixture.usdc.clone(), &fixture.merchant.clone(), 250);
        assert_eq!(fixture.merchant_balance(&fixture.usdc.clone()), 250);
    }

    #[test]
    fn fixture_supports_explicit_mock_auths() {
        let mut fixture = ProtocolFixture::explicit_auths(1_000);
        assert_eq!(fixture.auth_mode, AuthMode::Explicit);
        let usdc = fixture.usdc.clone();
        let customer = fixture.customer.clone();
        let merchant = fixture.merchant.clone();
        // Only this one transfer is authorized.
        fixture.mock_auths(&[MockAuth {
            address: &customer,
            invoke: &MockAuthInvoke {
                contract: &usdc,
                fn_name: "transfer",
                args: vec![
                    &fixture.env,
                    customer.clone().into_val(&fixture.env),
                    merchant.clone().into_val(&fixture.env),
                    400i128.into_val(&fixture.env),
                ],
                sub_invokes: &[],
            },
        }]);
        token::Client::new(&fixture.env, &usdc).transfer(&customer, &merchant, &400);
        assert_eq!(fixture.customer_balance(&usdc), 600);
        assert_eq!(fixture.merchant_balance(&usdc), 400);
    }

    #[test]
    fn ledger_clock_moves_time_and_sequence_independently() {
        let env = setup_test_env();
        LedgerClock::set_timestamp(&env, 1_000);
        assert_eq!(LedgerClock::now(&env), 1_000);
        LedgerClock::advance_secs(&env, 60);
        assert_eq!(env.ledger().timestamp(), 1_060);
        let sequence = LedgerClock::sequence(&env);
        LedgerClock::advance_ledgers(&env, 5);
        assert_eq!(LedgerClock::sequence(&env), sequence + 5);
        assert_eq!(LedgerClock::now(&env), 1_060);
    }

    fn adversarial_setup() -> (Env, Address, Address, Address, AdversarialTokenClient<'static>) {
        let env = setup_test_env();
        let admin = Address::generate(&env);
        let alice = Address::generate(&env);
        let bob = Address::generate(&env);
        let token_id = env.register(AdversarialToken, ());
        let client = AdversarialTokenClient::new(&env, &token_id);
        client.initialize(&admin);
        client.mint(&alice, &1_000);
        (env, admin, alice, bob, client)
    }

    #[test]
    fn adversarial_token_fee_on_transfer_skimms_recipient() {
        let (_env, admin, alice, bob, client) = adversarial_setup();
        client.set_config(
            &admin,
            &AdversarialTokenConfig {
                fee_bps: 1_000,
                balance_offset: 0,
                revert_on_transfer: false,
            },
        );
        client.transfer(&alice, &bob, &200);
        assert_eq!(client.balance(&alice), 800);
        assert_eq!(client.balance(&bob), 180);
    }

    #[test]
    fn adversarial_token_balance_can_lie() {
        let (_env, admin, alice, bob, client) = adversarial_setup();
        client.set_config(
            &admin,
            &AdversarialTokenConfig {
                fee_bps: 0,
                balance_offset: 500,
                revert_on_transfer: false,
            },
        );
        assert_eq!(client.balance(&alice), 1_500);
        assert_eq!(client.raw_balance_of(&alice), 1_000);
        // The reported balance cannot actually be spent.
        assert!(client.try_transfer(&alice, &bob, &1_001).is_err());
        client.transfer(&alice, &bob, &1_000);
        assert_eq!(client.raw_balance_of(&bob), 1_000);
    }

    #[test]
    fn adversarial_token_can_revert_every_transfer() {
        let (_env, admin, alice, bob, client) = adversarial_setup();
        client.set_config(
            &admin,
            &AdversarialTokenConfig {
                fee_bps: 0,
                balance_offset: 0,
                revert_on_transfer: true,
            },
        );
        assert!(client.try_transfer(&alice, &bob, &1).is_err());
        assert_eq!(client.raw_balance_of(&alice), 1_000);
        assert_eq!(client.raw_balance_of(&bob), 0);
    }

    #[test]
    fn adversarial_token_callback_fires_once() {
        let (_env, admin, alice, bob, client) = adversarial_setup();
        let token_id = client.address.clone();
        client.set_callback(&admin, &Some(token_id));
        client.transfer(&alice, &bob, &300);
        assert_eq!(client.callback_count(), 1);
        assert_eq!(client.last_callback_amount(), 300);
        // One-shot: a second transfer does not re-enter.
        client.transfer(&alice, &bob, &100);
        assert_eq!(client.callback_count(), 1);
        assert_eq!(client.balance(&bob), 400);
    }

    #[test]
    fn adversarial_token_allowance_and_transfer_from() {
        let (env, _admin, alice, bob, client) = adversarial_setup();
        let spender = Address::generate(&env);
        client.approve(&alice, &spender, &250, &1_000);
        assert_eq!(client.allowance(&alice, &spender), 250);
        assert!(client
            .try_transfer_from(&spender, &alice, &bob, &251)
            .is_err());
        client.transfer_from(&spender, &alice, &bob, &250);
        assert_eq!(client.allowance(&alice, &spender), 0);
        assert_eq!(client.balance(&bob), 250);
        assert_eq!(client.decimals(), 7);
        assert_eq!(client.symbol(), soroban_sdk::String::from_str(&env, "EVIL"));
    }

    #[test]
    fn event_assertions_filter_by_contract_and_topic() {
        let env = setup_test_env();
        let holder = Address::generate(&env);
        let other = Address::generate(&env);
        let token_id = create_mock_token(&env, &holder, 100);
        // Stellar asset mint/transfer publish `mint`/`transfer` topics.
        token::Client::new(&env, &token_id).transfer(&holder, &other, &40);
        EventAssertions::assert_event(&env, &token_id, "transfer");
        EventAssertions::assert_event_count(&env, &token_id, "transfer", 1);
        EventAssertions::assert_no_event(&env, &token_id, "burn");
        EventAssertions::assert_no_event(&env, &other, "transfer");
        assert!(EventAssertions::count_all(&env, &token_id) >= 2);
        assert!(EventAssertions::last_data(&env, &token_id, "transfer").is_some());
    }
}
