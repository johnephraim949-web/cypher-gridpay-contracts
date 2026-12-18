use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use test_utils::{LedgerClock, ProtocolFixture};

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
}

impl Setup {
    fn new() -> Self {
        let mut fixture = ProtocolFixture::with_funding(10_000);
        LedgerClock::set_timestamp(&fixture.env, 100);
        let admin = fixture.admin.clone();
        let contract_id = fixture.deploy_escrow(|env| {
            let contract_id = env.register(EscrowContract, ());
            EscrowContractClient::new(env, &contract_id).initialize(&admin);
            contract_id
        });
        Self {
            fixture,
            contract_id,
        }
    }

    fn contract(&self) -> EscrowContractClient<'_> {
        EscrowContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn create(&self, total: i128, period_seconds: u64, cap: i128, rollover: bool) -> u64 {
        self.contract().create_retainer_escrow(
            &self.fixture.customer,
            &self.fixture.merchant,
            &self.fixture.usdc,
            &total,
            &period_seconds,
            &cap,
            &rollover,
        )
    }

    fn digest(&self) -> BytesN<32> {
        BytesN::from_array(&self.fixture.env, &[1; 32])
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    /// Every token minted to the customer is still accounted for across the
    /// customer, the vendor, and the escrow contract.
    fn assert_conservation(&self) {
        let total = self.balance(&self.fixture.customer)
            + self.balance(&self.fixture.merchant)
            + self.balance(&self.contract_id);
        assert_eq!(total, 10_000);
    }
}

#[test]
fn retainer_caps_rollover_and_notice() {
    for rollover in [false, true] {
        let setup = Setup::new();
        let contract = setup.contract();
        let client = &setup.fixture.customer;
        let vendor = &setup.fixture.merchant;
        let digest = setup.digest();
        let id = setup.create(300, 10, 100, rollover);
        contract.draw_retainer_funds(vendor, &id, &40, &digest);
        assert!(contract.try_draw_retainer_funds(vendor, &id, &61, &digest).is_err());
        setup.fixture.env.ledger().set_timestamp(110);
        let next_draw = if rollover { 160 } else { 100 };
        contract.draw_retainer_funds(vendor, &id, &next_draw, &digest);
        assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
        contract.terminate_retainer_escrow(client, &id, &10);
        assert!(contract.try_withdraw_retainer_balance(client, &id).is_err());
        setup.fixture.env.ledger().set_timestamp(120);
        assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
        assert_eq!(
            contract.withdraw_retainer_balance(client, &id),
            260 - next_draw
        );
        assert!(contract.try_withdraw_retainer_balance(client, &id).is_err());
        assert_eq!(setup.balance(vendor), 40 + next_draw);
        assert_eq!(setup.balance(&setup.contract_id), 0);
        setup.assert_conservation();
    }
}

#[test]
fn retainer_boundary_timestamps() {
    let setup = Setup::new();
    let contract = setup.contract();
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);

    // Period 0 is [100, 110): the cap is exhausted until exactly 110.
    contract.draw_retainer_funds(vendor, &id, &100, &digest);
    LedgerClock::set_timestamp(&setup.fixture.env, 109);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 110);
    contract.draw_retainer_funds(vendor, &id, &100, &digest);
    LedgerClock::set_timestamp(&setup.fixture.env, 111);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 119);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 120);
    contract.draw_retainer_funds(vendor, &id, &100, &digest);

    let escrow = contract.get_retainer_escrow(&id);
    assert_eq!(escrow.total_drawn, 300);
    assert_eq!(setup.balance(vendor), 300);
    assert_eq!(setup.balance(&setup.contract_id), 0);
    setup.assert_conservation();
}

#[test]
fn retainer_skipped_periods_do_not_accumulate_without_rollover() {
    let setup = Setup::new();
    let contract = setup.contract();
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);

    // Idle through periods 0-2; period 3 still only allows one cap.
    LedgerClock::set_timestamp(&setup.fixture.env, 135);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &101, &digest).is_err());
    contract.draw_retainer_funds(vendor, &id, &100, &digest);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    assert_eq!(setup.balance(&setup.contract_id), 200);
    setup.assert_conservation();
}

