use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};
use soroban_sdk::xdr::ToXdr;
use test_utils::{LedgerClock, ProtocolFixture};

struct Setup {
    fixture: ProtocolFixture,
    contract_id: Address,
    carrier: Address,
    next_payment_id: u64,
}

impl Setup {
    fn new() -> Self {
        let mut fixture = ProtocolFixture::with_funding(10_000);
        LedgerClock::set_timestamp(&fixture.env, 100);
        let admin = fixture.admin.clone();
        let contract_id = fixture.deploy_refund(|env| {
            let contract_id = env.register(RefundContract, ());
            RefundContractClient::new(env, &contract_id).initialize(&admin);
            contract_id
        });
        // The contract pays processed refunds from its own balance.
        fixture.mint(&fixture.usdc.clone(), &contract_id, 10_000);
        let carrier = Address::generate(&fixture.env);
        Self {
            fixture,
            contract_id,
            carrier,
            next_payment_id: 1,
        }
    }

    fn client(&self) -> RefundContractClient<'_> {
        RefundContractClient::new(&self.fixture.env, &self.contract_id)
    }

    fn balance(&self, who: &Address) -> i128 {
        token::Client::new(&self.fixture.env, &self.fixture.usdc).balance(who)
    }

    /// A 50 refund in `Requested` status.
    fn request(&mut self, reason: RefundReasonCode) -> u64 {
        let payment_id = self.next_payment_id;
        self.next_payment_id += 1;
        self.client().request_refund(
            &self.fixture.merchant,
            &payment_id,
            &self.fixture.customer,
            &50,
            &50,
            &self.fixture.usdc,
            &String::from_str(&self.fixture.env, "return"),
            &reason,
            &0,
        )
    }

    /// A defect refund approved with an RMA return window of `window` secs.
    fn rma_refund(&mut self, window: u64) -> u64 {
        let id = self.request(RefundReasonCode::ProductDefect);
        self.client()
            .approve_refund_with_rma(&self.fixture.merchant, &id, &self.carrier, &window);
        id
    }
}

/// The attestation hash the contract verifies:
/// `sha256(xdr(refund_id) || xdr(carrier) || xdr(tracking_commitment))`.
fn bound_attestation(
    env: &Env,
    refund_id: u64,
    carrier: &Address,
    tracking: &BytesN<32>,
) -> BytesN<32> {
    let mut preimage = refund_id.to_xdr(env);
    preimage.append(&carrier.clone().to_xdr(env));
    preimage.append(&tracking.clone().to_xdr(env));
    env.crypto().sha256(&preimage).to_bytes()
}

#[test]
fn rma_requires_delivery_and_expiry_releases_quota() {
    let mut setup = Setup::new();
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();
    let carrier = setup.carrier.clone();
    client.set_merchant_refund_quota(&admin, &merchant, &300, &1000);

    for (index, verifier) in [&merchant, &carrier].into_iter().enumerate() {
        let id = setup.rma_refund(20);
        let commitment = BytesN::from_array(&setup.fixture.env, &[1 + index as u8; 32]);
        let attestation = bound_attestation(&setup.fixture.env, id, &carrier, &commitment);
        assert_eq!(
            client.try_process_refund(&admin, &id),
            Err(Ok(Error::Ext(ExtError::RmaDeliveryPending)))
        );
        client.submit_rma_tracking(&customer, &id, &commitment);
        assert!(client.try_expire_unreturned_rma(&merchant, &id).is_err());
        assert!(client
            .try_confirm_rma_delivery(&customer, &id, &attestation)
            .is_err());
        client.confirm_rma_delivery(verifier, &id, &attestation);
        client.process_refund(&admin, &id);
    }
    // Customer started with the fixture funding and received both refunds.
    assert_eq!(setup.balance(&customer), 10_100);

    let id = setup.request(RefundReasonCode::CustomerRequest);
    client.approve_refund_with_rma(&merchant, &id, &carrier, &20);
    assert_eq!(client.get_merchant_refund_quota(&merchant).unwrap().used, 150);
    setup.fixture.env.ledger().set_timestamp(121);
    client.expire_unreturned_rma(&merchant, &id);
    assert_eq!(client.get_merchant_refund_quota(&merchant).unwrap().used, 100);
}

