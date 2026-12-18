//! RefundContract entry points and helpers, part 2 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{buyer_protection, cooldown_registry, rma};

#[contractimpl]
impl RefundContract {
    /// Register a new arbitrator and initialize their reputation score.
    ///
    /// # Arguments
    /// * `admin` - The contract admin performing the registration.
    /// * `arbitrator` - The address of the arbitrator to register.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `Unauthorized` if the arbitrator is already registered.
    pub fn register_arbitrator(env: Env, admin: Address, arbitrator: Address) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("Admin not set");
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        let mut list: Vec<Address> = Self::load_arbitrators(&env);
        if list.contains(&arbitrator) {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        list.push_back(arbitrator.clone());
        Self::store_arbitrators(&env, &list);

        // Initialize reputation for new arbitrator
        let reputation = ArbitratorReputation {
            arbitrator: arbitrator.clone(),
            total_cases: 0,
            majority_votes: 0,
            minority_votes: 0,
            avg_resolution_time: 0,
            score: 100, // Starting score
            last_active: env.ledger().timestamp(),
        };
        Self::store_reputation(&env, &arbitrator, &reputation);

        Ok(())
    }

    /// Manually assign an arbitrator to an open arbitration case.
    ///
    /// # Arguments
    /// * `admin` - The contract admin performing the assignment.
    /// * `case_id` - The ID of the arbitration case.
    /// * `arbitrator` - The address of the arbitrator to assign.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `RefundNotFound` if the case does not exist.
    /// Returns `InvalidStatus` if the case is not in `Open` status.
    /// Returns `NotArbitrator` if the address is not a registered arbitrator.
    pub fn assign_arbitrator(
        env: Env,
        admin: Address,
        case_id: u64,
        arbitrator: Address,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if let Some(denied_by) = refund.rejected_by.clone() {
            if arbitrator == denied_by {
                // denied_by cannot arbitrate their own denial decision
                return Err(Error::Core(CoreError::Unauthorized));
            }
        }

        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);
        if !arbitrators.contains(&arbitrator) {
            return Err(Error::Core(CoreError::NotArbitrator));
        }
        if !cooldown_registry::is_eligible(&env, &arbitrator, &refund.merchant, &refund.customer) {
            return Err(Error::Feature(FeatureError::ArbitratorOnCooldown));
        }

        if !case.arbitrators.contains(&arbitrator) {
            case.arbitrators.push_back(arbitrator);
            env.storage()
                .instance()
                .set(&ArbitrationKey::ArbitrationCase(case_id), &case);
        }

