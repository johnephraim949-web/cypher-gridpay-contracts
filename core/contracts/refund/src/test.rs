#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::Address as _, testutils::Events, testutils::Ledger, Address, Env, String,
};

#[test]
fn test_request_refund_with_valid_data() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Customer requested refund");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    assert_eq!(refund_id, 1u64);
}

#[test]
fn test_refund_id_increments_correctly() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant1 = Address::generate(&env);
    let merchant2 = Address::generate(&env);
    let customer1 = Address::generate(&env);
    let customer2 = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id1 = 1u64;
    let payment_id2 = 2u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    let refund_id1 = client.request_refund(
        &merchant1,
        &payment_id1,
        &customer1,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund_id2 = client.request_refund(
        &merchant2,
        &payment_id2,
        &customer2,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    assert_eq!(refund_id1, 1u64);
    assert_eq!(refund_id2, 2u64);
}

#[test]
fn test_get_refund_by_id() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    let refund = client.get_refund(&refund_id);

    assert_eq!(refund.id, refund_id);
    assert_eq!(refund.payment_id, payment_id);
    assert_eq!(refund.merchant, merchant);
    assert_eq!(refund.customer, customer);
    assert_eq!(refund.amount, amount);
    assert_eq!(refund.original_payment_amount, amount);
    assert_eq!(refund.token, token);
    assert_eq!(refund.status, RefundStatus::Requested);
    assert_eq!(refund.reason, reason);
}

#[test]
fn test_request_multiple_refunds_and_retrieve_each() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant1 = Address::generate(&env);
    let merchant2 = Address::generate(&env);
    let merchant3 = Address::generate(&env);
    let customer1 = Address::generate(&env);
    let customer2 = Address::generate(&env);
    let customer3 = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id1 = 1u64;
    let payment_id2 = 2u64;
    let payment_id3 = 3u64;
    let amount1 = 1000i128;
    let amount2 = 2000i128;
    let amount3 = 3000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    let refund_id1 = client.request_refund(
        &merchant1,
        &payment_id1,
        &customer1,
        &amount1,
        &amount1,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund_id2 = client.request_refund(
        &merchant2,
        &payment_id2,
        &customer2,
        &amount2,
        &amount2,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund_id3 = client.request_refund(
        &merchant3,
        &payment_id3,
        &customer3,
        &amount3,
        &amount3,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund1 = client.get_refund(&refund_id1);
    let refund2 = client.get_refund(&refund_id2);
    let refund3 = client.get_refund(&refund_id3);

    assert_eq!(refund1.id, refund_id1);
    assert_eq!(refund1.amount, amount1);
    assert_eq!(refund1.payment_id, payment_id1);

    assert_eq!(refund2.id, refund_id2);
    assert_eq!(refund2.amount, amount2);
    assert_eq!(refund2.payment_id, payment_id2);

    assert_eq!(refund3.id, refund_id3);
    assert_eq!(refund3.amount, amount3);
    assert_eq!(refund3.payment_id, payment_id3);
}

#[test]
#[should_panic]
fn test_request_refund_with_zero_amount_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 0i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
#[should_panic]
fn test_request_refund_with_negative_amount_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = -100i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
#[should_panic]
fn test_request_refund_with_invalid_payment_id_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 0u64; // Invalid payment_id
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
#[should_panic]
fn test_get_nonexistent_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let nonexistent_refund_id = 999u64;
    client.get_refund(&nonexistent_refund_id);
}

#[test]
fn test_refund_requested_event_is_emitted() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    let _refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    // Check that the event was emitted
    let events = env.events().all();
    assert_eq!(events.len(), 1);

    let _event_data = events.get(0).unwrap();
    // Verify event structure (the actual event data structure may vary)
    // The event should contain the RefundRequested data
}

#[test]
fn test_refund_stored_with_requested_status() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::Requested);
}

#[test]
fn test_request_refund_without_reason() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, ""); // Empty reason

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.reason, String::from_str(&env, ""));
    assert_eq!(refund.status, RefundStatus::Requested);
}

#[test]
fn test_request_refund_with_reason() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Customer not satisfied with product quality");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.reason, reason);
    assert_eq!(refund.status, RefundStatus::Requested);
}

// Test approve_refund functionality
#[test]
fn test_approve_requested_refund_successfully() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.approve_refund(&admin, &refund_id);

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::Approved);
}

#[test]
fn test_reject_requested_refund_successfully() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);

    // Rejection first enters the appeal window (PendingAppeal); it only
    // finalizes to Rejected once the window closes via finalize_denial.
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::PendingAppeal);
}

#[test]
#[should_panic]
fn test_approve_nonexistent_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let nonexistent_refund_id = 999u64;

    env.mock_all_auths();
    client.approve_refund(&admin, &nonexistent_refund_id);
}

#[test]
#[should_panic]
fn test_reject_nonexistent_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let rejection_reason = String::from_str(&env, "Test reason");
    let nonexistent_refund_id = 999u64;

    env.mock_all_auths();
    client.reject_refund(&admin, &nonexistent_refund_id, &rejection_reason);
}

#[test]
#[should_panic]
fn test_approve_already_approved_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.approve_refund(&admin, &refund_id);
    client.approve_refund(&admin, &refund_id);
}

#[test]
#[should_panic]
fn test_reject_already_rejected_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);
    client.reject_refund(&admin, &refund_id, &rejection_reason);
}

#[test]
#[should_panic]
fn test_approve_rejected_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);
    client.approve_refund(&admin, &refund_id);
}

#[test]
#[should_panic]
fn test_reject_approved_refund_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.approve_refund(&admin, &refund_id);
    client.reject_refund(&admin, &refund_id, &rejection_reason);
}

#[test]
fn test_refund_approved_event_is_emitted() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.approve_refund(&admin, &refund_id);

    let events = env.events().all();
    assert!(events.len() > 0);
}