#[test]
fn rma_unregistered_carrier_attestation_rejected() {
    let mut setup = Setup::new();
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let customer = setup.fixture.customer.clone();
    let carrier = setup.carrier.clone();
    let impostor = Address::generate(&setup.fixture.env);
    let id = setup.rma_refund(20);
    let commitment = BytesN::from_array(&setup.fixture.env, &[3; 32]);
    client.submit_rma_tracking(&customer, &id, &commitment);

    // Even a correctly bound hash does not help an unregistered verifier.
    let attestation = bound_attestation(&setup.fixture.env, id, &carrier, &commitment);
    assert!(client
        .try_confirm_rma_delivery(&impostor, &id, &attestation)
        .is_err());
    assert!(client.try_process_refund(&admin, &id).is_err());
    assert!(!client.get_refund_rma(&id).unwrap().delivered);

    client.confirm_rma_delivery(&carrier, &id, &attestation);
    assert!(client.get_refund_rma(&id).unwrap().delivered);
    client.process_refund(&admin, &id);
    assert_eq!(setup.balance(&customer), 10_050);
}

#[test]
fn rma_attestation_bound_to_refund_carrier_and_tracking() {
    let mut setup = Setup::new();
    let client = setup.client();
    let customer = setup.fixture.customer.clone();
    let carrier = setup.carrier.clone();
    let other_carrier = Address::generate(&setup.fixture.env);
    let first = setup.rma_refund(20);
    let second = setup.rma_refund(20);
    let commitment = BytesN::from_array(&setup.fixture.env, &[4; 32]);
    let other_commitment = BytesN::from_array(&setup.fixture.env, &[5; 32]);
    client.submit_rma_tracking(&customer, &first, &commitment);

    // Hash minted for the other refund, for another carrier, or over a
    // different parcel: none of them verify for this refund.
    for forged in [
        bound_attestation(&setup.fixture.env, second, &carrier, &commitment),
        bound_attestation(&setup.fixture.env, first, &other_carrier, &commitment),
        bound_attestation(&setup.fixture.env, first, &carrier, &other_commitment),
        BytesN::from_array(&setup.fixture.env, &[9; 32]),
    ] {
        assert!(client
            .try_confirm_rma_delivery(&carrier, &first, &forged)
            .is_err());
    }
    assert!(!client.get_refund_rma(&first).unwrap().delivered);

    let attestation = bound_attestation(&setup.fixture.env, first, &carrier, &commitment);
    client.confirm_rma_delivery(&carrier, &first, &attestation);
    // Delivery cannot be confirmed twice.
    assert!(client
        .try_confirm_rma_delivery(&carrier, &first, &attestation)
        .is_err());
}

#[test]
fn rma_tracking_commitment_cannot_replay_across_refunds() {
    let mut setup = Setup::new();
    let client = setup.client();
    let customer = setup.fixture.customer.clone();
    let first = setup.rma_refund(20);
    let second = setup.rma_refund(20);
    let commitment = BytesN::from_array(&setup.fixture.env, &[6; 32]);

    client.submit_rma_tracking(&customer, &first, &commitment);
    // The same parcel tracking cannot satisfy a second refund...
    assert!(client.try_submit_rma_tracking(&customer, &second, &commitment).is_err());
    // ...and resubmitting it on the same refund is also rejected.
    assert!(client.try_submit_rma_tracking(&customer, &first, &commitment).is_err());
    // A fresh commitment for the second refund works.
    let fresh = BytesN::from_array(&setup.fixture.env, &[7; 32]);
    client.submit_rma_tracking(&customer, &second, &fresh);
    assert_eq!(
        client.get_refund_rma(&second).unwrap().tracking_commitment,
        Some(fresh)
    );
}

