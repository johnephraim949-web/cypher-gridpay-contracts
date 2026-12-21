use super::*;
use soroban_sdk::testutils::Address as _;
use test_utils::ProtocolFixture;

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
    next_payment_id: u64,
}

impl Setup {
    /// Pool funded with `pool`, per-claim cap `cap_claim`, per-merchant cap
    /// `cap_merchant`. The merchant holds 150 of its own (below the 200
    /// refund amount, so ordinary processing is insolvent and only the
    /// guarantee can pay).
    fn new(pool: i128, cap_claim: i128, cap_merchant: i128) -> Self {
        let mut fixture = ProtocolFixture::with_funding(10_000);
        let admin = fixture.admin.clone();
        let contract_id = fixture.deploy_refund(|env| {
            let contract_id = env.register(RefundContract, ());
            RefundContractClient::new(env, &contract_id).initialize(&admin);
            contract_id
        });
        fixture.mint(&fixture.usdc.clone(), &fixture.admin.clone(), 1_000);
        fixture.mint(&fixture.usdc.clone(), &fixture.merchant.clone(), 150);
        let setup = Self {
            fixture,
            contract_id,
            next_payment_id: 1,
        };
        setup.client().set_buyer_protection_config(
            &setup.fixture.admin,
            &BuyerProtectionConfig {
                enabled: true,
                max_payout_per_claim: cap_claim,
                max_payout_per_merchant: cap_merchant,
                fee_allocation_bps: 0,
            },
        );
        if pool > 0 {
            setup
                .client()
                .fund_buyer_protection_pool(&setup.fixture.admin, &setup.fixture.usdc, &pool);
        }
        setup
    }

    fn client(&self) -> RefundContractClient<'_> {
        RefundContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    /// An approved, arbitration-awarded 200 refund for `customer` against
    /// `merchant`, ready to claim from the pool.
    fn approved_claim(&mut self, merchant: &Address, customer: &Address) -> u64 {
        let payment_id = self.next_payment_id;
        self.next_payment_id += 1;
        let client = self.client();
        let id = client.request_refund(
            merchant,
            &payment_id,
            customer,
            &200,
            &200,
            &self.fixture.usdc,
            &String::from_str(&self.fixture.env, "adjudicated refund"),
            &RefundReasonCode::Other,
            &0,
        );
        client.approve_refund(&self.fixture.admin, &id);
        let env = &self.fixture.env;
        env.as_contract(&self.contract_id, || {
            RefundContract::mark_arbitration_award(env, id)
        });
        id
    }
}

#[test]
fn guarantee_caps_exposure_blocks_double_payment_and_repayment_restores_eligibility() {
    let mut setup = Setup::new(500, 100, 150);
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();

    let mut ids = [0; 3];
    for id in ids.iter_mut() {
        *id = setup.approved_claim(&merchant, &customer);
    }
    assert_eq!(
        client.try_process_refund(&admin, &ids[0]),
        Err(Ok(Error::Ext(ExtError::RefundInsolvent)))
    );
    assert_eq!(client.claim_buyer_protection_payout(&customer, &ids[0]), 100);
    assert_eq!(
        client.get_refund(&ids[0]).status,
        RefundStatus::ProcessedViaGuarantee
    );
    assert!(client
        .try_admin_override_policy(
            &admin,
            &ids[0],
            &RefundStatus::Approved,
            &200,
            &String::from_str(&setup.fixture.env, "retry"),
        )
        .is_err());
    assert!(client.try_process_refund(&admin, &ids[0]).is_err());
    assert!(client.try_claim_buyer_protection_payout(&customer, &ids[0]).is_err());
    assert_eq!(client.claim_buyer_protection_payout(&admin, &ids[1]), 50);
    assert!(client.try_claim_buyer_protection_payout(&customer, &ids[2]).is_err());
    assert!(!client.is_merchant_eligible(&merchant));
    client.repay_merchant_protection_debt(&merchant, &setup.fixture.usdc, &50);
    assert!(!client.is_merchant_eligible(&merchant));
    client.repay_merchant_protection_debt(&merchant, &setup.fixture.usdc, &100);
    assert!(client.is_merchant_eligible(&merchant));
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 500);
    assert_eq!(setup.balance(&setup.contract_id), 500);
}

#[test]
fn buyer_protection_insolvency_pays_partially_then_refuses() {
    let mut setup = Setup::new(120, 100, 1_000);
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let buyers: [Address; 3] = [
        Address::generate(&setup.fixture.env),
        Address::generate(&setup.fixture.env),
        Address::generate(&setup.fixture.env),
    ];
    let mut ids = [0; 3];
    for (index, buyer) in buyers.iter().enumerate() {
        ids[index] = setup.approved_claim(&merchant, buyer);
    }

    // Sum of approved refunds (600) far exceeds the pool (120): claims are
    // capped per claim, then partially paid, then cleanly refused. The
    // pool never goes negative and merchant funds are never touched.
    assert_eq!(client.claim_buyer_protection_payout(&buyers[0], &ids[0]), 100);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 20);
    assert_eq!(client.claim_buyer_protection_payout(&buyers[1], &ids[1]), 20);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 0);
    assert!(client.try_claim_buyer_protection_payout(&buyers[2], &ids[2]).is_err());
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 0);
    assert_eq!(setup.balance(&buyers[0]), 100);
    assert_eq!(setup.balance(&buyers[1]), 20);
    assert_eq!(setup.balance(&buyers[2]), 0);
    assert_eq!(setup.balance(&merchant), 150, "merchant escrow segregated");
    assert_eq!(setup.balance(&setup.contract_id), 0);
    assert_eq!(
        client.get_merchant_protection_debt(&merchant, &setup.fixture.usdc),
        120
    );
}