#[test]
fn test_refund_rejected_event_is_emitted() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);

    let events = env.events().all();
    assert!(events.len() > 0);
}

#[test]
fn test_approve_correct_refund_among_multiple() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");

    env.mock_all_auths();

    let refund_id1 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let refund_id2 = client.request_refund(
        &merchant,
        &(payment_id + 1),
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let refund_id3 = client.request_refund(
        &merchant,
        &(payment_id + 2),
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    client.approve_refund(&admin, &refund_id2);

    let refund1 = client.get_refund(&refund_id1);
    let refund2 = client.get_refund(&refund_id2);
    let refund3 = client.get_refund(&refund_id3);

    assert_eq!(refund1.status, RefundStatus::Requested);
    assert_eq!(refund2.status, RefundStatus::Approved);
    assert_eq!(refund3.status, RefundStatus::Requested);
}

#[test]
fn test_reject_refund_with_empty_reason() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);

    // Rejection first enters the appeal window (PendingAppeal); it only
    // finalizes to Rejected once the window closes via finalize_denial.
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::PendingAppeal);
}

#[test]
fn test_reject_refund_with_detailed_reason() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 1u64;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Test reason");
    let rejection_reason = String::from_str(&env, "Insufficient evidence provided by merchant");

    env.mock_all_auths();

    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );

    client.reject_refund(&admin, &refund_id, &rejection_reason);

    // Rejection first enters the appeal window (PendingAppeal); it only
    // finalizes to Rejected once the window closes via finalize_denial.
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::PendingAppeal);
}

#[test]
fn test_request_partial_refund_half_payment() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let original_payment_amount = 2000i128;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Partial refund");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.amount, amount);
    assert_eq!(refund.original_payment_amount, original_payment_amount);
    assert_eq!(refund.status, RefundStatus::Requested);
}

#[test]
fn test_multiple_partial_refunds_for_same_payment() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 7u64;
    let original_payment_amount = 1500i128;
    let reason = String::from_str(&env, "Partial refund");

    env.mock_all_auths();
    let refund_id1 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &700i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.approve_refund(&admin, &refund_id1);
    client.process_refund(&admin, &refund_id1);

    let refund_id2 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &800i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let refund2 = client.get_refund(&refund_id2);
    assert_eq!(refund2.status, RefundStatus::Requested);

    let total_refunded = client.get_total_refunded_amount(&payment_id);
    assert_eq!(total_refunded, 700i128);
}

#[test]
#[should_panic]
fn test_request_refund_exceeding_original_payment_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 1u64;
    let original_payment_amount = 1000i128;
    let amount = 1500i128;
    let reason = String::from_str(&env, "Too much");

    env.mock_all_auths();
    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
#[should_panic]
fn test_cumulative_refunds_exceeding_payment_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 42u64;
    let original_payment_amount = 1000i128;
    let reason = String::from_str(&env, "Partial refund");

    env.mock_all_auths();
    let refund_id1 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &700i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.approve_refund(&admin, &refund_id1);
    client.process_refund(&admin, &refund_id1);

    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &400i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
fn test_status_queries_and_counts() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 10u64;
    let amount = 500i128;
    let reason = String::from_str(&env, "Test");

    env.mock_all_auths();
    let r1 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r2 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r3 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Requested),
        3u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Approved),
        0u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Rejected),
        0u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Processed),
        0u64
    );

    client.approve_refund(&admin, &r1);
    client.reject_refund(&admin, &r2, &String::from_str(&env, "No"));
    client.approve_refund(&admin, &r3);
    client.process_refund(&admin, &r3);

    // Rejection first enters the appeal window (PendingAppeal); advance past
    // it and finalize so r2 reaches the terminal Rejected status.
    let r2_refund = client.get_refund(&r2);
    env.ledger()
        .set_timestamp(r2_refund.appeal_deadline.unwrap());
    client.finalize_denial(&r2);

    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Requested),
        0u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Approved),
        1u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Rejected),
        1u64
    );
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Processed),
        1u64
    );

    let requested = client.get_refunds_by_status(&RefundStatus::Requested, &10u64, &0u64);
    assert_eq!(requested.len(), 0);

    let approved = client.get_refunds_by_status(&RefundStatus::Approved, &10u64, &0u64);
    assert_eq!(approved.len(), 1);
    assert_eq!(approved.get(0).unwrap().id, r1);

    let rejected = client.get_refunds_by_status(&RefundStatus::Rejected, &10u64, &0u64);
    assert_eq!(rejected.len(), 1);
    assert_eq!(rejected.get(0).unwrap().id, r2);

    let processed = client.get_refunds_by_status(&RefundStatus::Processed, &10u64, &0u64);
    assert_eq!(processed.len(), 1);
    assert_eq!(processed.get(0).unwrap().id, r3);
}

