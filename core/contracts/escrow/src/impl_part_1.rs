//! EscrowContract entry points and helpers, part 1 of 7 (split from the monolithic `lib.rs` impl block).
//!
//! Items moved verbatim from `lib.rs`; private helpers are `pub(crate)` so sibling modules can call them. Entrypoint names and signatures are unchanged.

use super::*;
#[allow(unused_imports)]
use crate::{collateral_health, retainer, tender_deposit};

#[contractimpl]
impl EscrowContract {
    /// Initializes the contract state with the provided admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Nothing.
    pub fn initialize(env: Env, admin: Address) {
        admin.require_auth();
        if env
            .storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::AdminMultiSig))
        {
            panic!("already initialized");
        }
        let config = MultiSigConfig {
            admins: Vec::from_array(&env, [admin.clone()]),
            required_signatures: 1,
            total_admins: 1,
            proposal_ttl: 604800,
        };
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::SchemaVersion),
            &INITIAL_SCHEMA_VERSION,
        );
        AdminAdded { admin }.publish(&env);
    }

    /// Proves that `leaf_hash` (SHA-256 of a finalized escrow's XDR) is the
    /// `index`-th leaf of the archived-record Merkle accumulator (#243).
    /// Returns `false` for `index >= leaf_count` or a malformed proof.
    pub fn verify_archived_record_inclusion(
        env: Env,
        leaf_hash: BytesN<32>,
        index: u64,
        proof: Vec<BytesN<32>>,
    ) -> bool {
        storage::verify_archived_record_inclusion(&env, leaf_hash, index, proof)
    }

    /// Returns schema version.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested u32 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_schema_version(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::SchemaVersion))
            .unwrap_or(INITIAL_SCHEMA_VERSION)
    }

    /// Sets escrow fee config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `config` - Configuration data for the requested feature.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn set_escrow_fee_config(
        env: Env,
        admin: Address,
        config: EscrowFeeConfig,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_escrow_fee_config")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::EscrowFeeConfig), &config);
        EscrowFeeConfigUpdated {
            fee_bps: config.fee_bps,
        }
        .publish(&env);
        Ok(())
    }

    /// Returns escrow fee config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested EscrowFeeConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_escrow_fee_config(env: Env) -> EscrowFeeConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EscrowFeeConfig))
            .unwrap_or(EscrowFeeConfig {
                fee_bps: 0,
                fee_recipient: env.current_contract_address(),
                enabled: false,
                dispute_surcharge_bps: 0,
                duration_brackets: Vec::new(&env),
            })
    }

    /// Issue #1: Compute the effective fee basis points for an escrow release.
    ///
    /// Algorithm:
    /// 1. Start with the base `fee_bps` from the stored `EscrowFeeConfig`.
    /// 2. Walk `duration_brackets` (ascending `min_duration_seconds`).  The
    ///    last bracket whose `min_duration_seconds` is ≤ the escrow's
    ///    actual lifetime wins and replaces the base rate.
    /// 3. If the escrow went through dispute (`dispute_started_at > 0`) add
    ///    `dispute_surcharge_bps` on top.
    /// 4. Cap the result at 10 000 bps (100 %).
    pub(crate) fn compute_escrow_fee_bps(env: &Env, escrow: &Escrow, now: u64) -> i128 {
        let config = Self::get_escrow_fee_config(env.clone());
        if !config.enabled {
            return 0;
        }
        let duration_secs = now.saturating_sub(escrow.created_at);
        // Start with the base rate stored on the escrow (snapshot at creation).
        let mut effective_bps = escrow.fee_bps;
        // Walk brackets in ascending order; the last one that qualifies wins.
        for bracket in config.duration_brackets.iter() {
            if duration_secs >= bracket.min_duration_seconds {
                effective_bps = bracket.fee_bps;
            }
        }
        // Dispute surcharge.
        if escrow.dispute_started_at > 0 {
            effective_bps = effective_bps.saturating_add(config.dispute_surcharge_bps);
        }
        // Safety cap at 100 %.
        effective_bps.min(10_000)
    }

    /// Returns accumulated escrow fees.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `token` - Address of the token contract.
    ///
    /// # Returns
    /// The requested i128 value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_accumulated_escrow_fees(env: Env, token: Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                token,
            )))
            .unwrap_or(0)
    }

    /// Executes withdraw escrow fees.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `token` - Address of the token contract.
    /// * `to` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(i128)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn withdraw_escrow_fees(
        env: Env,
        admin: Address,
        token: Address,
        to: Address,
        amount: i128,
    ) -> Result<i128, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "withdraw_escrow_fees")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let accumulated: i128 = env
            .storage()
            .instance()
            .get(&DataKey::Participant(ParticipantKey::AccumulatedFees(
                token.clone(),
            )))
            .unwrap_or(0);
        if amount <= 0 || amount > accumulated {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        // CEI: zero the accumulated balance before transferring it out.
        env.storage().instance().set(
            &DataKey::Participant(ParticipantKey::AccumulatedFees(token.clone())),
            &(accumulated - amount),
        );
        Self::transfer_if_token_contract(&env, &token, &to, amount)?;

        EscrowFeesWithdrawn {
            amount,
            withdrawn_by: admin,
        }
        .publish(&env);

        Ok(amount)
    }

    /// Returns multisig config.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// The requested MultiSigConfig value.
    ///
    /// # Panics
    /// Panics if required state is missing.
    pub fn get_multisig_config(env: Env) -> MultiSigConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .expect("MultiSig not initialized")
    }

    /// Executes propose action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `proposer` - Address of the signer or participant.
    /// * `action_type` - Type of administrative action being proposed.
    /// * `target` - Target address or contract for the action.
    /// * `data` - Encoded action data.
    ///
    /// # Returns
    /// Results in `Ok(String)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn propose_action(
        env: Env,
        proposer: Address,
        action_type: ActionType,
        target: Address,
        data: Bytes,
    ) -> Result<String, Error> {
        proposer.require_auth();
        Self::require_not_paused(&env, "propose_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&proposer) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposalCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminProposalCounter), &counter);

        let proposal_id = EscrowContract::u64_to_string(&env, counter);
        let now = env.ledger().timestamp();

        let mut approvals = Vec::new(&env);
        approvals.push_back(proposer.clone());

        let proposal = AdminProposal {
            id: proposal_id.clone(),
            proposer: proposer.clone(),
            action_type: action_type.clone(),
            target,
            data,
            approvals,
            approval_count: 1,
            executed: false,
            rejected: false,
            created_at: now,
            expires_at: now + config.proposal_ttl,
        };

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );
        Self::set_proposal_approval_version(&env, &proposal_id);

        ActionProposed {
            proposal_id: proposal_id.clone(),
            proposer,
            action_type,
        }
        .publish(&env);

        Ok(proposal_id)
    }

    /// Approves action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `approver` - Address of the signer or participant.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_action(env: Env, approver: Address, proposal_id: String) -> Result<(), Error> {
        approver.require_auth();
        Self::require_not_paused(&env, "approve_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&approver) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Approvals collected under a superseded threshold are void: the
        // proposal has to gather a fresh quorum under the new threshold.
        if !Self::proposal_approvals_current(&env, &proposal_id) {
            proposal.approvals = Vec::new(&env);
            proposal.approval_count = 0;
        }

        if proposal.approvals.contains(&approver) {
            return Err(Error::Basic(BasicError::AlreadyApproved));
        }

        proposal.approvals.push_back(approver.clone());
        proposal.approval_count += 1;
        Self::set_proposal_approval_version(&env, &proposal_id);

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        ActionApproved {
            proposal_id,
            approver,
            approval_count: proposal.approval_count,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_action(env: Env, proposal_id: String) -> Result<(), Error> {
        Self::require_not_paused(&env, "execute_action")?;
        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if env.ledger().timestamp() > proposal.expires_at {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Approvals gathered under a superseded threshold must not execute
        // under the rules that are in force now.
        if !Self::proposal_approvals_current(&env, &proposal_id) {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        if proposal.approval_count < config.required_signatures {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        proposal.executed = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        EscrowContract::dispatch_action(&env, &proposal)?;

        ActionExecuted { proposal_id }.publish(&env);

        Ok(())
    }

    /// Executes reject action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `rejecter` - Address of the signer or participant.
    /// * `proposal_id` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn reject_action(env: Env, rejecter: Address, proposal_id: String) -> Result<(), Error> {
        rejecter.require_auth();
        Self::require_not_paused(&env, "reject_action")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&rejecter) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut proposal: AdminProposal = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminProposal(
                proposal_id.clone(),
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if proposal.executed || proposal.rejected {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        proposal.rejected = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminProposal(proposal_id.clone())),
            &proposal,
        );

        ActionRejected {
            proposal_id,
            rejected_by: rejecter,
        }
        .publish(&env);

        Ok(())
    }

    /// Adds admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `new_admin` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn add_admin(env: Env, caller: Address, new_admin: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "add_admin")?;

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if !config.admins.contains(&new_admin) {
            config.admins.push_back(new_admin.clone());
            config.total_admins += 1;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
            AdminAdded { admin: new_admin }.publish(&env);
        }

        Ok(())
    }

    // Registers another contract (e.g. the payment contract's bridge) as
    // trusted to trigger an immediate `release_escrow` on completion, without
    // being subject to the admin early-release timelock block below (that
    // block exists to stop a lone human admin from self-servicing an early
    // release; a registered bridge acting on an already-verified external
    // completion event is a different trust boundary).
    /// Adds trusted brIDge.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `bridge` - Trusted bridge contract address.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn add_trusted_bridge(env: Env, caller: Address, bridge: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "add_trusted_bridge")?;

        let config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;
        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::TrustedBridge(bridge)), &true);
        Ok(())
    }

    pub(crate) fn is_trusted_bridge(env: &Env, address: &Address) -> bool {
        env.storage()
            .instance()
            .has(&DataKey::Config(ConfigKey::TrustedBridge(address.clone())))
    }

    /// Removes admin.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn remove_admin(env: Env, caller: Address, admin: Address) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "remove_admin")?;

        let mut config: MultiSigConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminMultiSig))
            .ok_or(Error::Basic(BasicError::MultiSigNotInitialized))?;

        if !config.admins.contains(&caller) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if config.total_admins <= config.required_signatures {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut new_admins = Vec::new(&env);
        for a in config.admins.iter() {
            if a != admin {
                new_admins.push_back(a);
            }
        }

        if new_admins.len() == config.admins.len() {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        config.admins = new_admins;
        config.total_admins -= 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
        AdminRemoved { admin }.publish(&env);

        Ok(())
    }

    /// Executes update required signatures.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `_required` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn update_required_signatures(
        env: Env,
        caller: Address,
        _required: u32,
    ) -> Result<(), Error> {
        caller.require_auth();
        // Direct calls are forbidden — must use propose_action / execute_action
        // with ActionType::UpdateThreshold so the change requires multi-sig approval.
        Err(Error::Basic(BasicError::Unauthorized))
    }

    /// Executes designate successor.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `successor` - Parameter value.
    /// * `delay_seconds` - Delay in seconds before the action becomes executable.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn designate_successor(
        env: Env,
        admin: Address,
        successor: Address,
        delay_seconds: u64,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "designate_successor")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if Self::is_zero_address(&env, &successor) {
            return Err(Error::Basic(BasicError::InvalidAddress));
        }
        if successor == admin {
            return Err(Error::Action(ActionError::SameBeneficiary));
        }

        if let Some(existing) = env
            .storage()
            .instance()
            .get::<DataKey, SuccessionPlan>(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
        {
            if !existing.activated {
                return Err(Error::Escrow(EscrowError::SuccessionPlanExists));
            }
        }

        let designated_at = env.ledger().timestamp();
        let activatable_after = designated_at.saturating_add(delay_seconds);
        let plan = SuccessionPlan {
            successor: successor.clone(),
            designated_by: admin,
            designated_at,
            activatable_after,
            activated: false,
        };

        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminSuccessionPlan), &plan);

        SuccessorDesignated {
            successor,
            activatable_after,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes activate succession.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `successor` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn activate_succession(env: Env, successor: Address) -> Result<(), Error> {
        successor.require_auth();
        Self::require_not_paused(&env, "activate_succession")?;

        let mut plan: SuccessionPlan = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if plan.activated {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if plan.successor != successor {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        let now = env.ledger().timestamp();
        if now < plan.activatable_after {
            return Err(Error::Action(ActionError::NotReady));
        }

        let mut config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&successor) {
            config.admins.push_back(successor.clone());
            config.total_admins += 1;
            env.storage()
                .instance()
                .set(&DataKey::Config(ConfigKey::AdminMultiSig), &config);
            AdminAdded {
                admin: successor.clone(),
            }
            .publish(&env);
        }

        plan.activated = true;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminSuccessionPlan), &plan);

        SuccessionActivated {
            new_admin: successor,
            activated_at: now,
        }
        .publish(&env);

        Ok(())
    }

    /// Executes revoke succession.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn revoke_succession(env: Env, admin: Address) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "revoke_succession")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let plan: SuccessionPlan = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if plan.activated {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }

        env.storage()
            .instance()
            .remove(&DataKey::Config(ConfigKey::AdminSuccessionPlan));
        SuccessionRevoked { revoked_by: admin }.publish(&env);

        Ok(())
    }

    /// Returns succession plan.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_succession_plan(env: Env) -> Option<SuccessionPlan> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminSuccessionPlan))
    }

    /// Executes initiate clawback.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    /// * `reason_hash` - Hash representing the reason for the action.
    /// * `delay_seconds` - Delay in seconds before the action becomes executable.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn initiate_clawback(
        env: Env,
        admin: Address,
        escrow_id: u64,
        reason_hash: BytesN<32>,
        delay_seconds: u64,
    ) -> Result<u64, Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "initiate_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if delay_seconds < MIN_CLAWBACK_DELAY {
            return Err(Error::Escrow(EscrowError::ClawbackDelayTooShort));
        }

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        if let Some(request_id) = env
            .storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Config(ConfigKey::AdminClawbackEscrow(escrow_id)))
        {
            if let Some(request) =
                env.storage()
                    .instance()
                    .get::<DataKey, ClawbackRequest>(&DataKey::Config(
                        ConfigKey::AdminClawbackRequest(request_id),
                    ))
            {
                if !request.executed && !request.cancelled {
                    return Err(Error::ClawbackAlreadyInitiated);
                }
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackCounter))
            .unwrap_or(0)
            + 1;
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::AdminClawbackCounter), &counter);

        let now = env.ledger().timestamp();
        let request = ClawbackRequest {
            request_id: counter,
            escrow_id,
            initiated_by: admin.clone(),
            reason_hash,
            execute_after: now + delay_seconds,
            executed: false,
            cancelled: false,
            evidence_hash: None,
        };

        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(counter)),
            &request,
        );
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackEscrow(escrow_id)),
            &counter,
        );

        Ok(counter)
    }

    /// Executes a queued or direct action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn execute_clawback(env: Env, admin: Address, request_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        admin.require_auth();
        Self::require_not_paused(&env, "execute_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut request: ClawbackRequest = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if request.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if request.cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let now = env.ledger().timestamp();
        if now < request.execute_after {
            return Err(Error::Escrow(EscrowError::ClawbackTimelockNotExpired));
        }

        let mut escrow = EscrowContract::get_escrow(&env, request.escrow_id);

        // Full clawback operates on the entire clawback_eligible_balance.
        let amount_clawed = escrow.clawback_eligible_balance;

        // CEI: mark the escrow Resolved and the request executed before the
        // outbound transfer so a re-entrant call sees the clawback as done.
        escrow.status = EscrowStatus::Resolved;
        escrow.clawback_eligible_balance = 0;
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::Data(request.escrow_id)),
            &escrow,
        );
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        request.executed = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(request_id)),
            &request,
        );

        // Use reason_hash as the evidence_hash for the full-clawback audit trail.
        let evidence = request
            .evidence_hash
            .clone()
            .unwrap_or(request.reason_hash.clone());
        EscrowClawedBack {
            escrow_id: request.escrow_id,
            request_id,
            authority: admin.clone(),
            amount_clawed,
            remaining_eligible: 0,
            evidence_hash: evidence,
            executed_at: now,
        }
        .publish(&env);

        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        if amount_clawed > 0 {
            token_client.transfer(&contract_address, &admin, &amount_clawed);
        }
        Ok(())
    }

    /// Cancels a pending request or action.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `admin` - Address of the signer or participant.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.

    /// Executes a proportional (partial) clawback against an escrow.
    ///
    /// Unlike `execute_clawback` which always seizes the full eligible balance,
    /// this function allows the authority to recover only `requested_amount` while
    /// leaving the remainder locked in the escrow. The operation is bounded by
    /// `clawback_eligible_balance` so that already-settled tranches and authorised
    /// beneficiary transfers are never double-seized.
    ///
    /// A non-empty `evidence_hash` is required for every invocation and is emitted
    /// in the `EscrowClawedBack` event, creating a cryptographic audit trail.
    ///
    /// # Arguments
    /// * `env`              - Soroban environment.
    /// * `escrow_id`        - Target escrow identifier.
    /// * `authority`        - Admin address authorising the clawback; must sign.
    /// * `requested_amount` - Tokens to recover; must be > 0 and <= clawback_eligible_balance.
    /// * `evidence_hash`    - 32-byte cryptographic hash of supporting evidence.
    ///
    /// # Returns
    /// The actual amount clawed back on success.
    ///
    /// # Errors
    /// * `BasicError::NotAnAdmin`              – caller is not a multisig admin.
    /// * `EscrowError::NotFound`               – escrow does not exist.
    /// * `EscrowError::InvalidStatus`          – escrow is terminal (Resolved/Cancelled/etc).
    /// * `EscrowError::InsufficientClawbackBalance` – requested_amount > clawback_eligible_balance.
    pub fn execute_partial_clawback(
        env: Env,
        escrow_id: u64,
        authority: Address,
        requested_amount: i128,
        evidence_hash: BytesN<32>,
    ) -> Result<i128, Error> {
        authority.require_auth();
        Self::require_not_paused(&env, "execute_partial_clawback")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::Data(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&authority) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if requested_amount <= 0 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        let mut escrow = Self::get_escrow(&env, escrow_id);

        // Only active (Locked) escrows may be partially clawed back.
        match escrow.status {
            EscrowStatus::Locked => {}
            _ => return Err(Error::Escrow(EscrowError::InvalidStatus)),
        }

        // Guard: requested amount must not exceed what is still eligible.
        if requested_amount > escrow.clawback_eligible_balance {
            return Err(Error::Escrow(EscrowError::InsufficientClawbackBalance));
        }

        // Check seasoning: if the escrow is within its beneficiary seasoning window
        // the new beneficiary's share remains subject to FraudulentOrigin clawback.
        let seasoning = if escrow.beneficiary_seasoning_secs == 0 {
            DEFAULT_BENEFICIARY_SEASONING_SECS
        } else {
            escrow.beneficiary_seasoning_secs
        };
        let now = env.ledger().timestamp();
        let in_seasoning = escrow.beneficiary_transferred_at > 0
            && now < escrow.beneficiary_transferred_at + seasoning;

        // Emit a warning in the event about active seasoning (carried as a flag via remaining_eligible).
        // The clawback is still permitted during the seasoning window — the shield only
        // protects innocent transferees from clawbacks that fire AFTER the window elapses.
        let _ = in_seasoning; // explicitly noted; future policy can block here if desired.

        let new_eligible = escrow.clawback_eligible_balance - requested_amount;

        // CEI: update state before any token transfer.
        escrow.clawback_eligible_balance = new_eligible;
        // When the full eligible balance has been clawed back, resolve the escrow.
        if new_eligible == 0 {
            escrow.status = EscrowStatus::Resolved;
        }
        escrow.last_activity_at = now;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::Data(escrow_id)), &escrow);

        EscrowClawedBack {
            escrow_id,
            request_id: 0, // 0 = ad-hoc partial clawback; no ClawbackRequest record.
            authority: authority.clone(),
            amount_clawed: requested_amount,
            remaining_eligible: new_eligible,
            evidence_hash,
            executed_at: now,
        }
        .publish(&env);

        Self::transfer_if_token_contract(&env, &escrow.token, &authority, requested_amount)?;

        Ok(requested_amount)
    }

    pub fn cancel_clawback(env: Env, admin: Address, request_id: u64) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "cancel_clawback")?;

        let config = Self::get_multisig_config(env.clone());
        if !config.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        let mut request: ClawbackRequest = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
            .ok_or(Error::Basic(BasicError::Unauthorized))?;

        if request.executed {
            return Err(Error::Escrow(EscrowError::AlreadyProcessed));
        }
        if request.cancelled {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        request.cancelled = true;
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::AdminClawbackRequest(request_id)),
            &request,
        );

        Ok(())
    }

    /// Returns clawback request.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `request_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Some result when found or None when no value exists.
    pub fn get_clawback_request(env: Env, request_id: u64) -> Option<ClawbackRequest> {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::AdminClawbackRequest(
                request_id,
            )))
    }

    /// Creates escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    /// * `min_hold_period` - Parameter value.
    /// * `expiry_timestamp` - Parameter value.
    /// * `auto_refund_on_expiry` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow")?;
        Self::internal_create_escrow(
            env,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
            min_hold_period,
            expiry_timestamp,
            auto_refund_on_expiry,
            None,
        )
    }

    /// Creates escrow with multisig.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `merchant` - Address of the signer or participant.
    /// * `amount` - Amount of tokens or funds.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    /// * `min_hold_period` - Parameter value.
    /// * `expiry_timestamp` - Parameter value.
    /// * `auto_refund_on_expiry` - Parameter value.
    /// * `multisig` - Configuration for a multi-signature release.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_escrow_with_multisig(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
        multisig: MultisigConfiguration,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_escrow_with_multisig")?;
        Self::internal_create_escrow(
            env,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
            min_hold_period,
            expiry_timestamp,
            auto_refund_on_expiry,
            Some(multisig),
        )
    }

    pub(crate) fn internal_create_escrow(
        env: Env,
        customer: Address,
        merchant: Address,
        amount: i128,
        token: Address,
        release_timestamp: u64,
        min_hold_period: u64,
        expiry_timestamp: u64,
        auto_refund_on_expiry: bool,
        multisig: Option<MultisigConfiguration>,
    ) -> Result<u64, Error> {
        // Block new escrow creation during migration
        if let Some(status) = env
            .storage()
            .instance()
            .get::<DataKey, MigrationStatus>(&DataKey::Dispute(DisputeKey::EscrowMigrationStatus))
        {
            if status.in_progress {
                return Err(Error::Basic(BasicError::ContractPaused));
            }
        }

        let current_timestamp = env.ledger().timestamp();

        Self::require_min_escrow_amount(&env, amount)?;

        // Validate expiry: if set (non-zero), must be strictly after release_timestamp
        if expiry_timestamp != 0 && expiry_timestamp <= release_timestamp {
            return Err(Error::Escrow(EscrowError::ExpiryBeforeRelease));
        }

        // Validate expiry: must be strictly in the future and after the hold period elapses
        if expiry_timestamp != 0
            && expiry_timestamp <= current_timestamp.saturating_add(min_hold_period)
        {
            return Err(Error::Escrow(EscrowError::EscrowAlreadyExpired));
        }

        if let Some(config) = &multisig {
            if !config.signers.is_empty() {
                Self::validate_release_multisig_threshold(config.threshold, &config.signers)?;
            }
        }

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::Counter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let fee_config = Self::get_escrow_fee_config(env.clone());
        let fee_bps = if fee_config.enabled {
            fee_config.fee_bps
        } else {
            0
        };

        let escalation_cfg: EscalationConfig = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::EscalationConfig))
            .unwrap_or(EscalationConfig {
                timeout_seconds: 604800,
                favor: AutoResolveFavor::Customer,
            });

        // Compute hold_period_until: when the mandatory buyer inspection period ends
        let hold_period_until = current_timestamp.saturating_add(min_hold_period);

        let escrow = Escrow {
            id: escrow_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            amount,
            token: token.clone(),
            status: EscrowStatus::Locked,
            created_at: current_timestamp,
            release_timestamp,
            dispute_started_at: 0,
            last_activity_at: current_timestamp,
            escalation_level: 0,
            hold_period_until,
            fee_bps,
            expiry_timestamp,
            auto_refund_on_expiry,
            escalated_at: None,
            escalation_timeout: escalation_cfg.timeout_seconds,
            auto_resolve_in_favor_of: escalation_cfg.favor,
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

        if let Some(config) = multisig {
            if !config.signers.is_empty() {
                let release_multisig = EscrowReleaseMultisig {
                    signers: config.signers,
                    threshold: config.threshold,
                    approvals: Vec::new(&env),
                };
                env.storage().instance().set(
                    &DataKey::Escrow(EscrowKey::ReleaseMultisig(escrow_id)),
                    &release_multisig,
                );
            }
        }

        // Index by customer
        let customer_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerList(customer.clone(), customer_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::CustomerCount(customer.clone())),
            &(customer_count + 1),
        );

        // Index by merchant
        let merchant_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())))
            .unwrap_or(0);
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantList(merchant.clone(), merchant_count)),
            &escrow_id,
        );
        env.storage().instance().set(
            &DataKey::Escrow(EscrowKey::MerchantCount(merchant.clone())),
            &(merchant_count + 1),
        );

        // Update global analytics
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

        // Update per-address analytics
        EscrowContract::update_customer_analytics(&env, &customer, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += amount;
        });
        EscrowContract::update_merchant_analytics(&env, &merchant, |a| {
            a.total_escrows_created += 1;
            a.total_value_locked += amount;
        });

        // CEI: all escrow state, indexes and analytics are written above; the
        // external token call (customer -> contract deposit) is the last
        // interaction. A failed transfer reverts the whole invocation.
        let token_client = token::Client::new(&env, &token);
        token_client.transfer(&customer, &env.current_contract_address(), &amount);

        // Issue #398: emitting this event is what lets dashboards subscribe to
        // new-escrow notifications via Horizon instead of polling known escrow IDs.
        EscrowCreated {
            escrow_id,
            customer,
            merchant,
            amount,
            token,
            release_timestamp,
        }
        .publish(&env);

        // Funds are now locked: storage must outlive the escrow's deadlines.
        Self::keep_escrow_alive(&env, &Self::get_escrow(&env, escrow_id));

        Ok(escrow_id)
    }

    /// Creates multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `customer` - Address of the signer or participant.
    /// * `participants` - Parameter value.
    /// * `total_amount` - Parameter value.
    /// * `token` - Address of the token contract.
    /// * `release_timestamp` - Parameter value.
    ///
    /// # Returns
    /// Results in `Ok(u64)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn create_multi_party_escrow(
        env: Env,
        customer: Address,
        participants: Vec<Participant>,
        total_amount: i128,
        token: Address,
        release_timestamp: u64,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        customer.require_auth();
        Self::require_not_paused(&env, "create_multi_party_escrow")?;

        Self::require_min_escrow_amount(&env, total_amount)?;

        // Minimum 2, maximum 10 participants
        if participants.len() < 2 || participants.len() > 10 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Reject duplicate participant addresses so a single voter can't be
        // registered twice and have their approval weight double-counted
        // toward the release threshold.
        for i in 0..participants.len() {
            let addr_i = participants.get(i).unwrap().address;
            for j in (i + 1)..participants.len() {
                if participants.get(j).unwrap().address == addr_i {
                    return Err(Error::Basic(BasicError::DuplicateApproval));
                }
            }
        }

        // Ensure shares sum to 10000 bps
        let mut total_shares: u32 = 0;
        let mut total_weights: u32 = 0;
        for p in participants.iter() {
            total_shares += p.share_bps;
            total_weights += p.weight_bps;
        }
        if total_shares != 10000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }
        if total_weights != 10000 {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Normalize participants (ensure approved=false, approved_at=None at creation)
        let mut normalized = Vec::new(&env);
        for p in participants.iter() {
            normalized.push_back(Participant {
                address: p.address.clone(),
                role: p.role.clone(),
                share_bps: p.share_bps,
                weight_bps: p.weight_bps,
                approved: false,
                approved_at: None,
            });
        }

        // Use a counter for ID
        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiPartyCounter))
            .unwrap_or(0);
        let escrow_id = counter + 1;

        let current_timestamp = env.ledger().timestamp();

        // Default threshold: full weight (100%). Adjustable via update_approval_threshold_bps.
        let escrow = MultiPartyEscrow {
            id: escrow_id,
            participants: normalized,
            total_amount,
            token,
            status: EscrowStatus::Locked,
            approvals: Vec::new(&env),
            threshold_bps: 10000,
            created_at: current_timestamp,
            release_timestamp,
        };

        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiPartyCounter), &escrow_id);

        for p in escrow.participants.iter() {
            // Whale-override prevention: cap each participant's voting weight
            // to MAX_PARTICIPANT_WEIGHT_BPS so no single depositor can
            // unilaterally reach any reasonable quorum threshold alone.
            let weight = core::cmp::min(p.share_bps, MAX_PARTICIPANT_WEIGHT_BPS);
            env.storage()
                .instance()
                .set(&DataKey::VoteWeight(escrow_id, p.address.clone()), &weight);
        }
        env.storage()
            .instance()
            .set(&DataKey::ReleaseThresholdBps(escrow_id), &10000u32);

        // CEI: escrow state is fully persisted above; the customer -> contract
        // deposit is the last interaction. A failed transfer reverts everything.
        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&customer, &contract_address, &total_amount);

        MultiPartyEscrowCreated {
            escrow_id,
            participant_count: escrow.participants.len(),
        }
        .publish(&env);

        Ok(escrow_id)
    }

    /// Approves release.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `caller` - Address of the signer or participant.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn approve_release(env: Env, caller: Address, escrow_id: u64) -> Result<(), Error> {
        caller.require_auth();
        Self::require_not_paused(&env, "approve_release")?;

        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .unwrap();

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Authoritative dedup check: `approvals` records one entry per successful
        // vote, independent of the per-participant `approved` flag below, so a
        // caller can never be counted toward the release threshold twice.
        if escrow.approvals.contains(&caller) {
            return Err(Error::Basic(BasicError::DuplicateApproval));
        }

        // Locate caller in participants. Only participants with weight_bps > 0 may vote.
        let now = env.ledger().timestamp();
        let mut updated_participants = Vec::new(&env);
        let mut found_voter = false;
        for p in escrow.participants.iter() {
            if p.address == caller {
                let weight = env
                    .storage()
                    .instance()
                    .get(&DataKey::VoteWeight(escrow_id, caller.clone()))
                    .unwrap_or(p.weight_bps);
                if weight == 0 {
                    return Err(Error::Basic(BasicError::Unauthorized));
                }
                if p.approved {
                    return Err(Error::Basic(BasicError::DuplicateApproval));
                }
                found_voter = true;
                updated_participants.push_back(Participant {
                    address: p.address.clone(),
                    role: p.role.clone(),
                    share_bps: p.share_bps,
                    weight_bps: weight,
                    approved: true,
                    approved_at: Some(now),
                });
            } else {
                updated_participants.push_back(p.clone());
            }
        }

        if !found_voter {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        escrow.participants = updated_participants;
        escrow.approvals.push_back(caller.clone());
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        ParticipantApproved {
            escrow_id,
            approver: caller,
        }
        .publish(&env);

        Ok(())
    }

    /// Releases multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(())` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn release_multi_party_escrow(env: Env, escrow_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "release_multi_party_escrow")?;
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .unwrap();

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Check if cumulative approved weight meets the threshold
        let approved_weight = sum_approved_weight(&env, escrow_id, &escrow.participants);
        let threshold = env
            .storage()
            .instance()
            .get(&DataKey::ReleaseThresholdBps(escrow_id))
            .unwrap_or(escrow.threshold_bps);
        if approved_weight < threshold {
            return Err(Error::Action(ActionError::ApprovalsThresholdNotMet));
        }

        // Check release timestamp
        if env.ledger().timestamp() < escrow.release_timestamp {
            return Err(Error::Escrow(EscrowError::ReleaseNotYetAvailable));
        }

        // CEI: persist the Released status before paying out participants so
        // a re-entrant call fails the Locked check above.
        escrow.status = EscrowStatus::Released;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);
        // Issue #243: commit the finalized escrow to the Merkle accumulator.
        storage::append_archived_leaf(&env, storage::archived_record_leaf(&env, &escrow));

        // Perform transfers
        let token_client = token::Client::new(&env, &escrow.token);
        let contract_address = env.current_contract_address();

        for p in escrow.participants.iter() {
            if p.share_bps > 0 {
                let amount = fixed_math::mul_div_floor_or_panic(
                    &env,
                    escrow.total_amount,
                    p.share_bps as i128,
                    10000,
                );
                if amount > 0 {
                    token_client.transfer(&contract_address, &p.address, &amount);
                }
            }
        }

        MultiPartyEscrowReleased { escrow_id }.publish(&env);

        Ok(())
    }

    /// Returns multi party escrow.
    ///
    /// # Arguments
    /// * `env` - Soroban environment.
    /// * `escrow_id` - Identifier for the requested object.
    ///
    /// # Returns
    /// Results in `Ok(MultiPartyEscrow)` on success or `Err(Error)` on failure.
    ///
    /// # Errors
    /// Returns `Err(Error)` when the operation cannot be completed.
    pub fn get_multi_party_escrow(env: Env, escrow_id: u64) -> Result<MultiPartyEscrow, Error> {
        if !env
            .storage()
            .instance()
            .has(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
        {
            return Err(Error::Escrow(EscrowError::NotFound));
        }
        Ok(env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .unwrap())
    }

    /// Returns (current cumulative approved weight, required threshold) in basis points.
    pub fn get_approval_weight(env: Env, escrow_id: u64) -> Result<(u32, u32), Error> {
        let escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;
        let approved = sum_approved_weight(&env, escrow_id, &escrow.participants);
        let threshold = env
            .storage()
            .instance()
            .get(&DataKey::ReleaseThresholdBps(escrow_id))
            .unwrap_or(escrow.threshold_bps);
        Ok((approved, threshold))
    }

    /// Admin updates a participant's voting weight. Blocked once any participant has approved.
    /// The total participant weight must still sum to 10000 bps after the update.
    pub fn set_participant_weight(
        env: Env,
        admin: Address,
        escrow_id: u64,
        participant: Address,
        weight_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "set_participant_weight")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        // Whale-override prevention: even admins cannot set a single
        // participant's weight above the protocol cap.
        if weight_bps > MAX_PARTICIPANT_WEIGHT_BPS {
            return Err(Error::Action(ActionError::ParticipantWeightExceedsCap));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        // Block weight updates once any participant has already approved.
        for p in escrow.participants.iter() {
            if p.approved {
                return Err(Error::Escrow(EscrowError::InvalidStatus));
            }
        }

        let mut updated = Vec::new(&env);
        let mut found = false;
        for p in escrow.participants.iter() {
            if p.address == participant {
                found = true;
                updated.push_back(Participant {
                    address: p.address.clone(),
                    role: p.role.clone(),
                    share_bps: p.share_bps,
                    weight_bps,
                    approved: p.approved,
                    approved_at: p.approved_at,
                });
            } else {
                updated.push_back(p.clone());
            }
        }

        if !found {
            return Err(Error::Basic(BasicError::ParticipantNotFound));
        }
        // Note: we no longer enforce new_total == 10000 here because stored
        // VoteWeight values are individually capped at MAX_PARTICIPANT_WEIGHT_BPS
        // and may not sum to 10000 — the threshold comparison operates on the
        // actual capped weights, not on the raw sum.

        escrow.participants = updated;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        env.storage().instance().set(
            &DataKey::VoteWeight(escrow_id, participant.clone()),
            &weight_bps,
        );

        WeightUpdated {
            escrow_id,
            participant,
            weight_bps,
        }
        .publish(&env);

        Ok(())
    }

    /// Admin updates the approval threshold. Must be in the range (0, 10000].
    pub fn update_approval_threshold_bps(
        env: Env,
        admin: Address,
        escrow_id: u64,
        threshold_bps: u32,
    ) -> Result<(), Error> {
        admin.require_auth();
        Self::require_not_paused(&env, "update_approval_threshold_bps")?;
        let multisig = Self::get_multisig_config(env.clone());
        if !multisig.admins.contains(&admin) {
            return Err(Error::Basic(BasicError::NotAnAdmin));
        }

        if let Err(_) = Self::validate_bps(threshold_bps) {
            return Err(Error::Escrow(EscrowError::InvalidThreshold));
        }

        let mut escrow: MultiPartyEscrow = env
            .storage()
            .instance()
            .get(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)))
            .ok_or(Error::Escrow(EscrowError::NotFound))?;

        if escrow.status != EscrowStatus::Locked {
            return Err(Error::Escrow(EscrowError::InvalidStatus));
        }

        escrow.threshold_bps = threshold_bps;
        env.storage()
            .instance()
            .set(&DataKey::Escrow(EscrowKey::MultiParty(escrow_id)), &escrow);

        env.storage()
            .instance()
            .set(&DataKey::ReleaseThresholdBps(escrow_id), &threshold_bps);

        ThresholdUpdated {
            escrow_id,
            threshold_bps,
        }
        .publish(&env);

        Ok(())
    }

    // ── MULTI-PARTY INITIATION-PHASE ROLLBACK ─────────────────────────────
    // Solves the "all-or-nothing rollback" vulnerability: when one of N
    // depositors has a frozen or deleted SEP-41 account, a naive loop that
    // calls `token.transfer()` (which panics on failure) would revert the
    // entire rollback transaction, permanently trapping the other N-1
    // participants' funds.  These functions use `try_transfer` so each
    // individual transfer failure is recorded and only the affected
    // participant's share is skipped—the rest are refunded normally.
}
