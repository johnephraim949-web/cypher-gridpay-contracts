
//! Golden XDR snapshots for persisted storage keys and structs (Issue #570).
//!
//! Soroban `#[contracttype]` values serialize by *name*: a unit enum variant
//! is `Symbol("<variant>")`, a tuple variant is
//! `Vec[Symbol("<variant>"), args..]`, and a struct is a map keyed by field
//! name. Renaming a variant or field, changing a field type, or adding /
//! removing a field therefore changes the exact XDR bytes pinned below and
//! fails this test with the offending entry named in the diagnostic.
//!
//! If a snapshot change is intentional it is a breaking storage change: bump
//! the schema version, add a migration step, and only then regenerate the
//! golden fixture in the same change. The schema-version gate test below
//! pins the version these fixtures were generated for.

use super::*;
use soroban_sdk::{xdr::ToXdr, Bytes, BytesN, Env, String, Symbol};

fn zero_address(env: &Env) -> Address {
    Address::from_string(&String::from_str(&env, "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF"))
}

fn to_hex(bytes: &Bytes) -> std::string::String {
    let mut out = std::string::String::new();
    for byte in bytes.iter() {
        out.push_str(&std::format!("{byte:02x}"));
    }
    out
}

fn assert_golden(name: &str, actual: Bytes, expected_hex: &str) {
    let actual_hex = to_hex(&actual);
    assert_eq!(
        actual_hex, expected_hex,
        "golden XDR snapshot changed for {name}:\n  expected {expected_hex}\n  actual   {actual_hex}\n\
         If this storage change is intentional, bump the schema version, add a migration, \
         and regenerate this fixture."
    );
}

#[test]
fn test_golden_xdr_schema_version_gate() {
    assert_eq!(
        INITIAL_SCHEMA_VERSION, 1,
        "golden XDR fixtures were generated for schema version 1; \
         a schema bump requires a migration step and regenerated fixtures"
    );
}