#[test]
fn test_pagination_for_status_queries() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 20u64;
    let amount = 100i128;
    let reason = String::from_str(&env, "Pagination");

    env.mock_all_auths();
    client.set_fraud_config(
        &admin,
        &FraudConfig {
            max_refund_rate_bps: 10000,
            min_transactions_for_check: 100,
            enabled: false,
        },
    );
    let r1 = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r2 = client.request_refund(
        &merchant,
        &(payment_id + 1),
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r3 = client.request_refund(
        &merchant,
        &(payment_id + 2),
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r4 = client.request_refund(
        &merchant,
        &(payment_id + 3),
        &customer,
        &amount,
        &amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let page = client.get_refunds_by_status(&RefundStatus::Requested, &2u64, &1u64);
    assert_eq!(page.len(), 2);
    assert_eq!(page.get(0).unwrap().id, r2);
    assert_eq!(page.get(1).unwrap().id, r3);

    let page2 = client.get_refunds_by_status(&RefundStatus::Requested, &2u64, &3u64);
    assert_eq!(page2.len(), 1);
    assert_eq!(page2.get(0).unwrap().id, r4);

    let _ = r1; // keep r1 used to ensure order matches insertion in test
}

#[test]
fn test_request_refund_persists_each_reason_code() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let reason = String::from_str(&env, "coded reason");

    let reason_codes = [
        RefundReasonCode::ProductDefect,
        RefundReasonCode::NonDelivery,
        RefundReasonCode::DuplicateCharge,
        RefundReasonCode::Unauthorized,
        RefundReasonCode::CustomerRequest,
        RefundReasonCode::Other,
    ];

    env.mock_all_auths();
    client.set_fraud_config(
        &admin,
        &FraudConfig {
            max_refund_rate_bps: 10000,
            min_transactions_for_check: 100,
            enabled: false,
        },
    );
    for (idx, code) in reason_codes.iter().enumerate() {
        let payment_id = idx as u64 + 1;
        let refund_id = client.request_refund(
            &merchant,
            &payment_id,
            &customer,
            &100i128,
            &100i128,
            &token,
            &reason,
            &code.clone(),
            &0_u64,
        );
        let stored = client.get_refund(&refund_id);
        assert_eq!(stored.reason_code, code.clone());
    }
}

#[test]
fn test_reason_code_analytics_sorted_by_frequency() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let reason = String::from_str(&env, "analytics");

    env.mock_all_auths();
    client.set_fraud_config(
        &admin,
        &FraudConfig {
            max_refund_rate_bps: 10000,
            min_transactions_for_check: 100,
            enabled: false,
        },
    );
    client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );
    client.request_refund(
        &merchant,
        &2u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );
    client.request_refund(
        &merchant,
        &3u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );
    client.request_refund(
        &merchant,
        &4u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::CustomerRequest,
        &0_u64,
    );
    client.request_refund(
        &merchant,
        &5u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::CustomerRequest,
        &0_u64,
    );
    client.request_refund(
        &merchant,
        &6u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::DuplicateCharge,
        &0_u64,
    );

    let analytics = client.get_reason_code_analytics(&0u64, &u64::MAX);
    assert_eq!(analytics.len(), 6);

    assert_eq!(
        analytics.get(0).unwrap(),
        (RefundReasonCode::ProductDefect, 3u64),
    );
    assert_eq!(
        analytics.get(1).unwrap(),
        (RefundReasonCode::CustomerRequest, 2u64),
    );
    assert_eq!(
        analytics.get(2).unwrap(),
        (RefundReasonCode::DuplicateCharge, 1u64),
    );
    assert_eq!(
        analytics.get(3).unwrap(),
        (RefundReasonCode::NonDelivery, 0u64),
    );
    assert_eq!(
        analytics.get(4).unwrap(),
        (RefundReasonCode::Unauthorized, 0u64),
    );
    assert_eq!(analytics.get(5).unwrap(), (RefundReasonCode::Other, 0u64));
}

#[test]
fn test_reason_code_analytics_cache_invalidated_on_process_within_window() {
    // Issue #382: a cached window's analytics must reflect refunds processed
    // inside that window, but a cached window can otherwise be served without
    // rescanning the whole refund history.
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let reason = String::from_str(&env, "cache-test");

    env.mock_all_auths();
    client.set_fraud_config(
        &admin,
        &FraudConfig {
            max_refund_rate_bps: 10000,
            min_transactions_for_check: 100,
            enabled: false,
        },
    );

    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );

    // Populate the cache for the full window before this refund is processed.
    let analytics = client.get_reason_code_analytics(&0u64, &u64::MAX);
    assert_eq!(
        analytics.get(0).unwrap(),
        (RefundReasonCode::ProductDefect, 1u64)
    );

    client.approve_refund(&admin, &refund_id);
    client.process_refund(&admin, &refund_id);

    let refund_id2 = client.request_refund(
        &merchant,
        &2u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );
    client.approve_refund(&admin, &refund_id2);
    client.process_refund(&admin, &refund_id2);

    // The cache entry covering this refund's requested_at must have been
    // invalidated by processing, so the recount reflects both refunds.
    let analytics_after = client.get_reason_code_analytics(&0u64, &u64::MAX);
    assert_eq!(
        analytics_after.get(0).unwrap(),
        (RefundReasonCode::ProductDefect, 2u64),
    );
}

#[test]
fn test_get_refunds_by_reason_code_with_pagination() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let reason = String::from_str(&env, "pagination");

    env.mock_all_auths();
    client.set_fraud_config(
        &admin,
        &FraudConfig {
            max_refund_rate_bps: 10000,
            min_transactions_for_check: 100,
            enabled: false,
        },
    );
    let r1 = client.request_refund(
        &merchant,
        &11u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::NonDelivery,
        &0_u64,
    );
    let _r2 = client.request_refund(
        &merchant,
        &12u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    let r3 = client.request_refund(
        &merchant,
        &13u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::NonDelivery,
        &0_u64,
    );
    let _r4 = client.request_refund(
        &merchant,
        &14u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::ProductDefect,
        &0_u64,
    );
    let r5 = client.request_refund(
        &merchant,
        &15u64,
        &customer,
        &100i128,
        &100i128,
        &token,
        &reason,
        &RefundReasonCode::NonDelivery,
        &0_u64,
    );

    let page = client.get_refunds_by_reason_code(&RefundReasonCode::NonDelivery, &2u64, &1u64);
    assert_eq!(page.len(), 2);
    assert_eq!(page.get(0).unwrap().id, r3);
    assert_eq!(page.get(1).unwrap().id, r5);

    let out_of_range =
        client.get_refunds_by_reason_code(&RefundReasonCode::NonDelivery, &2u64, &3u64);
    assert_eq!(out_of_range.len(), 0);

    let zero_limit =
        client.get_refunds_by_reason_code(&RefundReasonCode::NonDelivery, &0u64, &0u64);
    assert_eq!(zero_limit.len(), 0);

    let first = client.get_refunds_by_reason_code(&RefundReasonCode::NonDelivery, &1u64, &0u64);
    assert_eq!(first.len(), 1);
    assert_eq!(first.get(0).unwrap().id, r1);
}