#[test]
fn retainer_skipped_periods_accumulate_with_rollover() {
    let setup = Setup::new();
    let contract = setup.contract();
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, true);

    // Four periods of cap (400) clamp to the 300 actually funded.
    LedgerClock::set_timestamp(&setup.fixture.env, 135);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &301, &digest).is_err());
    contract.draw_retainer_funds(vendor, &id, &300, &digest);
    assert_eq!(setup.balance(vendor), 300);
    assert_eq!(setup.balance(&setup.contract_id), 0);
    setup.assert_conservation();
}

#[test]
fn retainer_draw_exceeding_cap_or_remaining_balance_rejected() {
    let setup = Setup::new();
    let contract = setup.contract();
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(150, 10, 100, true);

    assert!(contract.try_draw_retainer_funds(vendor, &id, &101, &digest).is_err());
    LedgerClock::advance_secs(&setup.fixture.env, 10);
    // Rollover now allows 200 of cap, but only 150 was ever funded.
    assert!(contract.try_draw_retainer_funds(vendor, &id, &151, &digest).is_err());
    contract.draw_retainer_funds(vendor, &id, &150, &digest);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    setup.assert_conservation();
}

#[test]
fn retainer_invalid_terms_rejected() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let asset = &setup.fixture.usdc;
    let digest = setup.digest();

    // Zero-duration period, zero cap, zero funding, cap above funding.
    for (total, period, cap) in [(300, 0, 100), (300, 10, 0), (0, 10, 100), (300, 10, 301)] {
        assert!(contract
            .try_create_retainer_escrow(client, vendor, asset, &total, &period, &cap, &false)
            .is_err());
    }
    assert_eq!(setup.balance(&setup.contract_id), 0);

    let id = setup.create(300, 10, 100, false);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &0, &digest).is_err());
    assert!(contract.try_draw_retainer_funds(vendor, &id, &-1, &digest).is_err());
    assert_eq!(contract.get_retainer_escrow(&id).total_drawn, 0);
    setup.assert_conservation();
}

#[test]
fn retainer_unauthorized_parties_rejected() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let stranger = Address::generate(&setup.fixture.env);
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);

    assert!(contract.try_draw_retainer_funds(&stranger, &id, &1, &digest).is_err());
    assert!(contract.try_draw_retainer_funds(client, &id, &1, &digest).is_err());
    assert!(contract.try_terminate_retainer_escrow(&stranger, &id, &0).is_err());
    assert!(contract.try_terminate_retainer_escrow(vendor, &id, &0).is_err());

    contract.terminate_retainer_escrow(client, &id, &0);
    assert!(contract.try_withdraw_retainer_balance(&stranger, &id).is_err());
    assert!(contract.try_withdraw_retainer_balance(vendor, &id).is_err());
    assert_eq!(contract.withdraw_retainer_balance(client, &id), 300);
    setup.assert_conservation();
}

#[test]
fn retainer_pause_blocks_create_and_draw() {
    let setup = Setup::new();
    let contract = setup.contract();
    let admin = &setup.fixture.admin;
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);
    contract.draw_retainer_funds(vendor, &id, &40, &digest);

    contract.pause_contract(admin, &String::from_str(&setup.fixture.env, "incident"));
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    assert!(contract
        .try_create_retainer_escrow(
            &setup.fixture.customer,
            vendor,
            &setup.fixture.usdc,
            &300,
            &10,
            &100,
            &false,
        )
        .is_err());
    assert_eq!(setup.balance(vendor), 40);
    assert_eq!(setup.balance(&setup.contract_id), 260);

    contract.unpause_contract(admin);
    contract.draw_retainer_funds(vendor, &id, &60, &digest);
    assert_eq!(setup.balance(vendor), 100);
    setup.assert_conservation();
}