#[test]
fn buyer_protection_duplicate_and_stranger_claims_rejected() {
    let mut setup = Setup::new(500, 100, 1_000);
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();
    let stranger = Address::generate(&setup.fixture.env);
    let first = setup.approved_claim(&merchant, &customer);
    let second = setup.approved_claim(&merchant, &customer);

    assert!(client.try_claim_buyer_protection_payout(&stranger, &first).is_err());
    assert!(client.try_claim_buyer_protection_payout(&merchant, &first).is_err());
    assert_eq!(client.claim_buyer_protection_payout(&customer, &first), 100);
    // Replay of the same refund_id pays nothing twice.
    assert!(client.try_claim_buyer_protection_payout(&customer, &first).is_err());
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 400);
    assert_eq!(client.claim_buyer_protection_payout(&customer, &second), 100);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 300);
}

#[test]
fn buyer_protection_config_is_admin_only_and_validated() {
    let mut setup = Setup::new(500, 100, 1_000);
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();
    let stranger = Address::generate(&setup.fixture.env);
    let valid = BuyerProtectionConfig {
        enabled: true,
        max_payout_per_claim: 100,
        max_payout_per_merchant: 1_000,
        fee_allocation_bps: 0,
    };

    assert!(client.try_set_buyer_protection_config(&stranger, &valid).is_err());
    assert!(client.try_set_buyer_protection_config(&merchant, &valid).is_err());
    for invalid in [
        BuyerProtectionConfig {
            max_payout_per_claim: 0,
            ..valid.clone()
        },
        BuyerProtectionConfig {
            max_payout_per_merchant: -1,
            ..valid.clone()
        },
        BuyerProtectionConfig {
            fee_allocation_bps: 10_001,
            ..valid.clone()
        },
    ] {
        assert!(client.try_set_buyer_protection_config(&admin, &invalid).is_err());
    }
    assert_eq!(client.get_buyer_protection_config(), Some(valid.clone()));

    // A disabled pool refuses claims until re-enabled.
    let id = setup.approved_claim(&merchant, &customer);
    client.set_buyer_protection_config(
        &admin,
        &BuyerProtectionConfig {
            enabled: false,
            ..valid.clone()
        },
    );
    assert!(client.try_claim_buyer_protection_payout(&customer, &id).is_err());
    client.set_buyer_protection_config(&admin, &valid);
    assert_eq!(client.claim_buyer_protection_payout(&customer, &id), 100);
}

#[test]
fn buyer_protection_replenishment_restores_payouts() {
    let mut setup = Setup::new(50, 100, 1_000);
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();
    let first = setup.approved_claim(&merchant, &customer);
    let second = setup.approved_claim(&merchant, &customer);

    assert_eq!(client.claim_buyer_protection_payout(&customer, &first), 50);
    assert!(client.try_claim_buyer_protection_payout(&customer, &second).is_err());

    // Anyone may replenish the reserve; accounting tracks it exactly.
    let funder = Address::generate(&setup.fixture.env);
    setup.fixture.mint(&setup.fixture.usdc.clone(), &funder, 100);
    assert!(client
        .try_fund_buyer_protection_pool(&funder, &setup.fixture.usdc, &0)
        .is_err());
    client.fund_buyer_protection_pool(&funder, &setup.fixture.usdc, &100);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 100);
    assert_eq!(setup.balance(&funder), 0);

    assert_eq!(client.claim_buyer_protection_payout(&customer, &second), 100);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 0);
    assert_eq!(
        client.get_merchant_protection_debt(&merchant, &setup.fixture.usdc),
        150
    );
}

#[test]
fn buyer_protection_claim_requires_approval_and_award() {
    let mut setup = Setup::new(500, 100, 1_000);
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();

    let id = client.request_refund(
        &merchant,
        &77,
        &customer,
        &200,
        &200,
        &setup.fixture.usdc,
        &String::from_str(&setup.fixture.env, "adjudicated refund"),
        &RefundReasonCode::Other,
        &0,
    );
    assert!(client.try_claim_buyer_protection_payout(&customer, &id).is_err());
    client.approve_refund(&admin, &id);
    // Approved but not arbitration-awarded: still not payable.
    assert!(client.try_claim_buyer_protection_payout(&customer, &id).is_err());
    let env = &setup.fixture.env;
    env.as_contract(&setup.contract_id, || {
        RefundContract::mark_arbitration_award(env, id)
    });
    assert_eq!(client.claim_buyer_protection_payout(&customer, &id), 100);
}

#[test]
fn buyer_protection_merchant_cap_does_not_block_other_merchants() {
    let mut setup = Setup::new(500, 100, 150);
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let other_merchant = Address::generate(&setup.fixture.env);
    let customer = setup.fixture.customer.clone();

    let first = setup.approved_claim(&merchant, &customer);
    let second = setup.approved_claim(&merchant, &customer);
    let third = setup.approved_claim(&merchant, &customer);
    assert_eq!(client.claim_buyer_protection_payout(&customer, &first), 100);
    assert_eq!(client.claim_buyer_protection_payout(&customer, &second), 50);
    assert!(client.try_claim_buyer_protection_payout(&customer, &third).is_err());

    // Exposure is tracked per merchant, so a different merchant's buyer is
    // still covered by the same pool.
    let other = setup.approved_claim(&other_merchant, &customer);
    assert_eq!(client.claim_buyer_protection_payout(&customer, &other), 100);
    assert_eq!(client.get_buyer_protection_balance(&setup.fixture.usdc), 250);
    assert_eq!(
        client.get_merchant_protection_debt(&other_merchant, &setup.fixture.usdc),
        100
    );
}