#[test]
#[should_panic]
fn test_refund_for_zero_amount_payment_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 30u64;
    let original_payment_amount = 0i128;
    let amount = 100i128;
    let reason = String::from_str(&env, "Zero payment");

    env.mock_all_auths();
    client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
}

#[test]
fn test_full_refund_is_allowed() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let payment_id = 55u64;
    let original_payment_amount = 1000i128;
    let amount = 1000i128;
    let reason = String::from_str(&env, "Full refund");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &amount,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.amount, amount);
    assert_eq!(refund.original_payment_amount, original_payment_amount);
}

#[test]
fn test_status_query_with_no_refunds() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let refunds = client.get_refunds_by_status(&RefundStatus::Approved, &10u64, &0u64);
    assert_eq!(refunds.len(), 0);
    assert_eq!(
        client.get_refund_count_by_status(&RefundStatus::Approved),
        0u64
    );
}

#[test]
fn test_can_refund_payment_helper() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 77u64;
    let original_payment_amount = 1000i128;
    let reason = String::from_str(&env, "Helper");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &400i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.approve_refund(&admin, &refund_id);
    client.process_refund(&admin, &refund_id);

    let allowed = client.can_refund_payment(&payment_id, &500i128, &original_payment_amount);
    assert!(allowed);
}

#[test]
#[should_panic]
fn test_can_refund_payment_helper_rejects_overflow() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let admin = Address::generate(&env);
    let payment_id = 78u64;
    let original_payment_amount = 1000i128;
    let reason = String::from_str(&env, "Helper");

    env.mock_all_auths();
    let refund_id = client.request_refund(
        &merchant,
        &payment_id,
        &customer,
        &900i128,
        &original_payment_amount,
        &token,
        &reason,
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.approve_refund(&admin, &refund_id);
    client.process_refund(&admin, &refund_id);

    client.can_refund_payment(&payment_id, &200i128, &original_payment_amount);
}

#[test]
fn test_arbitration_quorum() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();

    // setup admin, arbitrators, rejected refund
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &arb3);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let _token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    // only 2 votes < quorum 3
    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb2, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));

    assert!(client.try_close_arbitration_case(&case_id).is_err()); // fails quorum
}

#[test]
fn test_arbitration_deadline_enforcement() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &arb3);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let _token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    env.ledger().set_timestamp(8 * 86400);

    assert!(client
        .try_cast_arbitration_vote(&arb2, &case_id, &true, &BytesN::from_array(&env, &[0; 32]))
        .is_err());
}

#[test]
fn test_arbitration_success_fee_distribution() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();

    // setup admin, arbitrators, rejected refund
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &arb3);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let customer_bal = token_client.balance(&customer);
    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb2, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb3, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));

    client.close_arbitration_case(&case_id);

    let arbitration_case = client.get_arbitration_case(&case_id);
    assert_eq!(arbitration_case.status, ArbitrationStatus::Decided);

    let customer_bal = token_client.balance(&customer);

    let arb1_bal = token_client.balance(&arb1);
    assert_eq!(arb1_bal, 100);
    let arb2_bal = token_client.balance(&arb2);
    assert_eq!(arb2_bal, 100);
    let arb3_bal = token_client.balance(&arb3);
    assert_eq!(arb3_bal, 100);
}

#[test]
fn test_arbitration_arbitrator_cannot_vote() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();

    // setup admin, arbitrators, rejected refund
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    let customer = Address::generate(&env);

    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &customer);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let customer_bal = token_client.balance(&customer);

    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb2, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    assert!(client
        .try_cast_arbitration_vote(
            &customer,
            &case_id,
            &true,
            &BytesN::from_array(&env, &[0; 32])
        )
        .is_err());
}

#[test]
fn test_arbitration_outcome_execution_approved() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();

    // setup admin, arbitrators, rejected refund
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &arb3);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let customer_bal = token_client.balance(&customer);

    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb2, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb3, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));

    client.close_arbitration_case(&case_id);

    let arbitration_case = client.get_arbitration_case(&case_id);
    assert_eq!(arbitration_case.status, ArbitrationStatus::Decided);

    let customer_bal = token_client.balance(&customer);

    let arb1_bal = token_client.balance(&arb1);
    assert_eq!(arb1_bal, 100);
    let arb2_bal = token_client.balance(&arb2);
    assert_eq!(arb2_bal, 100);
    let arb3_bal = token_client.balance(&arb3);
    assert_eq!(arb3_bal, 100);

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.id, refund_id);
    assert_eq!(refund.merchant, merchant);
    assert_eq!(refund.customer, customer);
    assert_eq!(refund.amount, 1000i128);
    assert_eq!(refund.original_payment_amount, 1000i128);
    assert_eq!(refund.token, token);
    assert_eq!(refund.status, RefundStatus::Approved);
}

