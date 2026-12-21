use super::*;
use soroban_sdk::testutils::{Address as _, Ledger};

fn fixture() -> (Env, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let address = env.register(EscrowContract, ());
    let contract = EscrowContractClient::new(&env, &address);
    let admin = Address::generate(&env);
    contract.initialize(&admin);
    let creator = Address::generate(&env);
    let asset = env
        .register_stellar_asset_contract_v2(Address::generate(&env))
        .address();
    env.ledger().set_timestamp(100);
    (env, address, creator, asset)
}

fn mint(env: &Env, asset: &Address, to: &Address, amount: i128) {
    token::StellarAssetClient::new(env, asset).mint(to, &amount);
}

fn balance(env: &Env, asset: &Address, who: &Address) -> i128 {
    token::Client::new(env, asset).balance(who)
}

#[test]
fn tender_winner_converts_loser_refunds_unrevealed_forfeits() {
    let (env, address, creator, asset) = fixture();
    let contract = EscrowContractClient::new(&env, &address);
    let loser = Address::generate(&env);
    let winner = Address::generate(&env);
    let silent = Address::generate(&env);
    for bidder in [&loser, &winner, &silent] {
        mint(&env, &asset, bidder, 1_000);
    }

    let auction_id = contract
        .create_tender_auction(&creator, &asset, &100, &200, &300);
    let salt = BytesN::from_array(&env, &[9u8; 32]);
    let loser_hash = tender_deposit::tender_bid_hash(&env, auction_id, &loser, 400, &salt);
    let winner_hash = tender_deposit::tender_bid_hash(&env, auction_id, &winner, 450, &salt);
    let silent_hash = tender_deposit::tender_bid_hash(&env, auction_id, &silent, 500, &salt);
    contract
        .submit_sealed_bid(&auction_id, &loser, &loser_hash, &500);
    contract
        .submit_sealed_bid(&auction_id, &winner, &winner_hash, &600);
    contract
        .submit_sealed_bid(&auction_id, &silent, &silent_hash, &200);
    // One bid per bidder, and no reveals before the commit deadline.
    assert!(contract
        .try_submit_sealed_bid(&auction_id, &loser, &loser_hash, &500)
        .is_err());
    assert!(contract
        .try_reveal_tender_bid(&auction_id, &loser, &400, &salt)
        .is_err());

    env.ledger().set_timestamp(250);
    // A reveal that does not match the commitment is rejected.
    assert!(contract
        .try_reveal_tender_bid(&auction_id, &loser, &401, &salt)
        .is_err());
    contract
        .reveal_tender_bid(&auction_id, &loser, &400, &salt);
    contract
        .reveal_tender_bid(&auction_id, &winner, &450, &salt);
    // `silent` never reveals: their deposit is forfeited at finalization.

    // Finalize is creator-only, after the reveal deadline, and the named
    // winner must hold the highest revealed bid.
    assert!(contract
        .try_finalize_tender_auction(&creator, &auction_id, &winner)
        .is_err());
    env.ledger().set_timestamp(300);
    assert!(contract
        .try_finalize_tender_auction(&loser, &auction_id, &winner)
        .is_err());
    assert!(contract
        .try_finalize_tender_auction(&creator, &auction_id, &loser)
        .is_err());

    let escrow_id = contract
        .finalize_tender_auction(&creator, &auction_id, &winner);
    let auction = contract.get_tender_auction(&auction_id);
    assert_eq!(auction.status, TenderStatus::Finalized);
    assert_eq!(auction.winner, Some(winner.clone()));
    assert_eq!(auction.escrow_id, Some(escrow_id));

    // Winner's 450 bid became an active escrow; the 150 excess came back.
    assert_eq!(contract.get_escrow_amount(&escrow_id), 450);
    assert_eq!(
        contract.get_escrow_status(&escrow_id),
        EscrowStatus::Locked
    );
    assert_eq!(balance(&env, &asset, &winner), 1_000 - 600 + 150);
    // Unrevealed deposit forfeited to the creator.
    assert_eq!(balance(&env, &asset, &creator), 200);
    assert_eq!(balance(&env, &asset, &silent), 800);

    // Revealed loser pulls their full deposit exactly once; the winner and
    // the forfeited bidder cannot claim.
    assert!(contract
        .try_claim_losing_bid_refund(&auction_id, &winner)
        .is_err());
    assert!(contract
        .try_claim_losing_bid_refund(&auction_id, &silent)
        .is_err());
    assert_eq!(
        contract.claim_losing_bid_refund(&auction_id, &loser),
        500
    );
    assert_eq!(balance(&env, &asset, &loser), 1_000);
    assert!(contract
        .try_claim_losing_bid_refund(&auction_id, &loser)
        .is_err());
    // Only the converted escrow amount remains in the contract.
    assert_eq!(balance(&env, &asset, &address), 450);
}

#[test]
fn tender_deadlines_and_terms_enforced() {
    let (env, address, creator, asset) = fixture();
    let contract = EscrowContractClient::new(&env, &address);
    let bidder = Address::generate(&env);
    mint(&env, &asset, &bidder, 1_000);
    // Reveal deadline must follow the commit deadline, both in the future.
    assert!(contract
        .try_create_tender_auction(&creator, &asset, &100, &300, &200)
        .is_err());
    assert!(contract
        .try_create_tender_auction(&creator, &asset, &0, &200, &300)
        .is_err());

    let auction_id = contract
        .create_tender_auction(&creator, &asset, &100, &200, &300);
    let salt = BytesN::from_array(&env, &[1u8; 32]);
    let hash = tender_deposit::tender_bid_hash(&env, auction_id, &bidder, 150, &salt);
    // Deposit below the auction minimum.
    assert!(contract
        .try_submit_sealed_bid(&auction_id, &bidder, &hash, &50)
        .is_err());
    contract
        .submit_sealed_bid(&auction_id, &bidder, &hash, &150);

    // No bids after the commit deadline, no reveals after the reveal one.
    env.ledger().set_timestamp(200);
    let late = Address::generate(&env);
    mint(&env, &asset, &late, 1_000);
    let late_hash = tender_deposit::tender_bid_hash(&env, auction_id, &late, 150, &salt);
    assert!(contract
        .try_submit_sealed_bid(&auction_id, &late, &late_hash, &150)
        .is_err());
    env.ledger().set_timestamp(300);
    assert!(contract
        .try_reveal_tender_bid(&auction_id, &bidder, &150, &salt)
        .is_err());
    // With no revealed bids there is no valid winner to finalize with.
    assert!(contract
        .try_finalize_tender_auction(&creator, &auction_id, &bidder)
        .is_err());
}
