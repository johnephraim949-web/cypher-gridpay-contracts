//! Sealed-bid tender deposit escrow with winner conversion and pull-based
//! loser refunds (issue #551).
//!
//! Lifecycle:
//! 1. `create_tender_auction` — the creator (buyer) opens an auction with a
//!    commit deadline and a later reveal deadline.
//! 2. `submit_sealed_bid` — each bidder escrows a deposit (>= `min_deposit`)
//!    together with a domain-separated SHA-256 commitment to their bid.
//! 3. `reveal_tender_bid` — after the commit deadline, bidders reveal
//!    `(bid_amount, salt)`; the commitment is verified and the revealed
//!    amount must be covered by the deposit (`bid_amount <= deposit_amount`).
//! 4. `finalize_tender_auction` — after the reveal deadline the creator
//!    finalizes with the highest revealed bidder as winner. The winner's
//!    revealed amount is converted into an active `Escrow` record (creator as
//!    customer, winner as merchant, funds already held by this contract — no
//!    second transfer), any excess deposit is returned to the winner, and
//!    unrevealed deposits are forfeited to the creator. Revealed losers are
//!    *enabled* for refund rather than paid in a loop, so finalization stays
//!    within the Soroban CPU / ledger-entry budget no matter how many
//!    bidders took part (the bidder count is also capped).
//! 5. `claim_losing_bid_refund` — each revealed loser pulls their full
//!    deposit back. This is the only refund path, so it doubles as the
//!    fallback when the bidder count would exceed a single transaction's
//!    budget.
//!
//! Every fund-moving entry point takes the shared reentrancy guard and
//! persists all state changes before any token transfer
//! (Checks-Effects-Interactions).

use super::*;
use soroban_sdk::xdr::ToXdr;

/// Hard cap on bidders per auction, so finalization (which walks every bid
/// to verify the winner and settle unrevealed forfeits) is bounded.
pub const MAX_TENDER_BIDDERS: u32 = 32;

/// Seconds between finalization and the converted escrow's release
/// timestamp / hold-period end.
pub const TENDER_ESCROW_RELEASE_DELAY_SECS: u64 = 7 * 24 * 60 * 60;