#[test]
fn test_arbitration_outcome_execution_rejected() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();

    // setup admin, arbitrators, rejected refund
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let arb1 = Address::generate(&env);
    let arb2 = Address::generate(&env);
    let arb3 = Address::generate(&env);
    client.register_arbitrator(&admin, &arb1);
    client.register_arbitrator(&admin, &arb2);
    client.register_arbitrator(&admin, &arb3);

    // create rejected refund (simplified via direct request + reject)
    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);
    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "reason"),
        &RefundReasonCode::Other,
        &0_u64,
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Pool Token
    let token_admin = Address::generate(&env);
    let contract_address = env.register_stellar_asset_contract_v2(token_admin.clone());
    let token_address = contract_address.address();
    let token_client = token::Client::new(&env, &token_address);
    let admin_client = token::StellarAssetClient::new(&env, &token_address);

    admin_client.mint(&customer, &1000_i128);

    let customer_bal = token_client.balance(&customer);

    let case_id = client.escalate_to_arbitration(&customer, &refund_id, &token_address, &300i128);

    client.cast_arbitration_vote(&arb1, &case_id, &true, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb2, &case_id, &false, &BytesN::from_array(&env, &[0; 32]));
    client.cast_arbitration_vote(&arb3, &case_id, &false, &BytesN::from_array(&env, &[0; 32]));

    client.close_arbitration_case(&case_id);

    let arbitration_case = client.get_arbitration_case(&case_id);
    assert_eq!(arbitration_case.status, ArbitrationStatus::Decided);

    let customer_bal = token_client.balance(&customer);

    let arb1_bal = token_client.balance(&arb1);
    assert_eq!(arb1_bal, 0);
    let arb2_bal = token_client.balance(&arb2);
    assert_eq!(arb2_bal, 150);
    let arb3_bal = token_client.balance(&arb3);
    assert_eq!(arb3_bal, 150);

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.id, refund_id);
    assert_eq!(refund.merchant, merchant);
    assert_eq!(refund.customer, customer);
    assert_eq!(refund.amount, 1000i128);
    assert_eq!(refund.original_payment_amount, 1000i128);
    assert_eq!(refund.token, token);
    assert_eq!(refund.status, RefundStatus::Rejected);
}

#[test]
fn test_file_and_resolve_appeal_upheld_processes_refund() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);

    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);

    let refund_id = client.request_refund(
        &merchant,
        &1u64,
        &customer,
        &1000i128,
        &1000i128,
        &token,
        &String::from_str(&env, "original"),
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    let appeal_id = client.file_appeal(&customer, &refund_id, &String::from_str(&env, "challenge"));
    let appeal = client.get_appeal(&appeal_id);
    assert_eq!(appeal.resolved, false);

    client.resolve_appeal(&admin, &appeal_id, &true);

    let resolved = client.get_appeal(&appeal_id);
    assert_eq!(resolved.resolved, true);
    assert_eq!(resolved.outcome, Some(true));

    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::Processed);
}

#[test]
#[should_panic]
fn test_file_appeal_after_window_expires_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);

    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);

    let refund_id = client.request_refund(
        &merchant,
        &2u64,
        &customer,
        &500i128,
        &500i128,
        &token,
        &String::from_str(&env, "request"),
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    // Default appeal window is 7 days (604800s); there is no admin setter
    // for it, so advance just past that default rather than an assumed
    // 72-hour window.
    env.ledger().set_timestamp(1_000 + 604800 + 1);
    client.file_appeal(
        &customer,
        &refund_id,
        &String::from_str(&env, "late challenge"),
    );
}

#[test]
#[should_panic]
fn test_file_duplicate_appeal_should_fail() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);

    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);

    let refund_id = client.request_refund(
        &merchant,
        &3u64,
        &customer,
        &250i128,
        &250i128,
        &token,
        &String::from_str(&env, "request"),
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    client.file_appeal(&customer, &refund_id, &String::from_str(&env, "first"));
    client.file_appeal(&customer, &refund_id, &String::from_str(&env, "second"));
}

#[test]
fn test_resolve_appeal_rejected_keeps_refund_rejected() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);

    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);

    let admin = Address::generate(&env);
    client.initialize(&admin);

    let merchant = Address::generate(&env);
    let customer = Address::generate(&env);
    let token = Address::generate(&env);

    let refund_id = client.request_refund(
        &merchant,
        &4u64,
        &customer,
        &300i128,
        &300i128,
        &token,
        &String::from_str(&env, "request"),
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );
    client.reject_refund(&admin, &refund_id, &String::from_str(&env, "rejected"));

    let appeal_id = client.file_appeal(&customer, &refund_id, &String::from_str(&env, "challenge"));
    client.resolve_appeal(&admin, &appeal_id, &false);

    // Issue #64: an appeal that upholds the merchant's denial moves the
    // refund to the distinct terminal `PermanentlyDenied` state, not the
    // pre-appeal `Rejected` state.
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::PermanentlyDenied);

    let resolved = client.get_appeal(&appeal_id);
    assert_eq!(resolved.resolved, true);
    assert_eq!(resolved.outcome, Some(false));
}

fn denied_refund(env: &Env, client: &RefundContractClient, admin: &Address) -> (u64, Address) {
    let merchant = Address::generate(env);
    let customer = Address::generate(env);
    let token = Address::generate(env);
    let refund_id = client.request_refund(
        &merchant,
        &3u64,
        &customer,
        &500i128,
        &500i128,
        &token,
        &String::from_str(env, "request"),
        &RefundReasonCode::Other,
        &env.ledger().timestamp(),
    );
    client.reject_refund(admin, &refund_id, &String::from_str(env, "denied"));
    (refund_id, customer)
}

#[test]
fn test_denied_at_recorded_and_appeal_allowed_within_window() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let (refund_id, customer) = denied_refund(&env, &client, &admin);
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.rejected_at, Some(1_000)); // denied_at
    assert_eq!(refund.appeal_deadline, Some(1_000 + 604_800));

    // Filing exactly at denied_at + APPEAL_WINDOW is still allowed.
    env.ledger().set_timestamp(1_000 + 604_800);
    client.file_appeal(&customer, &refund_id, &String::from_str(&env, "on time"));
}