#[test]
fn rma_expired_window_rejects_tracking_and_delivery() {
    let mut setup = Setup::new();
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let merchant = setup.fixture.merchant.clone();
    let customer = setup.fixture.customer.clone();
    let carrier = setup.carrier.clone();

    let late_tracking = setup.rma_refund(20);
    let late_delivery = setup.rma_refund(20);
    let commitment = BytesN::from_array(&setup.fixture.env, &[8; 32]);
    client.submit_rma_tracking(&customer, &late_delivery, &commitment);
    let attestation = bound_attestation(&setup.fixture.env, late_delivery, &carrier, &commitment);

    // Deadline is 120; at 121 both submission and confirmation are closed.
    LedgerClock::set_timestamp(&setup.fixture.env, 121);
    let fresh = BytesN::from_array(&setup.fixture.env, &[10; 32]);
    assert!(client
        .try_submit_rma_tracking(&customer, &late_tracking, &fresh)
        .is_err());
    assert!(client
        .try_confirm_rma_delivery(&carrier, &late_delivery, &attestation)
        .is_err());
    assert!(client.try_process_refund(&admin, &late_delivery).is_err());

    client.expire_unreturned_rma(&merchant, &late_tracking);
    client.expire_unreturned_rma(&merchant, &late_delivery);
    assert_eq!(
        client.get_refund(&late_tracking).status,
        RefundStatus::PermanentlyDenied
    );
    assert_eq!(setup.balance(&customer), 10_000, "no payout after expiry");
}

#[test]
fn rma_only_customer_submits_tracking() {
    let mut setup = Setup::new();
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let carrier = setup.carrier.clone();
    let stranger = Address::generate(&setup.fixture.env);
    let id = setup.rma_refund(20);
    let commitment = BytesN::from_array(&setup.fixture.env, &[11; 32]);

    for impostor in [&merchant, &carrier, &stranger] {
        assert!(client
            .try_submit_rma_tracking(impostor, &id, &commitment)
            .is_err());
    }
    assert_eq!(client.get_refund_rma(&id).unwrap().tracking_commitment, None);
    client.submit_rma_tracking(&setup.fixture.customer.clone(), &id, &commitment);
}

#[test]
fn rma_non_physical_refund_needs_no_delivery() {
    let mut setup = Setup::new();
    let client = setup.client();
    let admin = setup.fixture.admin.clone();
    let customer = setup.fixture.customer.clone();

    // `Other` is not RMA-eligible and processes without any attestation.
    let id = setup.request(RefundReasonCode::Other);
    assert!(client
        .try_approve_refund_with_rma(&setup.fixture.merchant, &id, &setup.carrier, &20)
        .is_err());
    client.approve_refund(&admin, &id);
    assert!(client.get_refund_rma(&id).is_none());
    client.process_refund(&admin, &id);
    assert_eq!(setup.balance(&customer), 10_050);
}

#[test]
fn rma_approval_validation() {
    let mut setup = Setup::new();
    let client = setup.client();
    let merchant = setup.fixture.merchant.clone();
    let carrier = setup.carrier.clone();
    let stranger = Address::generate(&setup.fixture.env);
    let id = setup.request(RefundReasonCode::ProductDefect);

    // Only the refund's merchant may attach an RMA, with a non-zero window.
    assert!(client.try_approve_refund_with_rma(&stranger, &id, &carrier, &20).is_err());
    assert!(client.try_approve_refund_with_rma(&merchant, &id, &carrier, &0).is_err());
    client.approve_refund_with_rma(&merchant, &id, &carrier, &20);
    // Already approved: a second RMA approval is rejected.
    assert!(client.try_approve_refund_with_rma(&merchant, &id, &carrier, &20).is_err());
    let rma = client.get_refund_rma(&id).unwrap();
    assert_eq!(rma.carrier_oracle, carrier);
    assert_eq!(rma.return_deadline, 120);
    assert!(!rma.delivered);
}