#[test]
fn retainer_multiple_retainers_are_independent() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let first = setup.create(200, 10, 100, false);
    let second = setup.create(300, 10, 50, false);
    assert_ne!(first, second);

    contract.draw_retainer_funds(vendor, &first, &100, &digest);
    assert!(contract.try_draw_retainer_funds(vendor, &second, &51, &digest).is_err());
    contract.draw_retainer_funds(vendor, &second, &50, &digest);
    // Terminating one retainer does not disturb the other.
    contract.terminate_retainer_escrow(client, &first, &0);
    assert_eq!(contract.withdraw_retainer_balance(client, &first), 100);
    LedgerClock::set_timestamp(&setup.fixture.env, 110);
    contract.draw_retainer_funds(vendor, &second, &50, &digest);
    assert_eq!(contract.get_retainer_escrow(&second).total_drawn, 100);
    assert_eq!(setup.balance(&setup.contract_id), 200);
    setup.assert_conservation();
}

#[test]
fn retainer_new_retainer_after_termination_starts_fresh() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let first = setup.create(200, 10, 100, false);
    contract.draw_retainer_funds(vendor, &first, &100, &digest);
    contract.terminate_retainer_escrow(client, &first, &0);
    assert_eq!(contract.withdraw_retainer_balance(client, &first), 100);

    let second = setup.create(200, 10, 100, false);
    assert_ne!(first, second);
    // The fresh retainer has its own period cap, unaffected by the old one.
    contract.draw_retainer_funds(vendor, &second, &100, &digest);
    assert_eq!(setup.balance(vendor), 200);
    setup.assert_conservation();
}

#[test]
fn retainer_early_cancellation_returns_exact_unspent() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);
    contract.draw_retainer_funds(vendor, &id, &40, &digest);

    contract.terminate_retainer_escrow(client, &id, &0);
    let refunded = contract.withdraw_retainer_balance(client, &id);
    assert_eq!(refunded, 260);
    assert_eq!(
        contract.get_retainer_escrow(&id).total_drawn + refunded,
        300,
        "drawn + refunded must equal funded"
    );
    assert!(contract.try_withdraw_retainer_balance(client, &id).is_err());
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    assert!(contract.try_terminate_retainer_escrow(client, &id, &0).is_err());
    setup.assert_conservation();
}

#[test]
fn retainer_cancellation_notice_window() {
    let setup = Setup::new();
    let contract = setup.contract();
    let client = &setup.fixture.customer;
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);

    contract.terminate_retainer_escrow(client, &id, &10);
    LedgerClock::set_timestamp(&setup.fixture.env, 109);
    // Draws are still allowed inside the notice window; withdrawal is not.
    contract.draw_retainer_funds(vendor, &id, &50, &digest);
    assert!(contract.try_withdraw_retainer_balance(client, &id).is_err());
    LedgerClock::set_timestamp(&setup.fixture.env, 110);
    assert!(contract.try_draw_retainer_funds(vendor, &id, &1, &digest).is_err());
    assert_eq!(contract.withdraw_retainer_balance(client, &id), 250);
    setup.assert_conservation();
}

#[test]
fn retainer_partial_draws_conserve_balance_every_period() {
    let setup = Setup::new();
    let contract = setup.contract();
    let vendor = &setup.fixture.merchant;
    let digest = setup.digest();
    let id = setup.create(300, 10, 100, false);

    for (timestamp, amount) in [(100, 25), (105, 25), (110, 90), (125, 10), (140, 100)] {
        LedgerClock::set_timestamp(&setup.fixture.env, timestamp);
        let before = setup.balance(&setup.contract_id);
        contract.draw_retainer_funds(vendor, &id, &amount, &digest);
        assert_eq!(setup.balance(&setup.contract_id), before - amount);
        setup.assert_conservation();
    }
    assert_eq!(contract.get_retainer_escrow(&id).total_drawn, 250);
    assert_eq!(setup.balance(vendor), 250);
}

#[test]
fn retainer_unknown_id_rejected() {
    let setup = Setup::new();
    let contract = setup.contract();
    let digest = setup.digest();
    assert!(contract.try_get_retainer_escrow(&999).is_err());
    assert!(contract
        .try_draw_retainer_funds(&setup.fixture.merchant, &999, &1, &digest)
        .is_err());
    assert!(contract
        .try_terminate_retainer_escrow(&setup.fixture.customer, &999, &0)
        .is_err());
    assert!(contract
        .try_withdraw_retainer_balance(&setup.fixture.customer, &999)
        .is_err());
    setup.assert_conservation();
}