#[test]
fn test_appeal_rejected_after_window_even_once_denial_finalized() {
    let env = Env::default();
    let contract_id = env.register(RefundContract, ());
    let client = RefundContractClient::new(&env, &contract_id);
    env.mock_all_auths();
    env.ledger().set_timestamp(1_000);
    let admin = Address::generate(&env);
    client.initialize(&admin);

    let (refund_id, customer) = denied_refund(&env, &client, &admin);

    // Denial is finalized once the window closes...
    env.ledger().set_timestamp(1_000 + 604_800);
    client.finalize_denial(&refund_id);
    let refund = client.get_refund(&refund_id);
    assert_eq!(refund.status, RefundStatus::Rejected);
    assert_eq!(refund.rejected_at, Some(1_000)); // original denial time kept

    // ...and finalizing must not reopen the window: an appeal after
    // denied_at + APPEAL_WINDOW is rejected (previously it was accepted for
    // another 7 days after finalize_denial).
    env.ledger().set_timestamp(1_000 + 604_800 + 1);
    assert_eq!(
        client.try_file_appeal(&customer, &refund_id, &String::from_str(&env, "late")),
        Err(Ok(Error::Core(CoreError::AppealWindowExpired)))
    );
    env.ledger().set_timestamp(1_000 + 2 * 604_800);
    assert_eq!(
        client.try_file_appeal(&customer, &refund_id, &String::from_str(&env, "late")),
        Err(Ok(Error::Core(CoreError::AppealWindowExpired)))
    );
}

// ── Hash-chained evidence transcript ─────────────────────────────────────────

mod evidence_chain {
    use super::*;
    use soroban_sdk::xdr::ToXdr;
    use soroban_sdk::{token, Bytes, BytesN};

    struct Case {
        env: Env,
        client: RefundContractClient<'static>,
        admin: Address,
        merchant: Address,
        customer: Address,
        refund_id: u64,
    }

    fn case() -> Case {
        let env = Env::default();
        env.mock_all_auths();
        env.ledger().set_timestamp(1_000_000);
        let client = RefundContractClient::new(&env, &env.register(RefundContract, ()));
        let admin = Address::generate(&env);
        client.initialize(&admin);
        let merchant = Address::generate(&env);
        let customer = Address::generate(&env);
        let refund_id = client.request_refund(
            &merchant,
            &1u64,
            &customer,
            &1000i128,
            &1000i128,
            &Address::generate(&env),
            &String::from_str(&env, "reason"),
            &RefundReasonCode::Other,
            &0_u64,
        );
        Case { env, client, admin, merchant, customer, refund_id }
    }

    fn h(env: &Env, b: u8) -> BytesN<32> {
        BytesN::from_array(env, &[b; 32])
    }

    impl Case {
        fn submit(&self, who: &Address, stage: EvidenceStage, b: u8) {
            self.client
                .submit_refund_evidence(who, &self.refund_id, &stage, &h(&self.env, b));
        }

        fn try_submit(&self, who: &Address, stage: EvidenceStage) -> Option<Error> {
            match self
                .client
                .try_submit_refund_evidence(who, &self.refund_id, &stage, &h(&self.env, 9))
            {
                Ok(_) => None,
                Err(Ok(e)) => Some(e),
                Err(Err(_)) => panic!("undecodable error"),
            }
        }

        fn advance(&self, secs: u64) {
            self.env.ledger().set_timestamp(self.env.ledger().timestamp() + secs);
        }

        fn deadline(&self) -> u64 {
            self.client.get_rebuttal_deadline(&self.refund_id).unwrap()
        }
    }

    #[test]
    fn transcript_is_ordered_and_hash_chained() {
        let c = case();
        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        c.advance(60);
        c.submit(&c.merchant, EvidenceStage::MerchantRebuttal, 2);
        c.advance(60);
        c.submit(&c.customer, EvidenceStage::CustomerSurrebuttal, 3);

        let items = c.client.get_all_refund_evidence(&c.refund_id);
        assert_eq!(items.len(), 3);
        assert_eq!(items.get(0).unwrap().stage, EvidenceStage::InitialClaim);
        assert_eq!(items.get(1).unwrap().stage, EvidenceStage::MerchantRebuttal);
        assert_eq!(items.get(2).unwrap().stage, EvidenceStage::CustomerSurrebuttal);

        // The first link starts from zero and matches the documented preimage.
        let first = items.get(0).unwrap();
        assert_eq!(first.prev_chain_hash, h(&c.env, 0));
        let mut pre = Bytes::from(h(&c.env, 0));
        pre.append(&c.customer.clone().to_xdr(&c.env));
        pre.append(&(EvidenceStage::InitialClaim as u32).to_xdr(&c.env));
        pre.append(&Bytes::from(h(&c.env, 1)));
        pre.append(&first.submitted_at.to_xdr(&c.env));
        assert_eq!(first.chain_hash, c.env.crypto().sha256(&pre).to_bytes());

        // Each item links to its predecessor; the head is the last link.
        for i in 1..items.len() {
            assert_eq!(
                items.get(i).unwrap().prev_chain_hash,
                items.get(i - 1).unwrap().chain_hash
            );
        }
        assert_eq!(
            c.client.get_evidence_chain_head(&c.refund_id),
            items.get(2).unwrap().chain_hash
        );
        assert!(c.client.verify_evidence_chain(&c.refund_id));
        // The latest-per-party lookup still works.
        assert_eq!(
            c.client
                .get_refund_evidence(&c.refund_id, &c.customer)
                .unwrap()
                .stage,
            EvidenceStage::CustomerSurrebuttal
        );
    }

    #[test]
    fn tampering_with_a_stored_item_breaks_verification() {
        let c = case();
        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        c.submit(&c.merchant, EvidenceStage::MerchantRebuttal, 2);
        let contract = c.client.address.clone();
        c.env.as_contract(&contract, || {
            let key = EvidenceKey::EvidenceIndex(c.refund_id, 0);
            let mut item: RefundEvidence = c.env.storage().instance().get(&key).unwrap();
            item.content_hash = h(&c.env, 7);
            c.env.storage().instance().set(&key, &item);
        });
        assert!(!c.client.verify_evidence_chain(&c.refund_id));
    }

