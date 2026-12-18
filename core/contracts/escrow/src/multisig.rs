//! Multisig administration (issue #568): signer-set management, threshold
//! updates and proposal approval invalidation. Extracted verbatim from
//! `lib.rs`; entrypoints, authorization checks and storage keys are unchanged.
use super::*;

#[contractimpl]
impl EscrowContract {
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

    pub(super) fn is_trusted_bridge(env: &Env, address: &Address) -> bool {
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

    /// Signature-threshold generation currently in force.
    ///
    /// Bumped whenever `required_signatures` changes, so approvals collected
    /// under a superseded threshold can be told apart from current ones.
    pub(super) fn threshold_version(env: &Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ThresholdVersion))
            .unwrap_or(0)
    }

    /// Records the threshold generation a proposal's approvals belong to.
    pub(super) fn set_proposal_approval_version(env: &Env, proposal_id: &String) {
        env.storage().instance().set(
            &DataKey::Config(ConfigKey::ProposalApprovalVersion(proposal_id.clone())),
            &Self::threshold_version(env),
        );
    }

    /// True when a proposal's approvals were collected under the threshold that
    /// is in force right now.
    pub(super) fn proposal_approvals_current(env: &Env, proposal_id: &String) -> bool {
        let recorded: u32 = env
            .storage()
            .instance()
            .get(&DataKey::Config(ConfigKey::ProposalApprovalVersion(
                proposal_id.clone(),
            )))
            .unwrap_or(0);
        recorded == Self::threshold_version(env)
    }

    /// Invalidates approvals collected under the previous threshold.
    pub(super) fn bump_threshold_version(env: &Env) {
        let next = Self::threshold_version(env).saturating_add(1);
        env.storage()
            .instance()
            .set(&DataKey::Config(ConfigKey::ThresholdVersion), &next);
    }

    pub(super) fn validate_release_multisig_threshold(
        threshold: u32,
        signers: &Vec<Address>,
    ) -> Result<(), Error> {
        if threshold == 0 || threshold > signers.len() as u32 {
            return Err(Error::Escrow(EscrowError::InvalidThreshold));
        }
        Ok(())
    }
}
