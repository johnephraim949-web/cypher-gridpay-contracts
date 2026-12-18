#![cfg(test)]

// Issue #50: verify that opening a dispute publishes a `DisputeOpened`
// lifecycle event with the expected metadata for off-chain indexers.

use crate::*;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    token, Address, Env, IntoVal as _, Map, Symbol, TryFromVal as _, Val,
};

fn setup(
    env: &Env,
) -> (
    Address,
    EscrowContractClient<'static>,
    Address,
    Address,
    Address,
    Address,
) {
    env.mock_all_auths();
    let contract_id = env.register(EscrowContract, ());
    let client = EscrowContractClient::new(env, &contract_id);
    let admin = Address::generate(env);
    client.initialize(&admin);
    let customer = Address::generate(env);
    let merchant = Address::generate(env);
    let token = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    let token_admin = token::StellarAssetClient::new(env, &token);
    token_admin.mint(&customer, &1_000_000);
    (contract_id, client, admin, customer, merchant, token)
}

fn create_escrow(
    client: &EscrowContractClient,
    customer: &Address,
    merchant: &Address,
    token: &Address,
) -> u64 {
    client.create_escrow(
        customer, merchant, &1000_i128, token, &5000_u64, &0_u64, &0_u64, &false,
    )
}

#[test]
fn test_dispute_escrow_emits_dispute_opened_event() {
    let env = Env::default();
    let (contract_id, client, _admin, customer, merchant, token) = setup(&env);

    let escrow_id = create_escrow(&client, &customer, &merchant, &token);
    client.dispute_escrow(&customer, &escrow_id);

    // The first topic of a `#[contractevent]` is the snake_case event name
    // and the data payload is a map keyed by field name.
    let name = Symbol::new(&env, "dispute_opened");
    let all = env.events().all();
    let mut found = None;
    for i in 0..all.len() {
        let (source, topics, data) = all.get(i).unwrap();
        if source == contract_id
            && Symbol::try_from_val(&env, &topics.first().unwrap()).unwrap() == name
        {
            found = Some(data);
        }
    }
    let data = found.expect("expected a DisputeOpened event to be published");
    let payload = Map::<Val, Val>::try_from_val(&env, &data).unwrap();
    assert_eq!(payload.len(), 4, "DisputeOpened payload field count");
    let field = |key: &str| -> Val {
        payload
            .get(Symbol::new(&env, key).into_val(&env))
            .unwrap_or_else(|| panic!("DisputeOpened payload has no {} field", key))
    };
    assert_eq!(u64::try_from_val(&env, &field("escrow_id")).unwrap(), escrow_id);
    assert_eq!(
        Address::try_from_val(&env, &field("initiator")).unwrap(),
        customer
    );
    assert_eq!(i128::try_from_val(&env, &field("amount")).unwrap(), 1000);
    assert_eq!(
        u64::try_from_val(&env, &field("opened_at")).unwrap(),
        env.ledger().timestamp()
    );

    let escrow = client.get_escrow(&escrow_id);
    assert_eq!(escrow.status, EscrowStatus::Disputed);
}