    #[test]
    fn stages_must_follow_turn_order_and_party() {
        let c = case();
        let ooo = Some(Error::Ext(ExtError::EvidenceOutOfOrder));
        // Nothing before the customer's claim.
        assert_eq!(c.try_submit(&c.merchant, EvidenceStage::MerchantRebuttal), ooo);
        assert_eq!(c.try_submit(&c.customer, EvidenceStage::CustomerSurrebuttal), ooo);
        // Only the customer files a claim; outsiders are rejected outright.
        assert_eq!(c.try_submit(&c.merchant, EvidenceStage::InitialClaim), ooo);
        assert_eq!(
            c.try_submit(&Address::generate(&c.env), EvidenceStage::InitialClaim),
            Some(Error::Core(CoreError::Unauthorized))
        );

        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        // No surrebuttal until the merchant has rebutted; only the merchant rebuts.
        assert_eq!(c.try_submit(&c.customer, EvidenceStage::CustomerSurrebuttal), ooo);
        assert_eq!(c.try_submit(&c.customer, EvidenceStage::MerchantRebuttal), ooo);
        c.submit(&c.merchant, EvidenceStage::MerchantRebuttal, 2);
        assert_eq!(c.try_submit(&c.customer, EvidenceStage::CustomerSurrebuttal), None);
    }

    #[test]
    fn customer_evidence_in_the_final_tenth_extends_the_window() {
        let c = case();
        c.client.set_evidence_config(
            &c.admin,
            &EvidenceConfig { rebuttal_window_secs: 1_000, rebuttal_extension_secs: 500 },
        );
        let t0 = c.env.ledger().timestamp();
        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        assert_eq!(c.deadline(), t0 + 1_000);

        // Before the final 10%: no extension.
        c.advance(899);
        c.submit(&c.customer, EvidenceStage::InitialClaim, 2);
        assert_eq!(c.deadline(), t0 + 1_000);

        // The merchant submitting late does not extend its own window.
        c.advance(51);
        c.submit(&c.merchant, EvidenceStage::MerchantRebuttal, 3);
        assert_eq!(c.deadline(), t0 + 1_000);

        // A customer snipe in the final stretch pushes the deadline back.
        c.submit(&c.customer, EvidenceStage::CustomerSurrebuttal, 4);
        assert_eq!(c.deadline(), t0 + 1_500);

        // After the (extended) deadline nothing more is accepted.
        c.env.ledger().set_timestamp(t0 + 1_501);
        assert_eq!(
            c.try_submit(&c.merchant, EvidenceStage::MerchantRebuttal),
            Some(Error::Ext(ExtError::EvidenceWindowClosed))
        );
    }

    #[test]
    fn transcript_is_capped_at_twelve_items() {
        let c = case();
        c.submit(&c.customer, EvidenceStage::InitialClaim, 0);
        for i in 1..MAX_EVIDENCE_ITEMS {
            let (who, stage) = if i % 2 == 1 {
                (&c.merchant, EvidenceStage::MerchantRebuttal)
            } else {
                (&c.customer, EvidenceStage::CustomerSurrebuttal)
            };
            c.submit(who, stage, i as u8);
        }
        assert_eq!(
            c.client.get_all_refund_evidence(&c.refund_id).len() as u64,
            MAX_EVIDENCE_ITEMS
        );
        assert_eq!(
            c.try_submit(&c.merchant, EvidenceStage::MerchantRebuttal),
            Some(Error::Ext(ExtError::EvidenceLimitExceeded))
        );
        assert!(c.client.verify_evidence_chain(&c.refund_id));
    }

    #[test]
    fn denial_waits_for_the_rebuttal_deadline_or_a_waiver() {
        let c = case();
        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        let reason = String::from_str(&c.env, "denied");
        assert_eq!(
            c.client.try_reject_refund(&c.admin, &c.refund_id, &reason),
            Err(Ok(Error::Ext(ExtError::RebuttalWindowOpen)))
        );
        c.env.ledger().set_timestamp(c.deadline());
        c.client.reject_refund(&c.admin, &c.refund_id, &reason);

        // A merchant waiver lifts the guard immediately; only the merchant can waive.
        let w = case();
        w.submit(&w.customer, EvidenceStage::InitialClaim, 1);
        assert!(w.client.try_waive_rebuttal(&w.customer, &w.refund_id).is_err());
        w.client.waive_rebuttal(&w.merchant, &w.refund_id);
        w.client
            .reject_refund(&w.admin, &w.refund_id, &String::from_str(&w.env, "denied"));
    }

    #[test]
    fn arbitration_vote_waits_for_the_rebuttal_deadline() {
        let c = case();
        let arb = Address::generate(&c.env);
        c.client.register_arbitrator(&c.admin, &arb);
        // Escalation needs a full panel of three.
        for _ in 0..2 {
            c.client.register_arbitrator(&c.admin, &Address::generate(&c.env));
        }
        c.client
            .reject_refund(&c.admin, &c.refund_id, &String::from_str(&c.env, "denied"));

        let token = c.env.register_stellar_asset_contract_v2(c.admin.clone()).address();
        token::StellarAssetClient::new(&c.env, &token).mint(&c.customer, &1_000);
        let case_id = c.client.escalate_to_arbitration(&c.customer, &c.refund_id, &token, &300);

        // The customer's claim opens the merchant's window: no votes yet.
        c.submit(&c.customer, EvidenceStage::InitialClaim, 1);
        assert_eq!(
            c.client
                .try_cast_arbitration_vote(&arb, &case_id, &true, &h(&c.env, 0)),
            Err(Ok(Error::Ext(ExtError::RebuttalWindowOpen)))
        );
        c.client.waive_rebuttal(&c.merchant, &c.refund_id);
        c.client.cast_arbitration_vote(&arb, &case_id, &true, &h(&c.env, 0));
    }