#[test]
fn test_admin_golden_xdr_snapshots() {
    let env = Env::default();
    let zero = zero_address(&env);
    let _ = &zero;
    assert_golden("DataKey::Admin", (DataKey::Admin).to_xdr(&env), "0000000f0000000541646d696e000000");
    assert_golden("DataKey::Pauser", (DataKey::Pauser).to_xdr(&env), "0000000f000000065061757365720000");
    assert_golden("DataKey::PaymentContract", (DataKey::PaymentContract).to_xdr(&env), "0000000f0000000f5061796d656e74436f6e747261637400");
    assert_golden("DataKey::EscrowContract", (DataKey::EscrowContract).to_xdr(&env), "0000000f0000000e457363726f77436f6e74726163740000");
    assert_golden("DataKey::RefundContract", (DataKey::RefundContract).to_xdr(&env), "0000000f0000000e526566756e64436f6e74726163740000");
    assert_golden("DataKey::PendingPaymentRotation", (DataKey::PendingPaymentRotation).to_xdr(&env), "0000000f0000001650656e64696e675061796d656e74526f746174696f6e0000");
    assert_golden("DataKey::PendingEscrowRotation", (DataKey::PendingEscrowRotation).to_xdr(&env), "0000000f0000001550656e64696e67457363726f77526f746174696f6e000000");
    assert_golden("DataKey::PendingRefundRotation", (DataKey::PendingRefundRotation).to_xdr(&env), "0000000f0000001550656e64696e67526566756e64526f746174696f6e000000");
    assert_golden("DataKey::SchemaVersion", (DataKey::SchemaVersion).to_xdr(&env), "0000000f0000000d536368656d6156657273696f6e000000");
    assert_golden("DataKey::UpgradeProposal", (DataKey::UpgradeProposal(7u64)).to_xdr(&env), "0000001000000001000000020000000f0000000f5570677261646550726f706f73616c00000000050000000000000007");
    assert_golden("DataKey::UpgradeProposalCounter", (DataKey::UpgradeProposalCounter).to_xdr(&env), "0000000f000000165570677261646550726f706f73616c436f756e7465720000");
    assert_golden("DataKey::UpgradeTimelock", (DataKey::UpgradeTimelock).to_xdr(&env), "0000000f0000000f5570677261646554696d656c6f636b00");
    assert_golden("DataKey::UpgradeRequiredApprovals", (DataKey::UpgradeRequiredApprovals).to_xdr(&env), "0000000f00000018557067726164655265717569726564417070726f76616c73");
    assert_golden("DataKey::ProtocolParameters", (DataKey::ProtocolParameters).to_xdr(&env), "0000000f0000001250726f746f636f6c506172616d65746572730000");
    assert_golden("DataKey::ParameterLastUpdated", (DataKey::ParameterLastUpdated(ProtocolParameter::MaxFeeBps)).to_xdr(&env), "0000001000000001000000020000000f00000014506172616d657465724c617374557064617465640000000f000000094d6178466565427073000000");
    assert_golden("DataKey::TargetPauseState", (DataKey::TargetPauseState(ContractTarget::Payment)).to_xdr(&env), "0000001000000001000000020000000f00000010546172676574506175736553746174650000000f000000075061796d656e7400");
    assert_golden("DataKey::DeprecatedContracts", (DataKey::DeprecatedContracts(ContractTarget::Payment)).to_xdr(&env), "0000001000000001000000020000000f0000001344657072656361746564436f6e747261637473000000000f000000075061796d656e7400");
    assert_golden("DataKey::TreasuryAllocation", (DataKey::TreasuryAllocation).to_xdr(&env), "0000000f000000125472656173757279416c6c6f636174696f6e0000");
    assert_golden("DataKey::TreasuryRecipients", (DataKey::TreasuryRecipients).to_xdr(&env), "0000000f000000125472656173757279526563697069656e74730000");
    assert_golden("DataKey::EscapeState", (DataKey::EscapeState).to_xdr(&env), "0000000f0000000b457363617065537461746500");
    assert_golden("DataKey::ReentrancyLock", (DataKey::ReentrancyLock).to_xdr(&env), "0000000f0000000e5265656e7472616e63794c6f636b0000");
    assert_golden("ContractTarget::Payment", (ContractTarget::Payment).to_xdr(&env), "0000000f000000075061796d656e7400");
    assert_golden("ContractTarget::Escrow", (ContractTarget::Escrow).to_xdr(&env), "0000000f00000006457363726f770000");
    assert_golden("ContractTarget::Refund", (ContractTarget::Refund).to_xdr(&env), "0000000f00000006526566756e640000");
    assert_golden("ProtocolParameter::MaxFeeBps", (ProtocolParameter::MaxFeeBps).to_xdr(&env), "0000000f000000094d6178466565427073000000");
    assert_golden("ProtocolParameter::MinFinalityDelaySecs", (ProtocolParameter::MinFinalityDelaySecs).to_xdr(&env), "0000000f000000144d696e46696e616c69747944656c617953656373");
    assert_golden("ProtocolParameter::MaxSlippageBps", (ProtocolParameter::MaxSlippageBps).to_xdr(&env), "0000000f0000000e4d6178536c6970706167654270730000");
    assert_golden("ProtocolParameter::MinEscrowHoldSecs", (ProtocolParameter::MinEscrowHoldSecs).to_xdr(&env), "0000000f000000114d696e457363726f77486f6c6453656373000000");
    assert_golden("ProtocolParameters", (ProtocolParameters { max_fee_bps: 100, min_finality_delay_secs: 3600, max_slippage_bps: 100, min_escrow_hold_secs: 86400 }).to_xdr(&env), "0000001100000001000000040000000f0000000b6d61785f6665655f6270730000000003000000640000000f000000106d61785f736c6970706167655f62707300000003000000640000000f000000146d696e5f657363726f775f686f6c645f736563730000000500000000000151800000000f000000176d696e5f66696e616c6974795f64656c61795f7365637300000000050000000000000e10");
    assert_golden("TargetPauseState", (TargetPauseState { target: ContractTarget::Payment, paused: true, reason: String::from_str(&env, "r"), paused_at: 7, paused_by: zero.clone(), cascaded_from: None }).to_xdr(&env), "0000001100000001000000060000000f0000000d63617363616465645f66726f6d000000000000010000000f00000006706175736564000000000000000000010000000f000000097061757365645f61740000000000000500000000000000070000000f000000097061757365645f627900000000000012000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f00000006726561736f6e00000000000e00000001720000000000000f0000000674617267657400000000000f000000075061796d656e7400");
    assert_golden("PendingRotation", (PendingRotation { new_address: zero.clone(), proposed_by: zero.clone(), proposed_at: 7 }).to_xdr(&env), "0000001100000001000000030000000f0000000b6e65775f616464726573730000000012000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f0000000b70726f706f7365645f6174000000000500000000000000070000000f0000000b70726f706f7365645f6279000000001200000000000000000000000000000000000000000000000000000000000000000000000000000000");
    assert_golden("EscapeState::Normal", (EscapeState::Normal).to_xdr(&env), "0000000f000000064e6f726d616c0000");
    assert_golden("EscapeState::Paused", (EscapeState::Paused(7)).to_xdr(&env), "0000001000000001000000020000000f000000065061757365640000000000050000000000000007");
    assert_golden("EscapeState::EscapeActive", (EscapeState::EscapeActive(9)).to_xdr(&env), "0000001000000001000000020000000f0000000c457363617065416374697665000000050000000000000009");
    assert_golden("EscapeClaim", (EscapeClaim { claimant: zero.clone(), contract_id: zero.clone(), amount: 42, claimed_at_ledger: 9 }).to_xdr(&env), "0000001100000001000000040000000f00000006616d6f756e7400000000000a0000000000000000000000000000002a0000000f00000008636c61696d616e7400000012000000000000000000000000000000000000000000000000000000000000000000000000000000000000000f00000011636c61696d65645f61745f6c65646765720000000000000500000000000000090000000f0000000b636f6e74726163745f6964000000001200000000000000000000000000000000000000000000000000000000000000000000000000000000");
    assert_golden("TreasuryAllocationConfig", (TreasuryAllocationConfig { insurance_pool_bps: 2500, arbitrator_incentive_bps: 2500, protocol_treasury_bps: 2500, operations_bps: 2500 }).to_xdr(&env), "0000001100000001000000040000000f0000001861726269747261746f725f696e63656e746976655f62707300000003000009c40000000f00000012696e737572616e63655f706f6f6c5f627073000000000003000009c40000000f0000000e6f7065726174696f6e735f627073000000000003000009c40000000f0000001570726f746f636f6c5f74726561737572795f62707300000000000003000009c4");
}