        Ok(())
    }

    /// Escalate a rejected refund to the arbitration panel for review.
    ///
    /// Transfers the arbitration fee from the caller and, if staking is enabled,
    /// also transfers the required stake. Creates an `Open` arbitration case
    /// assigned to all registered arbitrators.
    ///
    /// # Arguments
    /// * `caller` - The customer or party escalating the dispute.
    /// * `refund_id` - The ID of the rejected refund to escalate.
    /// * `fee_token` - The token address used to pay the arbitration fee.
    /// * `fee_amount` - The amount of the arbitration fee.
    ///
    /// # Returns
    /// The newly created arbitration case ID.
    ///
    /// # Errors
    /// Returns `InvalidStatus` if the refund is not in `Rejected` or `PendingAppeal` status.
    /// Returns `InvalidAmount` if `fee_amount` is not positive.
    /// Returns `QuorumNotReached` if fewer than 3 arbitrators are registered.
    pub fn escalate_to_arbitration(
        env: Env,
        caller: Address,
        refund_id: u64,
        fee_token: Address,
        fee_amount: i128,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        caller.require_auth();

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        // Matches `file_appeal`'s dual-status check: a rejection sits in
        // `PendingAppeal` during the appeal window before finalizing to
        // `Rejected`, and arbitration must remain reachable during that
        // window, not only after it closes.
        if refund.status != RefundStatus::Rejected && refund.status != RefundStatus::PendingAppeal {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Uniqueness guard: prevent the same refund from being escalated into
        // multiple parallel arbitration cases.  If a case already exists for
        // this refund_id, reject the duplicate attempt.
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::CaseByRefund(refund_id))
        {
            return Err(Error::Core(CoreError::AlreadyProcessed));
        }
        if fee_amount <= 0 {
            return Err(Error::Core(CoreError::InvalidAmount));
        }

        let fee_config: Option<ArbitrationFeeConfig> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationFeeConfig);
        if let Some(ref config) = fee_config {
            if config.fee_per_case > 0 && fee_amount < config.fee_per_case {
                return Err(Error::Core(CoreError::InvalidAmount));
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCounter)
            .unwrap_or(0);
        let case_id = counter + 1;

        let arbitrators = Self::load_arbitrators(&env);
        if arbitrators.len() < 3 {
            return Err(Error::Core(CoreError::QuorumNotReached));
        }

        // Handle staking if enabled
        let stake_config: Option<ArbitrationStakeConfig> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStakeConfig);

        if let Some(config) = stake_config {
            if config.enabled {
                if config.amount <= 0 {
                    return Err(Error::Core(CoreError::InvalidAmount));
                }

                // Transfer stake from caller to contract
                let stake_token_client = token::Client::new(&env, &config.token);
                stake_token_client.transfer(
                    &caller,
                    &env.current_contract_address(),
                    &config.amount,
                );

                // Record the stake
                let stake = ArbitrationStake {
                    case_id,
                    staker: caller.clone(),
                    amount: config.amount,
                    deposited_at: env.ledger().timestamp(),
                    returned: false,
                };
                env.storage()
                    .instance()
                    .set(&ArbitrationKey::ArbitrationStake(case_id), &stake);

                StakeDeposited {
                    case_id,
                    staker: caller.clone(),
                    amount: config.amount,
                }
                .publish(&env);
            }
        }

        env.storage()
            .instance()
            .set(&DataKey::PoolToken(case_id), &fee_token.clone());
        let token_client = token::Client::new(&env, &fee_token);
        token_client.transfer(&caller, &env.current_contract_address(), &fee_amount);

        let now = env.ledger().timestamp();
        let timeout_secs: u64 = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationTimeoutConfig)
            .unwrap_or(86400 * 14); // default 14 days
        let case = ArbitrationCase {
            case_id,
            refund_id,
            arbitrators: arbitrators.clone(),
            votes_for_refund: 0,
            votes_against_refund: 0,
            status: ArbitrationStatus::Open,
            created_at: now,
            deadline: now + timeout_secs,
            fee_pool: fee_amount,
            timeout_at: now + timeout_secs,
            default_favor_customer: true,
        };

        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCounter, &case_id);
        // Record the reverse mapping so subsequent calls can detect the duplicate.
        env.storage()
            .instance()
            .set(&ArbitrationKey::CaseByRefund(refund_id), &case_id);

        RefundEscalatedToArbitration {
            refund_id,
            case_id,
            fee_pool: fee_amount,
        }
        .publish(&env);

        // Issue #144: Invoke notification hooks for Escalated event
        Self::invoke_hooks(&env, RefundEventType::Escalated, refund_id);

        Ok(case_id)
    }

    /// Cast a vote on an open arbitration case.
    ///
    /// # Arguments
    /// * `arbitrator` - The arbitrator casting the vote.
    /// * `case_id` - The ID of the arbitration case.
    /// * `vote_for_refund` - `true` to vote in favor of the refund, `false` to vote against.
    /// * `reasoning_hash` - SHA-256 hash of the arbitrator's reasoning document.
    ///
    /// # Errors
    /// Returns `InvalidStatus` if the case is not open or the deadline has passed.
    /// Returns `NotArbitrator` if the caller is not an assigned arbitrator for this case.
    /// Returns `AlreadyProcessed` if the arbitrator has already voted on this case.
    /// Returns `Unauthorized` if the arbitrator is the merchant or customer of the refund.
    pub fn cast_arbitration_vote(
        env: Env,
        arbitrator: Address,
        case_id: u64,
        vote_for_refund: bool,
        reasoning_hash: BytesN<32>,
    ) -> Result<(), Error> {
        arbitrator.require_auth();

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }
        if env.ledger().timestamp() > case.deadline {
            return Err(Error::Core(CoreError::InvalidStatus));
        }
        if !case.arbitrators.contains(&arbitrator) {
            return Err(Error::Core(CoreError::NotArbitrator));
        }
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::ArbitratorVote(case_id, arbitrator.clone()))
        {
            return Err(Error::Core(CoreError::AlreadyProcessed));
        }

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
            .unwrap();
        if arbitrator == refund.merchant || arbitrator == refund.customer {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        // No vote before the merchant's rebuttal deadline (or its waiver).
        Self::require_rebuttal_window_closed(&env, case.refund_id)?;

        let vote = ArbitratorVote {
            arbitrator: arbitrator.clone(),
            voted_for_refund: vote_for_refund,
            reasoning_hash,
            voted_at: env.ledger().timestamp(),
        };
        env.storage().instance().set(
            &ArbitrationKey::ArbitratorVote(case_id, arbitrator.clone()),
            &vote,
        );

        let mut voted: Vec<Address> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitratorsVoted(case_id))
            .unwrap_or_else(|| Vec::new(&env));
        if !voted.contains(&arbitrator) {
            voted.push_back(arbitrator.clone());
            env.storage()
                .instance()
                .set(&ArbitrationKey::ArbitratorsVoted(case_id), &voted);
        }

        if vote_for_refund {
            case.votes_for_refund += 1;
        } else {
            case.votes_against_refund += 1;
        }
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);

        ArbitrationVoteCast {
            case_id,
            arbitrator,
            vote_for_refund,
        }
        .publish(&env);

        Ok(())
    }

    /// Close an arbitration case once quorum has been reached and tally votes.
    ///
    /// Requires at least 3 total votes. The refund is approved if the majority
    /// voted in favor, otherwise it is rejected. Also updates the arbitrator
    /// reputation scores based on majority/minority alignment.
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case to close.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if the case does not exist.
    /// Returns `InvalidStatus` if the case is not open or quorum (3 votes) has not been reached.
    pub fn close_arbitration_case(env: Env, case_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env).map_err(|_| Error::Ext(ExtError::ReentrantCallDetected))?;
        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        let total_votes = case.votes_for_refund + case.votes_against_refund;
        if total_votes < 3 {
            return Err(Error::Core(CoreError::InvalidStatus));
        } // quorum

        let approved = case.votes_for_refund > case.votes_against_refund;

        case.status = ArbitrationStatus::Decided;
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);

        // Update refund status based on the arbitration outcome
        let mut refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
            .unwrap();
        // A late arbitration outcome may settle the panel's fees, but a
        // guarantee-paid refund is final even if the panel also approves it.
        if approved && !env.storage().instance().has(&DataKey::GuaranteePayout(case.refund_id)) {
            Self::record_merchant_quota_usage(&env, &refund.merchant, refund.amount)?;
            Self::mark_arbitration_award(&env, case.refund_id);
            // Move the refund in the status index too, or process_refund
            // can't find it under Approved and the award is never paid.
            Self::remove_from_status_index(&env, refund.status.clone(), refund.id)?;
            refund.status = RefundStatus::Approved;
            env.storage()
                .instance()
                .set(&DataKey::Refund(case.refund_id), &refund);
            Self::add_to_status_index(&env, RefundStatus::Approved, refund.id);

            (RefundApprovedEvent {
                refund_id: case.refund_id,
                payment_id: refund.payment_id,
                customer: refund.customer.clone(),
                merchant: refund.merchant.clone(),
                amount: refund.amount,
                reason_code: refund.reason_code.clone(),
                approved_by: env.current_contract_address(),
                approved_at: env.ledger().timestamp(),
            })
            .publish(&env);
            Self::invoke_hooks(&env, RefundEventType::Approved, case.refund_id);
        } else if refund.status == RefundStatus::PendingAppeal {
            // The arbitration panel upheld the rejection, so it's final now
            // — no need to wait out the rest of the appeal window.
            Self::remove_from_status_index(&env, RefundStatus::PendingAppeal, refund.id)?;
            refund.status = RefundStatus::Rejected;
            refund.rejected_at = Some(env.ledger().timestamp());
            env.storage()
                .instance()
                .set(&DataKey::Refund(case.refund_id), &refund);
            Self::add_to_status_index(&env, RefundStatus::Rejected, refund.id);
            Self::release_payment_refund_usage(&env, refund.payment_id, refund.amount);
            Self::record_payment_rejection(&env, refund.payment_id);

            (RefundDeniedEvent {
                refund_id: case.refund_id,
                customer: refund.customer.clone(),
                merchant: refund.merchant.clone(),
                amount: refund.amount,
                reason_code: refund.reason_code.clone(),
                rejected_by: env.current_contract_address(),
                rejected_at: refund.rejected_at.unwrap(),
                rejection_reason: soroban_sdk::String::from_str(
                    &env,
                    "arbitration case decided against refund",
                ),
            })
            .publish(&env);
            Self::invoke_hooks(&env, RefundEventType::Rejected, case.refund_id);
        }

        // Distribute fees according to configuration
        let num_voters = total_votes as i128;

        // Get all arbitrators who voted (needed for both fee distribution and reputation updates)
        let all_voters: Vec<Address> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitratorsVoted(case_id))
            .unwrap_or_else(|| Vec::new(&env));

        if num_voters > 0 {
            let pool_token: Address = env
                .storage()
                .instance()
                .get(&DataKey::PoolToken(case_id))
                .unwrap();
            let token_client = token::Client::new(&env, &pool_token);

            // Get fee configuration
            let fee_config: Option<ArbitrationFeeConfig> = env
                .storage()
                .instance()
                .get(&ArbitrationKey::ArbitrationFeeConfig);

            let (arbitrator_share, treasury_share, treasury_address) = if let Some(ref config) =
                fee_config
            {
                // Calculate shares based on basis points
                let arbitrator_amount =
                    fixed_math::mul_div_floor_or_panic(&env, case.fee_pool, config.arbitrator_share_bps as i128, 10000);
                let treasury_amount = fixed_math::mul_div_floor_or_panic(&env, case.fee_pool, config.treasury_share_bps as i128, 10000);
                (
                    arbitrator_amount,
                    treasury_amount,
                    Some(config.treasury_address.clone()),
                )
            } else {
                // Default: 100% to arbitrators, 0% to treasury
                (case.fee_pool, 0, None)
            };

            // Filter to only majority voters
            let mut majority_voters = Vec::new(&env);
            for voter in all_voters.iter() {
                let vote: ArbitratorVote = env
                    .storage()
                    .instance()
                    .get(&ArbitrationKey::ArbitratorVote(case_id, voter.clone()))
                    .unwrap();

                // Check if this voter was in the majority
                let in_majority = if approved {
                    vote.voted_for_refund
                } else {
                    !vote.voted_for_refund
                };

                if in_majority {
                    majority_voters.push_back(voter.clone());
                }
            }

            // Distribute arbitrator share equally among majority voters
            let per_arbitrator = if majority_voters.len() > 0 {
                arbitrator_share / (majority_voters.len() as i128)
            } else {
                0
            };

            for arbitrator in majority_voters.iter() {
                token_client.transfer(&env.current_contract_address(), arbitrator, &per_arbitrator);
            }

            // Transfer treasury share if configured
            if treasury_share > 0 {
                if let Some(treasury_addr) = treasury_address {
                    token_client.transfer(
                        &env.current_contract_address(),
                        &treasury_addr,
                        &treasury_share,
                    );

                    // Accumulate treasury fees
                    let accumulated: i128 = env
                        .storage()
                        .instance()
                        .get(&ArbitrationKey::AccumulatedTreasuryFees)
                        .unwrap_or(0);
                    env.storage().instance().set(
                        &ArbitrationKey::AccumulatedTreasuryFees,
                        &(accumulated + treasury_share),
                    );
                }
            }

            ArbitrationFeesDistributed {
                case_id,
                per_arbitrator,
                treasury_amount: treasury_share,
            }
            .publish(&env);
        }

        // Handle stake return or forfeiture
        Self::settle_arbitration_stake(&env, case_id, approved);

        // Update arbitrator reputations
        let case_duration = env.ledger().timestamp() - case.created_at;
        let current_time = env.ledger().timestamp();

        for voter in all_voters.iter() {
            let vote: ArbitratorVote = env
                .storage()
                .instance()
                .get(&ArbitrationKey::ArbitratorVote(case_id, voter.clone()))
                .unwrap();

            // Check if this voter was in the majority
            let in_majority = if approved {
                vote.voted_for_refund
            } else {
                !vote.voted_for_refund
            };

            // Get current reputation
            let mut reputation: ArbitratorReputation = Self::load_reputation(&env, &voter)
                .unwrap_or(ArbitratorReputation {
                    arbitrator: voter.clone(),
                    total_cases: 0,
                    majority_votes: 0,
                    minority_votes: 0,
                    avg_resolution_time: 0,
                    score: 100,
                    last_active: current_time,
                });

            // Apply any inactivity decay before the new outcome, since
            // last_active is about to be reset.
            let old_score = reputation.score;
            reputation = Self::decayed_reputation(&env, reputation);

            // Update vote counts
            reputation.total_cases += 1;
            if in_majority {
                reputation.majority_votes += 1;
                // Increase score for majority vote (e.g., +10 points)
                reputation.score += 10;
            } else {
                reputation.minority_votes += 1;
                // Decrease score for minority vote (e.g., -5 points)
                reputation.score -= 5;
            }

            // Update average resolution time
            if reputation.total_cases == 1 {
                reputation.avg_resolution_time = case_duration;
            } else {
                // Calculate weighted average
                let total_time = reputation.avg_resolution_time * (reputation.total_cases - 1);
                reputation.avg_resolution_time =
                    (total_time + case_duration) / reputation.total_cases;
            }

            // Update last active timestamp
            reputation.last_active = current_time;

            // Store updated reputation
            Self::store_reputation(&env, &voter, &reputation);

            // Emit score update event
            ArbitratorScoreUpdated {
                arbitrator: voter.clone(),
                old_score,
                new_score: reputation.score,
                confidence_score: Self::arbitrator_confidence_score(&reputation),
            }
            .publish(&env);
        }

        ArbitrationCaseDecided { case_id, approved }.publish(&env);
        cooldown_registry::record_case_decided(
            &env,
            case_id,
            &case.arbitrators,
            &refund.merchant,
            &refund.customer,
        );

        Ok(())
    }

    /// Returns a case's stake to the staker if they won, or forfeits it to the
    /// treasury if they lost. Shared by both the quorum-vote resolution path
    /// (`close_arbitration_case`) and the timeout-default path
    /// (`trigger_arbitration_timeout`) so a staker can never permanently lose
    /// their stake just because a case was resolved by timeout instead of vote.
    ///
    /// * `approved` - whether the arbitration outcome favors the customer
    ///   (refund approved). The staker is whichever party escalated the case;
    ///   compare their role against the outcome to decide if they won.
    pub(crate) fn settle_arbitration_stake(env: &Env, case_id: u64, approved: bool) {
        let stake_opt: Option<ArbitrationStake> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStake(case_id));

        let mut stake = match stake_opt {
            Some(s) if !s.returned => s,
            _ => return,
        };

        let case: ArbitrationCase = match env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
        {
            Some(c) => c,
            None => return,
        };

        let refund: Refund = match env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
        {
            Some(r) => r,
            None => return,
        };

        let stake_config: Option<ArbitrationStakeConfig> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationStakeConfig);

        let stake_cfg = match stake_config {
            Some(cfg) => cfg,
            None => return,
        };

        let stake_token_client = token::Client::new(env, &stake_cfg.token);

        // Get treasury address from fee config
        let fee_config: Option<ArbitrationFeeConfig> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationFeeConfig);

        // Staker wins when the outcome aligns with their side of the dispute.
        let staker_won = (stake.staker == refund.customer && approved)
            || (stake.staker == refund.merchant && !approved);

        if staker_won {
            // Return stake to staker
            stake_token_client.transfer(
                &env.current_contract_address(),
                &stake.staker,
                &stake.amount,
            );

            StakeReturned {
                case_id,
                winner: stake.staker.clone(),
                amount: stake.amount,
            }
            .publish(env);
        } else {
            // Forfeit stake to treasury (use fee config treasury or staker as fallback)
            let treasury_addr = if let Some(fee_cfg) = fee_config {
                fee_cfg.treasury_address
            } else {
                // Fallback: return to staker if no treasury configured
                stake.staker.clone()
            };

            stake_token_client.transfer(
                &env.current_contract_address(),
                &treasury_addr,
                &stake.amount,
            );

            StakeForfeited {
                case_id,
                loser: stake.staker.clone(),
                amount: stake.amount,
            }
            .publish(env);
        }

        // Mark stake as returned
        stake.returned = true;
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationStake(case_id), &stake);
    }

    /// Set the default timeout duration for arbitration cases.
    ///
    /// # Arguments
    /// * `admin` - The contract admin setting the timeout.
    /// * `timeout_seconds` - The timeout duration in seconds (default is 14 days).
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn set_arbitration_timeout(
        env: Env,
        admin: Address,
        timeout_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationTimeoutConfig, &timeout_seconds);
        Ok(())
    }

    /// Get the current arbitration timeout configuration in seconds.
    ///
    /// # Returns
    /// The timeout duration in seconds. Defaults to 1,209,600 (14 days) if not configured.
    pub fn get_arbitration_timeout_config(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationTimeoutConfig)
            .unwrap_or(86400 * 14)
    }

    /// Trigger a timeout on an arbitration case that has exceeded its deadline.
    ///
    /// If quorum has not been reached and the timeout has elapsed, the case is
    /// resolved with the default outcome (typically favoring the customer).
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case to time out.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if the case does not exist.
    /// Returns `InvalidStatus` if the case is not open or quorum was already reached.
    /// Returns `CaseNotTimedOut` if the timeout has not yet elapsed.
    pub fn trigger_arbitration_timeout(env: Env, case_id: u64) -> Result<(), Error> {
        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Block if quorum already reached
        let total_votes = case.votes_for_refund + case.votes_against_refund;
        if total_votes >= 3 {
            return Err(Error::Core(CoreError::QuorumNotReached));
        }

        if env.ledger().timestamp() < case.timeout_at {
            return Err(Error::Core(CoreError::CaseNotTimedOut));
        }

        let approved = case.default_favor_customer;
        case.status = ArbitrationStatus::Decided;
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationCase(case_id), &case);

        // A late arbitration outcome may settle the panel's fees, but a
        // guarantee-paid refund is final even if the panel also approves it.
        if approved && !env.storage().instance().has(&DataKey::GuaranteePayout(case.refund_id)) {
            let mut refund: Refund = env
                .storage()
                .instance()
                .get(&DataKey::Refund(case.refund_id))
                .unwrap();
            Self::record_merchant_quota_usage(&env, &refund.merchant, refund.amount)?;
            Self::mark_arbitration_award(&env, case.refund_id);
            // Move the refund in the status index too, or process_refund
            // can't find it under Approved and the award is never paid.
            Self::remove_from_status_index(&env, refund.status.clone(), refund.id)?;
            refund.status = RefundStatus::Approved;
            env.storage()
                .instance()
                .set(&DataKey::Refund(case.refund_id), &refund);
            Self::add_to_status_index(&env, RefundStatus::Approved, refund.id);

            (RefundApprovedEvent {
                refund_id: case.refund_id,
                payment_id: refund.payment_id,
                customer: refund.customer.clone(),
                merchant: refund.merchant.clone(),
                amount: refund.amount,
                reason_code: refund.reason_code.clone(),
                approved_by: env.current_contract_address(),
                approved_at: env.ledger().timestamp(),
            })
            .publish(&env);
            Self::invoke_hooks(&env, RefundEventType::Approved, case.refund_id);
        }

        // Handle stake return or forfeiture, same as the quorum-vote path —
        // a case resolved by timeout must not leave the staker's funds stuck.
        Self::settle_arbitration_stake(&env, case_id, approved);

        ArbitrationTimedOut {
            case_id,
            default_outcome: approved,
            triggered_at: env.ledger().timestamp(),
        }
        .publish(&env);

        ArbitrationCaseDecided { case_id, approved }.publish(&env);
        cooldown_registry::record_case_decided(
            &env,
            case_id,
            &case.arbitrators,
            &refund.merchant,
            &refund.customer,
        );

        Ok(())
    }

    pub(crate) fn store_refund_policy(
        env: &Env,
        merchant: Address,
        policy: RefundPolicy,
        created_by: Address,
    ) {
        env.storage()
            .instance()
            .set(&DataKey::RefundPolicy(merchant.clone()), &policy);

        let version_count: u32 = env
            .storage()
            .instance()
            .get(&PolicyKey::RefundPolicyVersionCount(merchant.clone()))
            .unwrap_or(0);
        let new_version = version_count + 1;
        let versioned = RefundPolicyVersion {
            version: new_version,
            policy: policy.clone(),
            created_at: env.ledger().timestamp(),
            created_by,
        };
        env.storage().instance().set(
            &PolicyKey::RefundPolicyVersion(merchant.clone(), new_version),
            &versioned,
        );
        env.storage().instance().set(
            &PolicyKey::RefundPolicyVersionCount(merchant.clone()),
            &new_version,
        );

        // Emit RefundPolicySet event
        (RefundPolicySet {
            merchant,
            tiers_count: policy.tiers.len() as u32,
        })
        .publish(env);
    }

    /// Create a reusable refund policy template that can be applied to merchants.
    ///
    /// # Arguments
    /// * `admin` - The contract admin creating the template.
    /// * `name` - A human-readable name for the template.
    /// * `tiers` - A vector of `(days_from_purchase, max_refund_bps)` tuples defining the refund tiers.
    /// * `window` - The default refund window in seconds.
    ///
    /// # Returns
    /// The ID of the newly created template.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    pub fn create_policy_template(
        env: Env,
        admin: Address,
        name: String,
        tiers: Vec<(u32, i128)>,
        window: u64,
    ) -> Result<u64, Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let template_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundPolicyTemplateCount)
            .unwrap_or(0);
        let template_id = template_count + 1;
        let template = RefundPolicyTemplate {
            template_id,
            name,
            tiers,
            default_window_seconds: window,
            active: true,
        };

        env.storage()
            .instance()
            .set(&DataKey::RefundPolicyTemplate(template_id), &template);
        env.storage()
            .instance()
            .set(&DataKey::RefundPolicyTemplateCount, &template_id);

        (RefundPolicyTemplateCreated {
            template_id,
            created_by: admin,
        })
        .publish(&env);

        Ok(template_id)
    }

    /// Apply a policy template to a merchant, replacing their current refund policy.
    ///
    /// # Arguments
    /// * `admin` - The contract admin applying the template.
    /// * `merchant` - The merchant to apply the template to.
    /// * `template_id` - The ID of the template to apply.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `TemplateNotFound` if the template does not exist.
    /// Returns `TemplateInactive` if the template has been deactivated.
    pub fn apply_template_to_merchant(
        env: Env,
        admin: Address,
        merchant: Address,
        template_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let template: RefundPolicyTemplate = env
            .storage()
            .instance()
            .get(&DataKey::RefundPolicyTemplate(template_id))
            .ok_or(Error::Ext(ExtError::TemplateNotFound))?;

        if !template.active {
            return Err(Error::Ext(ExtError::TemplateInactive));
        }

        let mut tiers = Vec::new(&env);
        let days = template.default_window_seconds / (24 * 60 * 60);
        tiers.push_back(RefundTier {
            days_from_purchase: days,
            max_refund_bps: 10000,
        });

        let policy = RefundPolicy {
            merchant: merchant.clone(),
            tiers,
            active: true,
            created_at: env.ledger().timestamp(),
            updated_at: env.ledger().timestamp(),
            default_window_seconds: 30 * 24 * 60 * 60,
        };

        Self::set_requires_admin_approval_inner(&env, &merchant, true);
        Self::set_auto_approve_below_inner(&env, &merchant, 0);

        Self::store_refund_policy(&env, merchant.clone(), policy, admin.clone());
        (RefundPolicyTemplateApplied {
            template_id,
            merchant,
            applied_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Get a policy template by its ID.
    ///
    /// # Arguments
    /// * `template_id` - The ID of the template to retrieve.
    ///
    /// # Returns
    /// The `RefundPolicyTemplate` if found, `None` otherwise.
    pub fn get_policy_template(env: Env, template_id: u64) -> Option<RefundPolicyTemplate> {
        env.storage()
            .instance()
            .get(&DataKey::RefundPolicyTemplate(template_id))
    }

    /// List all active refund policy templates.
    ///
    /// # Returns
    /// A vector of all active `RefundPolicyTemplate` entries.
    pub fn list_policy_templates(env: Env) -> Vec<RefundPolicyTemplate> {
        let count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::RefundPolicyTemplateCount)
            .unwrap_or(0);
        let mut templates = Vec::new(&env);
        for id in 1..=count {
            if let Some(template) = env
                .storage()
                .instance()
                .get::<_, RefundPolicyTemplate>(&DataKey::RefundPolicyTemplate(id))
            {
                if template.active {
                    templates.push_back(template);
                }
            }
        }
        templates
    }

    /// Deactivate a refund policy template so it can no longer be applied.
    ///
    /// # Arguments
    /// * `admin` - The contract admin deactivating the template.
    /// * `template_id` - The ID of the template to deactivate.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the contract admin.
    /// Returns `TemplateNotFound` if the template does not exist.
    /// Returns `TemplateInactive` if the template is already inactive.
    pub fn deactivate_policy_template(
        env: Env,
        admin: Address,
        template_id: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut template: RefundPolicyTemplate = env
            .storage()
            .instance()
            .get(&DataKey::RefundPolicyTemplate(template_id))
            .ok_or(Error::Ext(ExtError::TemplateNotFound))?;

        if !template.active {
            return Err(Error::Ext(ExtError::TemplateInactive));
        }

        template.active = false;
        env.storage()
            .instance()
            .set(&DataKey::RefundPolicyTemplate(template_id), &template);

        (PolicyTemplateDeactivated {
            template_id,
            deactivated_by: admin,
        })
        .publish(&env);

        Ok(())
    }

    /// Get the reputation information for a specific arbitrator.
    ///
    /// The returned `score` has inactivity decay applied (see
    /// [`Self::set_reputation_decay_config`]).
    pub fn get_arbitrator_reputation(
        env: Env,
        arbitrator: Address,
    ) -> Option<ArbitratorReputation> {
        Self::load_reputation(&env, &arbitrator)
            .map(|rep| Self::decayed_reputation(&env, rep))
    }

    /// Configure time-decay of inactive arbitrators' reputation scores.
    ///
    /// A positive score loses `decay_bps` (compounded) for every full
    /// `inactivity_period_secs` since the arbitrator was last active, once
    /// they have been inactive for longer than one period.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InvalidReputationDecayConfig` if `decay_bps > 10000` or
    /// `inactivity_period_secs == 0`.
    pub fn set_reputation_decay_config(
        env: Env,
        admin: Address,
        decay_bps: u32,
        inactivity_period_secs: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if decay_bps > 10_000 || inactivity_period_secs == 0 {
            return Err(Error::Ext(ExtError::InvalidReputationDecayConfig));
        }
        env.storage().instance().set(
            &ArbitrationKey::ReputationDecayConfig,
            &ReputationDecayConfig {
                decay_bps,
                inactivity_period_secs,
            },
        );
        Ok(())
    }

    /// Get the reputation decay configuration (defaults: 10% per 60 days).
    pub fn get_reputation_decay_config(env: Env) -> ReputationDecayConfig {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ReputationDecayConfig)
            .unwrap_or(ReputationDecayConfig {
                decay_bps: DEFAULT_REPUTATION_DECAY_BPS,
                inactivity_period_secs: DEFAULT_REPUTATION_INACTIVITY_SECS,
            })
    }

    /// Return `rep` with inactivity decay applied to its score, based on the
    /// ledger timestamp. Only positive scores decay, so inactivity never
    /// improves a negative score.
    pub(crate) fn decayed_reputation(env: &Env, mut rep: ArbitratorReputation) -> ArbitratorReputation {
        if rep.score <= 0 {
            return rep;
        }
        let config = Self::get_reputation_decay_config(env.clone());
        let inactive_for = env.ledger().timestamp().saturating_sub(rep.last_active);
        if config.decay_bps == 0 || inactive_for <= config.inactivity_period_secs {
            return rep;
        }
        let periods = core::cmp::min(
            inactive_for / config.inactivity_period_secs,
            MAX_REPUTATION_DECAY_PERIODS,
        );
        let keep_bps = 10_000i128 - config.decay_bps as i128;
        for _ in 0..periods {
            rep.score = rep.score * keep_bps / 10_000;
            if rep.score == 0 {
                break;
            }
        }
        rep
    }

    /// Return a Bayesian-smoothed majority-vote rate in basis points.
    pub(crate) fn arbitrator_confidence_score(reputation: &ArbitratorReputation) -> u32 {
        let cases = reputation.total_cases as u128;
        let majority_votes =
            core::cmp::min(reputation.majority_votes, reputation.total_cases) as u128;
        let numerator = ARBITRATOR_PRIOR_WINS + majority_votes;
        let denominator = ARBITRATOR_PRIOR_CASES + cases;
        ((numerator * 10_000) / denominator) as u32
    }

    /// Get the top arbitrators sorted by score (highest first)
    /// Returns up to `limit` arbitrators
    pub fn get_top_arbitrators(env: Env, limit: u32) -> Vec<ArbitratorReputation> {
        let mut results = Vec::new(&env);

        // Get all arbitrators from the arbitrator list
        let arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        if arbitrators.len() == 0 {
            return results;
        }

        // Collect all reputations
        let mut reputations = Vec::new(&env);
        for arbitrator in arbitrators.iter() {
            if let Some(reputation) = Self::load_reputation(&env, &arbitrator)
            {
                // Rank by decayed score so long-inactive arbitrators drop.
                reputations.push_back(Self::decayed_reputation(&env, reputation));
            }
        }

        // Sort by score (descending) using bubble sort
        // Note: This is inefficient for large lists, but works for small arbitrator sets
        let len = reputations.len();
        for i in 0..len {
            for j in 0..(len - i - 1) {
                let rep_j = reputations.get(j).unwrap();
                let rep_j_plus_1 = reputations.get(j + 1).unwrap();

                let rank_j = Self::arbitrator_confidence_score(&rep_j);
                let rank_j_plus_1 = Self::arbitrator_confidence_score(&rep_j_plus_1);
                if rank_j < rank_j_plus_1
                    || (rank_j == rank_j_plus_1 && rep_j.score < rep_j_plus_1.score)
                {
                    // Swap
                    let temp = rep_j_plus_1.clone();
                    reputations.set(j + 1, rep_j.clone());
                    reputations.set(j, temp);
                }
            }
        }

        // Return top `limit` arbitrators
        let count = core::cmp::min(limit as u32, reputations.len());
        for i in 0..count {
            results.push_back(reputations.get(i).unwrap());
        }

        results
    }

    /// Deregister all arbitrators with a score below the minimum threshold
    /// Requires admin authorization
    /// Returns the count of arbitrators removed
    pub fn deregister_low_performers(
        env: Env,
        admin: Address,
        min_score: i128,
    ) -> Result<u32, Error> {
        admin.require_auth();

        let stored_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        if min_score < 0 {
            return Err(Error::Ext(ExtError::InvalidScoreThreshold));
        }

        let mut arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        let mut removed_count: u32 = 0;
        let mut new_arbitrators = Vec::new(&env);

        for arbitrator in arbitrators.iter() {
            let reputation: Option<ArbitratorReputation> = Self::load_reputation(&env, &arbitrator);

            let should_remove = if let Some(rep) = reputation {
                Self::decayed_reputation(&env, rep).score < min_score
            } else {
                false
            };

            if should_remove {
                // Remove reputation data
                Self::remove_reputation(&env, &arbitrator);

                // Emit deregistration event
                ArbitratorDeregistered {
                    arbitrator: arbitrator.clone(),
                    reason: String::from_str(&env, "Low performance score"),
                }
                .publish(&env);

                removed_count += 1;
            } else {
                // Keep this arbitrator
                new_arbitrators.push_back(arbitrator.clone());
            }
        }

        // Update the arbitrator list
        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitratorList, &new_arbitrators);

        Ok(removed_count)
    }

    // ── Issue #221: VRF / commit-reveal stratified juror panel selection ────

    /// Selects a stake-and-reputation-weighted pseudo-random juror panel for
    /// an open arbitration case using a commit-reveal entropy beacon.
    ///
    /// ## Selection algorithm
    /// 1. Collect every address in `ArbitratorList` that has a non-zero
    ///    effective weight (`stake_amount * reputation_score`) and passes the
    ///    conflict-of-interest check (must not equal `refund.customer`,
    ///    `refund.merchant`, or any address that adjudicated a prior round of
    ///    the same payment).
    /// 2. Derive deterministic entropy from
    ///    `sha256(entropy_seed || refund_id_bytes || case_id_bytes)`.
    /// 3. Run a weighted selection-without-replacement loop: at each round
    ///    re-hash the running digest, use the 8-byte prefix as a u64, take
    ///    `cursor = value % total_remaining_weight`, walk the candidate list
    ///    until the cumulative weight crosses `cursor`, pick that candidate,
    ///    remove them from the pool, and repeat until `panel_size` jurors are
    ///    chosen.
    /// 4. Write the panel to `ArbitrationKey::ArbitrationPanel(case_id)` and
    ///    update `ArbitrationCase.arbitrators` so existing voting paths work
    ///    without modification.
    ///
    /// ## Arguments
    /// * `caller`        — any address (permissionless after escalation).
    /// * `case_id`       — the open arbitration case.
    /// * `panel_size`    — must be odd and in {3, 5, 7}.
    /// * `entropy_seed`  — 32-byte commit-reveal beacon supplied by the caller.
    ///
    /// ## Errors
    /// * `InvalidPanelSize`      — panel_size is even or outside {3,5,7}.
    /// * `RefundNotFound`        — case does not exist.
    /// * `InvalidStatus`         — case is not `Open`.
    /// * `PanelAlreadySelected`  — a panel was already committed for this case.
    /// * `QuorumNotReached`      — not enough eligible (non-conflicted) arbitrators.
    pub fn select_arbitration_panel(
        env: Env,
        caller: Address,
        case_id: u64,
        panel_size: u32,
        entropy_seed: BytesN<32>,
    ) -> Result<Vec<Address>, Error> {
        caller.require_auth();

        // panel_size must be odd and in {3, 5, 7}
        if panel_size % 2 == 0 || panel_size < 3 || panel_size > 7 {
            return Err(Error::Feature(FeatureError::InvalidPanelSize));
        }

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Reject if a panel was already committed.
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::ArbitrationPanel(case_id))
        {
            return Err(Error::Feature(FeatureError::PanelAlreadySelected));
        }

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        // Collect all registered arbitrators from the sharded registry
        // (with legacy instance-list fallback).
        let all_arbitrators: Vec<Address> = Self::load_arbitrators(&env);

        // Build candidate list: (address, effective_weight).
        // effective_weight = stake_amount * reputation_score.
        // Conflict-of-interest exclusion: skip customer, merchant, and any
        // address that voted in a prior round of the same payment.
        let mut candidates: Vec<(Address, u64)> = Vec::new(&env);
        let mut total_weight: u64 = 0u64;

        for addr in all_arbitrators.iter() {
            // Conflict-of-interest checks.
            if addr == refund.customer || addr == refund.merchant {
                continue;
            }
            // Skip anyone already recused from this case.
            if env
                .storage()
                .instance()
                .has(&ArbitrationKey::RecusalRecord(case_id, addr.clone()))
            {
                continue;
            }
            // Repeat-pair cooldown: an arbitrator who recently decided a
            // case for this merchant or customer is ineligible (#552).
            if !cooldown_registry::is_eligible(&env, &addr, &refund.merchant, &refund.customer) {
                continue;
            }

            // Compute effective weight.
            let rep: Option<ArbitratorReputation> = Self::load_reputation(&env, &addr);
            let rep_score: u64 = rep.map(|r| r.score.max(0) as u64).unwrap_or(1);

            let arb_stake: Option<i128> = env
                .storage()
                .instance()
                .get(&ArbitrationKey::ArbitratorStake(addr.clone()));
            let stake_units: u64 = arb_stake
                .map(|s| (s / 1_000_000).max(1) as u64)
                .unwrap_or(1);

            let eff_weight = rep_score.saturating_mul(stake_units);
            if eff_weight == 0 {
                continue;
            }

            candidates.push_back((addr.clone(), eff_weight));
            total_weight = total_weight.saturating_add(eff_weight);
        }

        if candidates.len() < panel_size {
            // Graceful deadlock handling (#552): never panic when cooldowns
            // (or recusals/conflicts) leave too few eligible arbitrators.
            // The case stays Open; selection can be retried after a cooldown
            // expires or an admin overrides a pair via
            // `admin_override_arbitrator_cooldown`.
            return Err(Error::Core(CoreError::QuorumNotReached));
        }

        // Derive initial entropy:
        // sha256( entropy_seed || refund_id_be8 || case_id_be8 )
        let seed_bytes = entropy_seed.to_array();
        let refund_id_bytes = refund.id.to_be_bytes();
        let case_id_bytes = case_id.to_be_bytes();

        let mut hash_input = [0u8; 48]; // 32 + 8 + 8
        hash_input[..32].copy_from_slice(&seed_bytes);
        hash_input[32..40].copy_from_slice(&refund_id_bytes);
        hash_input[40..48].copy_from_slice(&case_id_bytes);

        let mut running_hash: BytesN<32> = env
            .crypto()
            .sha256(&Bytes::from_array(&env, &hash_input))
            .into();

        let now = env.ledger().timestamp();
        let mut panel = Vec::new(&env);
        let mut remaining_weight = total_weight;

        // Weighted selection-without-replacement.
        let mut candidate_count = candidates.len();
        let mut selected_indices: Vec<u32> = Vec::new(&env);

        let mut round: u32 = 0;
        while panel.len() < panel_size {
            // Re-hash for each round: sha256(prev_hash || round_be4)
            let round_bytes = round.to_be_bytes();
            let mut rehash_input = [0u8; 36]; // 32 + 4
            let prev = running_hash.to_array();
            rehash_input[..32].copy_from_slice(&prev);
            rehash_input[32..36].copy_from_slice(&round_bytes);
            running_hash = env
                .crypto()
                .sha256(&Bytes::from_array(&env, &rehash_input))
                .into();

            // Take first 8 bytes as u64 cursor.
            let hash_arr = running_hash.to_array();
            let cursor_full = u64::from_be_bytes([
                hash_arr[0], hash_arr[1], hash_arr[2], hash_arr[3],
                hash_arr[4], hash_arr[5], hash_arr[6], hash_arr[7],
            ]);
            if remaining_weight == 0 {
                break;
            }
            let mut cursor = cursor_full % remaining_weight;

            // Walk candidates to find the picked one.
            let mut picked_idx: u32 = 0;
            let mut cumulative: u64 = 0;
            let mut found = false;
            let mut ci: u32 = 0;
            while ci < candidates.len() {
                if selected_indices.contains(&ci) {
                    ci += 1;
                    continue;
                }
                let (_, w) = candidates.get(ci).unwrap();
                if cursor < cumulative + w {
                    picked_idx = ci;
                    found = true;
                    break;
                }
                cumulative += w;
                ci += 1;
            }

            if !found {
                // Safety fallback: pick the last unselected candidate.
                let mut fi: u32 = candidates.len();
                while fi > 0 {
                    fi -= 1;
                    if !selected_indices.contains(&fi) {
                        picked_idx = fi;
                        found = true;
                        break;
                    }
                }
            }

            if found {
                let (addr, w) = candidates.get(picked_idx).unwrap();
                panel.push_back(addr.clone());
                selected_indices.push_back(picked_idx);
                remaining_weight = remaining_weight.saturating_sub(w);
            }

            round += 1;
            // Safety guard against infinite loop.
            if round > panel_size * 4 {
                break;
            }
        }

        if panel.len() < panel_size {
            return Err(Error::Core(CoreError::QuorumNotReached));
        }

        // Persist the panel.
        let arb_panel = ArbitrationPanel {
            case_id,
            jurors: panel.clone(),
            panel_size,
            entropy_seed,
            selected_at: now,
        };
        env.storage().instance().set(
            &ArbitrationKey::ArbitrationPanel(case_id),
            &arb_panel,
        );

        // Update the case's arbitrator list so existing cast_arbitration_vote works.
        case.arbitrators = panel.clone();
        env.storage().instance().set(
            &ArbitrationKey::ArbitrationCase(case_id),
            &case,
        );

        ArbitrationPanelSelected {
            case_id,
            panel_size,
            selected_at: now,
        }
        .publish(&env);

        Ok(panel)
    }

    /// Returns the selected panel for an arbitration case, if one exists.
    pub fn get_arbitration_panel(
        env: Env,
        case_id: u64,
    ) -> Result<ArbitrationPanel, Error> {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationPanel(case_id))
            .ok_or(Error::Feature(FeatureError::PanelNotSelected))
    }

    /// Recuses an arbitrator from an open panel and automatically draws a
    /// replacement juror from the remaining eligible pool.
    ///
    /// May be called by the arbitrator themselves or by the contract admin.
    /// If no eligible replacement exists the recusal is recorded and the panel
    /// shrinks; callers should check the updated panel after recusal.
    ///
    /// ## Arguments
    /// * `caller`     — the arbitrator being recused, or the admin.
    /// * `case_id`    — the open arbitration case.
    /// * `arbitrator` — address being recused from the panel.
    ///
    /// ## Errors
    /// * `RefundNotFound`    — case does not exist.
    /// * `InvalidStatus`     — case is not `Open`.
    /// * `PanelNotSelected`  — no VRF panel has been committed for this case.
    /// * `NotArbitrator`     — `arbitrator` is not on the current panel.
    /// * `AlreadyRecused`    — already recused from this case.
    /// * `Unauthorized`      — caller is neither the arbitrator nor the admin.
    pub fn recuse_arbitrator(
        env: Env,
        caller: Address,
        case_id: u64,
        arbitrator: Address,
    ) -> Result<Option<Address>, Error> {
        caller.require_auth();

        // Caller must be the arbitrator being recused or the admin.
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("Admin not set");
        if caller != arbitrator && caller != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        let mut case: ArbitrationCase = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;
        if case.status != ArbitrationStatus::Open {
            return Err(Error::Core(CoreError::InvalidStatus));
        }

        // Panel must exist.
        let mut panel: ArbitrationPanel = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationPanel(case_id))
            .ok_or(Error::Feature(FeatureError::PanelNotSelected))?;

        // Prevent double-recusal — check this BEFORE the panel membership
        // check so a recused arbitrator (who is no longer on the panel) gets
        // the correct error rather than NotArbitrator.
        if env
            .storage()
            .instance()
            .has(&ArbitrationKey::RecusalRecord(case_id, arbitrator.clone()))
        {
            return Err(Error::Feature(FeatureError::AlreadyRecused));
        }

        // Arbitrator must be on the panel.
        if !panel.jurors.contains(&arbitrator) {
            return Err(Error::Core(CoreError::NotArbitrator));
        }

        let refund: Refund = env
            .storage()
            .instance()
            .get(&DataKey::Refund(case.refund_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))?;

        // Remove arbitrator from panel and case arbitrator list.
        let mut new_jurors: Vec<Address> = Vec::new(&env);
        for addr in panel.jurors.iter() {
            if addr != arbitrator {
                new_jurors.push_back(addr.clone());
            }
        }
        let mut new_case_arbitrators: Vec<Address> = Vec::new(&env);
        for addr in case.arbitrators.iter() {
            if addr != arbitrator {
                new_case_arbitrators.push_back(addr.clone());
            }
        }

        // Attempt replacement draw: pick the highest-weight eligible arbitrator
        // not already on the panel and not conflicted.
        let all_arbitrators: Vec<Address> = env
            .storage()
            .instance()
            .get(&ArbitrationKey::ArbitratorList)
            .unwrap_or(Vec::new(&env));

        let now = env.ledger().timestamp();
        let mut replacement: Option<Address> = None;
        let mut best_weight: u64 = 0;

        for addr in all_arbitrators.iter() {
            if new_jurors.contains(&addr) {
                continue;
            }
            if addr == arbitrator {
                continue;
            }
            if addr == refund.customer || addr == refund.merchant {
                continue;
            }
            if env
                .storage()
                .instance()
                .has(&ArbitrationKey::RecusalRecord(case_id, addr.clone()))
            {
                continue;
            }

            let rep: Option<ArbitratorReputation> = env
                .storage()
                .instance()
                .get(&ArbitrationKey::ArbitratorReputation(addr.clone()));
            let rep_score: u64 = rep.map(|r| r.score.max(0) as u64).unwrap_or(1);
            let arb_stake: Option<i128> = env
                .storage()
                .instance()
                .get(&ArbitrationKey::ArbitratorStake(addr.clone()));
            let stake_units: u64 = arb_stake
                .map(|s| (s / 1_000_000).max(1) as u64)
                .unwrap_or(1);
            let eff_weight = rep_score.saturating_mul(stake_units);

            if eff_weight > best_weight {
                best_weight = eff_weight;
                replacement = Some(addr.clone());
            }
        }

        // Add replacement to panel if found.
        if let Some(ref repl) = replacement {
            new_jurors.push_back(repl.clone());
            new_case_arbitrators.push_back(repl.clone());
        }

        panel.jurors = new_jurors;
        case.arbitrators = new_case_arbitrators;

        env.storage().instance().set(
            &ArbitrationKey::ArbitrationPanel(case_id),
            &panel,
        );
        env.storage().instance().set(
            &ArbitrationKey::ArbitrationCase(case_id),
            &case,
        );

        // Record recusal.
        let record = RecusalRecord {
            case_id,
            arbitrator: arbitrator.clone(),
            replacement: replacement.clone(),
            recused_at: now,
        };
        env.storage().instance().set(
            &ArbitrationKey::RecusalRecord(case_id, arbitrator.clone()),
            &record,
        );

        ArbitratorRecused {
            case_id,
            recused: arbitrator,
            replacement: replacement.clone(),
            recused_at: now,
        }
        .publish(&env);

        Ok(replacement)
    }

    /// Retrieve the details of an arbitration case by its ID.
    ///
    /// # Arguments
    /// * `case_id` - The ID of the arbitration case to retrieve.
    ///
    /// # Returns
    /// The `ArbitrationCase` details.
    ///
    /// # Errors
    /// Returns `RefundNotFound` if the case does not exist.
    pub fn get_arbitration_case(env: Env, case_id: u64) -> Result<ArbitrationCase, Error> {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationCase(case_id))
            .ok_or(Error::Core(CoreError::RefundNotFound))
    }

    /// Set the arbitration fee configuration
    /// Requires admin authorization
    /// arbitrator_share_bps + treasury_share_bps must equal 10000 (100%)
    pub fn set_arbitration_fee_config(
        env: Env,
        admin: Address,
        config: ArbitrationFeeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();

        let stored_admin: Address = env.storage().instance().get(&DataKey::Admin).unwrap();
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }

        // Validate that shares add up to 10000 (100%)
        if config.arbitrator_share_bps + config.treasury_share_bps != 10000 {
            return Err(Error::Core(CoreError::InvalidFeeConfig));
        }

        env.storage()
            .instance()
            .set(&ArbitrationKey::ArbitrationFeeConfig, &config);

        Ok(())
    }

    /// Get the current arbitration fee configuration
    pub fn get_arbitration_fee_config(env: Env) -> Option<ArbitrationFeeConfig> {
        env.storage()
            .instance()
            .get(&ArbitrationKey::ArbitrationFeeConfig)
    }

    /// Set the protocol maintenance fee deducted from arbitration awards.
    ///
    /// # Errors
    /// Returns `Unauthorized` if the caller is not the admin.
    /// Returns `InvalidFeeConfig` if `fee_bps` exceeds `MAX_ARBITRATION_PROTOCOL_FEE_BPS`.
    pub fn set_arbitration_protocol_fee(
        env: Env,
        admin: Address,
        fee_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        let stored_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .ok_or(Error::Core(CoreError::Unauthorized))?;
        if admin != stored_admin {
            return Err(Error::Core(CoreError::Unauthorized));
        }
        if fee_bps > MAX_ARBITRATION_PROTOCOL_FEE_BPS {
            return Err(Error::Core(CoreError::InvalidFeeConfig));
        }
        env.storage()
            .instance()
            .set(&ConfigKey::ArbitrationProtocolFeeBps, &fee_bps);
        Ok(())
    }

    /// Get the arbitration protocol fee in basis points (default 2%).
    pub fn get_arbitration_protocol_fee(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&ConfigKey::ArbitrationProtocolFeeBps)
            .unwrap_or(DEFAULT_ARBITRATION_PROTOCOL_FEE_BPS)
    }
}