    #[test]
    fn evidence_config_is_admin_only_and_validated() {
        let c = case();
        assert_eq!(
            c.client.get_evidence_config(),
            EvidenceConfig {
                rebuttal_window_secs: DEFAULT_REBUTTAL_WINDOW_SECS,
                rebuttal_extension_secs: DEFAULT_REBUTTAL_EXTENSION_SECS
            }
        );
        let bad = EvidenceConfig { rebuttal_window_secs: 0, rebuttal_extension_secs: 1 };
        assert!(c.client.try_set_evidence_config(&c.admin, &bad).is_err());
        let cfg = EvidenceConfig { rebuttal_window_secs: 10, ..bad };
        assert_eq!(
            c.client.try_set_evidence_config(&c.merchant, &cfg),
            Err(Ok(Error::Core(CoreError::Unauthorized)))
        );
        c.client.set_evidence_config(&c.admin, &cfg);
        assert_eq!(c.client.get_evidence_config(), cfg);
    }
}

// ── Cross-language commit-reveal test vectors ────────────────────────────────
//
// The shared fixture `docs/test-vectors/commit-reveal-vectors.json` is consumed
// by the browser (`apps/web/src/utils/commitRevealCrypto.ts`) and the Python
// helper (`examples/python/arbitrator_commit_reveal.py`). This test rebuilds
// each positive vector's commitment preimage using the contract's XDR layout
// and asserts the SHA-256 digest matches the fixture, proving the JSON stays in
// sync with the on-chain hash function.
mod commit_reveal_vectors {
    use super::*;
    use soroban_sdk::xdr::ToXdr;
    use soroban_sdk::{Bytes, BytesN};

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/test-vectors/commit-reveal-vectors.json");

    /// Minimal JSON string-field extractor: returns the value of `"key": "..."`.
    fn json_string_field(obj: &str, key: &str) -> String {
        let needle = format!("\"{}\"", key);
        let start = obj
            .find(&needle)
            .unwrap_or_else(|| panic!("missing key {} in {}", key, obj));
        let rest = &obj[start + needle.len()..];
        let colon = rest.find(':').expect("missing ':' after key");
        let after = rest[colon + 1..].trim_start();
        assert!(after.starts_with('"'), "value for {} is not a string", key);
        let body = &after[1..];
        let end = body.find('"').expect("unterminated string value");
        body[..end].to_string()
    }

    /// Minimal JSON numeric-field extractor: returns the value of `"key": 123`.
    fn json_u64_field(obj: &str, key: &str) -> u64 {
        let needle = format!("\"{}\"", key);
        let start = obj
            .find(&needle)
            .unwrap_or_else(|| panic!("missing key {} in {}", key, obj));
        let rest = &obj[start + needle.len()..];
        let colon = rest.find(':').expect("missing ':' after key");
        let after = rest[colon + 1..].trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("value for {} is not an integer", key))
    }

    fn hex_decode(hex: &str) -> Vec<u8> {
        assert!(hex.len() % 2 == 0, "hex string must have even length");
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("invalid hex"))
            .collect()
    }

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    /// Splits the `"vectors": [ ... ]` array into individual object slices.
    fn split_vector_objects(json: &str) -> Vec<String> {
        let key = "\"vectors\"";
        let key_pos = json.find(key).expect("missing 'vectors' key");
        let arr_start = json[key_pos..].find('[').expect("missing '['") + key_pos;
        let mut objects = Vec::new();
        let mut depth = 0usize;
        let mut obj_start: Option<usize> = None;
        for (offset, ch) in json[arr_start + 1..].char_indices() {
            let idx = arr_start + 1 + offset;
            match ch {
                '{' => {
                    if depth == 0 {
                        obj_start = Some(idx);
                    }
                    depth += 1;
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(start) = obj_start.take() {
                            objects.push(json[start..=idx].to_string());
                        }
                    }
                }
                ']' if depth == 0 => break,
                _ => {}
            }
        }
        objects
    }

    /// Rebuilds the canonical commitment preimage:
    ///   u64 case_id (BE) || XDR(Address) || u32 vote (BE) || u32 salt_len (BE) || salt
    fn commitment_preimage(
        env: &Env,
        case_id: u64,
        arbitrator: &Address,
        vote: bool,
        salt: &[u8],
    ) -> Bytes {
        let mut pre = Bytes::new(env);
        pre.append(&Bytes::from_slice(env, &case_id.to_be_bytes()));
        pre.append(&arbitrator.clone().to_xdr(env));
        pre.append(&Bytes::from_slice(env, &(vote as u32).to_be_bytes()));
        pre.append(&Bytes::from_slice(env, &(salt.len() as u32).to_be_bytes()));
        pre.append(&Bytes::from_slice(env, salt));
        pre
    }

    #[test]
    fn shared_vectors_match_contract_commitment_hash() {
        let env = Env::default();
        let vectors = split_vector_objects(VECTORS_JSON);
        assert!(!vectors.is_empty(), "fixture must contain at least one vector");

        let mut checked = 0usize;
        for vector in &vectors {
            // Only positive vectors carry an expected commitment.
            if !vector.contains("\"expectedCommitmentHex\"") {
                continue;
            }
            let case_id = json_u64_field(vector, "caseId");
            let arbitrator_str = json_string_field(vector, "arbitrator");
            let vote = json_string_field(vector, "vote") == "true";
            let salt_hex = json_string_field(vector, "saltHex");
            let expected = json_string_field(vector, "expectedCommitmentHex");

            let arbitrator = Address::from_str(&env, &arbitrator_str);
            let salt = hex_decode(&salt_hex);
            let preimage = commitment_preimage(&env, case_id, &arbitrator, vote, &salt);
            let digest: BytesN<32> = env.crypto().sha256(&preimage).to_bytes();
            let actual = hex_encode(&digest.to_array());

            assert_eq!(
                actual, expected,
                "commitment mismatch for case_id {} (arbitrator {})",
                case_id, arbitrator_str
            );
            checked += 1;
        }
        assert!(checked > 0, "fixture must contain at least one positive vector");
    }
}