/// Domain tag for bid commitments; the trailing `V1` is the version.
const TENDER_COMMIT_DOMAIN: &[u8] = b"CYPHER_GRIDPAY_TENDER_V1";

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TenderStatus {
    Open,
    Revealing,
    Finalized,
    Cancelled,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TenderBid {
    pub bidder: Address,
    pub deposit_amount: i128,
    pub bid_hash: BytesN<32>,
    pub revealed: bool,
    pub actual_amount: i128,
    /// Set once the deposit has left the contract (loser refund, winner
    /// excess return is tracked on the auction, unrevealed forfeit), so a
    /// deposit can never be paid out twice.
    pub settled: bool,
}

#[contracttype]
#[derive(Clone, Debug)]
pub struct TenderAuction {
    pub tender_id: u64,
    pub creator: Address,
    pub token: Address,
    pub min_deposit: i128,
    pub commit_deadline: u64,
    pub reveal_deadline: u64,
    pub bidder_count: u32,
    pub status: TenderStatus,
    pub winner: Option<Address>,
    /// The active escrow the winner's deposit was converted into.
    pub escrow_id: Option<u64>,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderAuctionCreated {
    #[topic]
    pub auction_id: u64,
    pub creator: Address,
    pub token: Address,
    pub min_deposit: i128,
    pub commit_deadline: u64,
    pub reveal_deadline: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderBidSubmitted {
    #[topic]
    pub auction_id: u64,
    pub bidder: Address,
    pub deposit_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderBidRevealed {
    #[topic]
    pub auction_id: u64,
    pub bidder: Address,
    pub bid_amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderAuctionFinalized {
    #[topic]
    pub auction_id: u64,
    pub winner: Address,
    pub winning_amount: i128,
    pub escrow_id: u64,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderLoserRefunded {
    #[topic]
    pub auction_id: u64,
    pub bidder: Address,
    pub amount: i128,
}

#[contractevent]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TenderBidForfeited {
    #[topic]
    pub auction_id: u64,
    pub bidder: Address,
    pub amount: i128,
}

/// The sealed-bid commitment:
/// `sha256("CYPHER_GRIDPAY_TENDER_V1" || xdr(auction_id) || xdr(bidder)
///         || xdr(bid_amount) || salt)`.
///
/// Binding the auction id and bidder into the hash prevents a commitment
/// from being replayed in another auction or claimed by another bidder.
pub fn tender_bid_hash(
    env: &Env,
    auction_id: u64,
    bidder: &Address,
    bid_amount: i128,
    salt: &BytesN<32>,
) -> BytesN<32> {
    let mut pre = Bytes::from_slice(env, TENDER_COMMIT_DOMAIN);
    pre.append(&auction_id.to_xdr(env));
    pre.append(&bidder.clone().to_xdr(env));
    pre.append(&bid_amount.to_xdr(env));
    pre.append(&Bytes::from(salt.clone()));
    env.crypto().sha256(&pre).to_bytes()
}

#[contractimpl]
impl EscrowContract {
    /// Opens a sealed-bid tender auction. Returns the auction id.
    ///
    /// `commit_deadline` must be in the future and `reveal_deadline` after
    /// it; `min_deposit` must be positive.
    pub fn create_tender_auction(
        env: Env,
        creator: Address,
        token: Address,
        min_deposit: i128,
        commit_deadline: u64,
        reveal_deadline: u64,
    ) -> Result<u64, Error> {
        creator.require_auth();
        Self::require_not_paused(&env, "create_tender_auction")?;
        let now = env.ledger().timestamp();
        if min_deposit <= 0 || commit_deadline <= now || reveal_deadline <= commit_deadline {
            return Err(Error::Escrow(EscrowError::InvalidTenderTerms));
        }
        storage::extend_instance(&env);
        let auction_id = storage::next_tender_id(&env);
        let auction = TenderAuction {
            tender_id: auction_id,
            creator: creator.clone(),
            token: token.clone(),
            min_deposit,
            commit_deadline,
            reveal_deadline,
            bidder_count: 0,
            status: TenderStatus::Open,
            winner: None,
            escrow_id: None,
        };
        storage::set_tender_auction(&env, &auction);
        TenderAuctionCreated {
            auction_id,
            creator,
            token,
            min_deposit,
            commit_deadline,
            reveal_deadline,
        }
        .publish(&env);
        Ok(auction_id)
    }

    /// Commits a sealed bid and escrows `deposit_amount` from the bidder.
    /// One bid per bidder; deposits below the auction minimum, bids after
    /// the commit deadline, and bids beyond [`MAX_TENDER_BIDDERS`] are
    /// rejected.
    pub fn submit_sealed_bid(
        env: Env,
        auction_id: u64,
        bidder: Address,
        bid_hash: BytesN<32>,
        deposit_amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        bidder.require_auth();
        Self::require_not_paused(&env, "submit_sealed_bid")?;
        let mut auction = Self::load_tender_auction(&env, auction_id)?;
        if auction.status != TenderStatus::Open
            || env.ledger().timestamp() >= auction.commit_deadline
        {
            return Err(Error::Escrow(EscrowError::TenderPhaseClosed));
        }
        if deposit_amount < auction.min_deposit {
            return Err(Error::Escrow(EscrowError::DepositBelowMinimum));
        }
        if auction.bidder_count >= MAX_TENDER_BIDDERS {
            return Err(Error::Escrow(EscrowError::TenderBidderCapReached));
        }
        if storage::get_tender_bid(&env, auction_id, &bidder).is_some() {
            return Err(Error::Escrow(EscrowError::DuplicateTenderBid));
        }

        let bid = TenderBid {
            bidder: bidder.clone(),
            deposit_amount,
            bid_hash,
            revealed: false,
            actual_amount: 0,
            settled: false,
        };
        // Effects before interaction: record the bid and the bidder index,
        // then pull the deposit. A failed transfer reverts the whole call.
        storage::set_tender_bid(&env, auction_id, &bid);
        storage::set_tender_bidder(&env, auction_id, auction.bidder_count, &bidder);
        auction.bidder_count += 1;
        storage::set_tender_auction(&env, &auction);

        token::Client::new(&env, &auction.token).transfer(
            &bidder,
            &env.current_contract_address(),
            &deposit_amount,
        );
        TenderBidSubmitted {
            auction_id,
            bidder,
            deposit_amount,
        }
        .publish(&env);
        Ok(())
    }

    /// Reveals a sealed bid during the reveal window. The commitment must
    /// match `tender_bid_hash(auction_id, bidder, bid_amount, salt)` and the
    /// amount must be positive and covered by the escrowed deposit.
    pub fn reveal_tender_bid(
        env: Env,
        auction_id: u64,
        bidder: Address,
        bid_amount: i128,
        salt: BytesN<32>,
    ) -> Result<(), Error> {
        bidder.require_auth();
        Self::require_not_paused(&env, "reveal_tender_bid")?;
        let mut auction = Self::load_tender_auction(&env, auction_id)?;
        let now = env.ledger().timestamp();
        if auction.status == TenderStatus::Finalized
            || auction.status == TenderStatus::Cancelled
            || now < auction.commit_deadline
            || now >= auction.reveal_deadline
        {
            return Err(Error::Escrow(EscrowError::TenderPhaseClosed));
        }
        let mut bid = storage::get_tender_bid(&env, auction_id, &bidder)
            .ok_or(Error::Escrow(EscrowError::TenderBidNotFound))?;
        if bid.revealed {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if bid_amount <= 0 || bid_amount > bid.deposit_amount {
            return Err(Error::Escrow(EscrowError::InvalidTenderTerms));
        }
        if tender_bid_hash(&env, auction_id, &bidder, bid_amount, &salt) != bid.bid_hash {
            return Err(Error::Action(ActionError::InvalidVoteCommitment));
        }
        bid.revealed = true;
        bid.actual_amount = bid_amount;
        storage::set_tender_bid(&env, auction_id, &bid);
        if auction.status == TenderStatus::Open {
            auction.status = TenderStatus::Revealing;
            storage::set_tender_auction(&env, &auction);
        }
        TenderBidRevealed {
            auction_id,
            bidder,
            bid_amount,
        }
        .publish(&env);
        Ok(())
    }

    /// Finalizes an auction after the reveal deadline. Only the creator may
    /// finalize, and `winner` must hold the highest revealed bid (any of the
    /// tied highest bidders may be chosen). Converts the winner's revealed
    /// amount into an active escrow, returns the winner's excess deposit,
    /// forfeits unrevealed deposits to the creator, and enables pull-based
    /// refunds for revealed losers. Returns the new escrow id.
    pub fn finalize_tender_auction(
        env: Env,
        caller: Address,
        auction_id: u64,
        winner: Address,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        caller.require_auth();
        Self::require_not_paused(&env, "finalize_tender_auction")?;
        let mut auction = Self::load_tender_auction(&env, auction_id)?;
        if caller != auction.creator {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if auction.status == TenderStatus::Finalized
            || auction.status == TenderStatus::Cancelled
        {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        let now = env.ledger().timestamp();
        if now < auction.reveal_deadline {
            return Err(Error::Escrow(EscrowError::TenderPhaseClosed));
        }

        // Walk every bid once (bounded by MAX_TENDER_BIDDERS): verify the
        // winner really holds the highest revealed bid and collect the
        // unrevealed bids whose deposits are forfeited.
        let mut winning_bid: Option<TenderBid> = None;
        let mut highest_revealed: i128 = 0;
        let mut forfeits: Vec<TenderBid> = Vec::new(&env);
        for i in 0..auction.bidder_count {
            let bidder = storage::get_tender_bidder(&env, auction_id, i)
                .ok_or(Error::Escrow(EscrowError::TenderBidNotFound))?;
            let bid = storage::get_tender_bid(&env, auction_id, &bidder)
                .ok_or(Error::Escrow(EscrowError::TenderBidNotFound))?;
            if bid.revealed {
                if bid.actual_amount > highest_revealed {
                    highest_revealed = bid.actual_amount;
                }
                if bidder == winner {
                    winning_bid = Some(bid);
                }
            } else {
                forfeits.push_back(bid);
            }
        }
        let mut winning_bid = winning_bid
            .filter(|bid| bid.actual_amount == highest_revealed && highest_revealed > 0)
            .ok_or(Error::Escrow(EscrowError::InvalidTenderWinner))?;
        let winning_amount = winning_bid.actual_amount;
        let winner_excess = winning_bid.deposit_amount - winning_amount;

        // Effects: mark the auction finalized, settle the winning and
        // forfeited bids, and create the active escrow record the winner's
        // deposit converts into. The funds are already in this contract, so
        // conversion is a bookkeeping move, not a transfer.
        winning_bid.settled = true;
        storage::set_tender_bid(&env, auction_id, &winning_bid);
        for mut forfeit in forfeits.iter() {
            forfeit.settled = true;
            storage::set_tender_bid(&env, auction_id, &forfeit);
        }
        let escrow_id = Self::convert_tender_deposit_to_escrow(&env, &auction, &winner, winning_amount);
        auction.status = TenderStatus::Finalized;
        auction.winner = Some(winner.clone());
        auction.escrow_id = Some(escrow_id);
        storage::set_tender_auction(&env, &auction);

        // Interactions last: winner excess and unrevealed forfeits.
        let contract = env.current_contract_address();
        let asset = token::Client::new(&env, &auction.token);
        if winner_excess > 0 {
            asset.transfer(&contract, &winner, &winner_excess);
        }
        for forfeit in forfeits.iter() {
            asset.transfer(&contract, &auction.creator, &forfeit.deposit_amount);
            TenderBidForfeited {
                auction_id,
                bidder: forfeit.bidder.clone(),
                amount: forfeit.deposit_amount,
            }
            .publish(&env);
        }
        TenderAuctionFinalized {
            auction_id,
            winner,
            winning_amount,
            escrow_id,
        }
        .publish(&env);
        Ok(escrow_id)
    }

    /// Pull-based refund of a revealed losing bid's full deposit, available
    /// once the auction is finalized. Unrevealed bids were forfeited at
    /// finalization and the winner's deposit was converted, so neither can
    /// claim here; a deposit can be claimed exactly once.
    pub fn claim_losing_bid_refund(
        env: Env,
        auction_id: u64,
        bidder: Address,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        bidder.require_auth();
        Self::require_not_paused(&env, "claim_losing_bid_refund")?;
        let auction = Self::load_tender_auction(&env, auction_id)?;
        if auction.status != TenderStatus::Finalized {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if auction.winner.as_ref() == Some(&bidder) {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        let mut bid = storage::get_tender_bid(&env, auction_id, &bidder)
            .ok_or(Error::Escrow(EscrowError::TenderBidNotFound))?;
        if !bid.revealed || bid.settled {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        let amount = bid.deposit_amount;
        bid.settled = true;
        storage::set_tender_bid(&env, auction_id, &bid);
        token::Client::new(&env, &auction.token).transfer(
            &env.current_contract_address(),
            &bidder,
            &amount,
        );
        TenderLoserRefunded {
            auction_id,
            bidder,
            amount,
        }
        .publish(&env);
        Ok(amount)
    }

    /// Returns a tender auction by id.
    pub fn get_tender_auction(env: Env, auction_id: u64) -> Result<TenderAuction, Error> {
        Self::load_tender_auction(&env, auction_id)
    }

    /// Returns one bidder's bid in an auction, if they submitted one.
    pub fn get_tender_bid(
        env: Env,
        auction_id: u64,
        bidder: Address,
    ) -> Option<TenderBid> {
        storage::extend_instance(&env);
        storage::get_tender_bid(&env, auction_id, &bidder)
    }

    fn load_tender_auction(env: &Env, auction_id: u64) -> Result<TenderAuction, Error> {
        storage::extend_instance(env);
        storage::get_tender_auction(env, auction_id)
            .ok_or(Error::Escrow(EscrowError::TenderAuctionNotFound))
    }

    /// Creates the active `Escrow` record for a winning tender bid, mirroring
    /// `internal_create_escrow`'s bookkeeping (counter, customer/merchant
    /// indexes, analytics) but without pulling funds again: the winner's
    /// deposit is already held by this contract.
    fn convert_tender_deposit_to_escrow(
        env: &Env,
        auction: &TenderAuction,
        winner: &Address,
        amount: i128,
    ) -> u64 {
        let now = env.ledger().timestamp();
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;
        let fee_config = Self::get_escrow_fee_config(env.clone());
        let release_timestamp = now.saturating_add(TENDER_ESCROW_RELEASE_DELAY_SECS);
        let escrow = Escrow {
            id: escrow_id,
            customer: auction.creator.clone(),
            merchant: winner.clone(),
            amount,
            token: auction.token.clone(),
            status: EscrowStatus::Locked,
            created_at: now,
            release_timestamp,
            dispute_started_at: 0,
            last_activity_at: now,
            escalation_level: 0,
            hold_period_until: release_timestamp,
            fee_bps: if fee_config.enabled { fee_config.fee_bps } else { 0 },
            expiry_timestamp: 0,
            auto_refund_on_expiry: false,
            escalated_at: None,
            escalation_timeout: 604_800,
            auto_resolve_in_favor_of: AutoResolveFavor::Customer,
            evidence_deadline: None,
            clawback_eligible_balance: amount,
            beneficiary_transferred_at: 0,
            beneficiary_seasoning_secs: 0,
        };
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Counter), &escrow_id);

        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(
                auction.creator.clone(),
            )))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(
                auction.creator.clone(),
                customer_count,
            )),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(auction.creator.clone())),
            &(customer_count + 1),
        );
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(winner.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(winner.clone(), merchant_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(winner.clone())),
            &(merchant_count + 1),
        );

        let mut analytics: EscrowAnalytics = env
            .storage()
            .instance()
            .get(&DataKey::Dispute(DisputeKey::EscrowAnalytics))
            .unwrap_or(EscrowAnalytics::default_value());
        analytics.total_escrows_created += 1;
        analytics.total_value_locked += amount;
        env.storage()
            .instance()
            .set(&DataKey::Dispute(DisputeKey::EscrowAnalytics), &analytics);

        EscrowCreated {
            escrow_id,
            customer: auction.creator.clone(),
            merchant: winner.clone(),
            amount,
            token: auction.token.clone(),
            release_timestamp,
        }
        .publish(env);
        escrow_id
    }
}
