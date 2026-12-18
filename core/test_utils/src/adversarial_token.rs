//! A configurable SEP-41-shaped token mock for adversarial tests.
//!
//! Unlike a Stellar asset contract, this token can misbehave on purpose:
//! skim a fee on transfer, report a balance that disagrees with its ledger,
//! revert every transfer, or call back into another contract mid-transfer.
//! Contracts that assume a well-behaved token should fail against it.

use soroban_sdk::{
    contract, contractimpl, contracttype, vec, Address, Env, IntoVal, String, Symbol,
};

/// Misbehaviour knobs for [`AdversarialToken`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[contracttype]
pub struct AdversarialTokenConfig {
    /// Basis points skimmed from every transfer (recipient is credited
    /// `amount - fee`; the sender is always debited the full `amount`).
    pub fee_bps: u32,
    /// Added to every reported `balance`, so `balance()` can disagree with
    /// the amount a transfer can actually move.
    pub balance_offset: i128,
    /// When true, every transfer panics.
    pub revert_on_transfer: bool,
}

#[derive(Clone)]
#[contracttype]
enum DataKey {
    Admin,
    Config,
    Balance(Address),
    Allowance(Address, Address),
    Callback,
    CallbackCount,
    LastCallbackAmount,
}

/// Mock SEP-41 token with configurable adversarial behaviour. Register it
/// with `env.register(AdversarialToken, ())`, then `initialize` it.
#[contract]
pub struct AdversarialToken;

#[contractimpl]
impl AdversarialToken {
    pub fn initialize(env: Env, admin: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic!("already initialized");
        }
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(
            &DataKey::Config,
            &AdversarialTokenConfig {
                fee_bps: 0,
                balance_offset: 0,
                revert_on_transfer: false,
            },
        );
    }

    pub fn set_config(env: Env, admin: Address, config: AdversarialTokenConfig) {
        Self::require_admin(&env, &admin);
        if config.fee_bps > 10_000 {
            panic!("fee_bps above 10000");
        }
        env.storage().instance().set(&DataKey::Config, &config);
    }

    pub fn get_config(env: Env) -> AdversarialTokenConfig {
        Self::config(&env)
    }

    /// Arms a one-shot callback: the next transfer invokes
    /// `on_token_transfer(from, to, amount)` on `target` after balances
    /// move. The callback is cleared before it runs, so a target that
    /// transfers again cannot recurse through this hook.
    pub fn set_callback(env: Env, admin: Address, target: Option<Address>) {
        Self::require_admin(&env, &admin);
        match target {
            Some(target) => env.storage().instance().set(&DataKey::Callback, &target),
            None => env.storage().instance().remove(&DataKey::Callback),
        }
    }

    pub fn mint(env: Env, to: Address, amount: i128) {
        let admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("not initialized");
        admin.require_auth();
        if amount < 0 {
            panic!("negative mint");
        }
        let balance = Self::raw_balance(&env, &to);
        env.storage()
            .instance()
            .set(&DataKey::Balance(to), &(balance + amount));
    }

    /// Reported balance: the real ledger balance plus the configured
    /// offset, floored at zero.
    pub fn balance(env: Env, id: Address) -> i128 {
        (Self::raw_balance(&env, &id) + Self::config(&env).balance_offset).max(0)
    }

    /// Ledger balance without the configured reporting offset.
    pub fn raw_balance_of(env: Env, id: Address) -> i128 {
        Self::raw_balance(&env, &id)
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        Self::move_tokens(&env, &from, &to, amount);
    }

    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        _expiration_ledger: u32,
    ) {
        from.require_auth();
        if amount < 0 {
            panic!("negative allowance");
        }
        env.storage()
            .instance()
            .set(&DataKey::Allowance(from, spender), &amount);
    }

    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Allowance(from, spender))
            .unwrap_or(0)
    }

    pub fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        spender.require_auth();
        let allowed = Self::allowance(env.clone(), from.clone(), spender.clone());
        if amount > allowed {
            panic!("insufficient allowance");
        }
        env.storage().instance().set(
            &DataKey::Allowance(from.clone(), spender),
            &(allowed - amount),
        );
        Self::move_tokens(&env, &from, &to, amount);
    }

    pub fn decimals(_env: Env) -> u32 {
        7
    }

    pub fn name(env: Env) -> String {
        String::from_str(&env, "Adversarial Token")
    }

    pub fn symbol(env: Env) -> String {
        String::from_str(&env, "EVIL")
    }

    /// Callback sink, so the token can be its own callback target in
    /// reentrancy tests. Records how often it was re-entered.
    pub fn on_token_transfer(env: Env, _from: Address, _to: Address, amount: i128) {
        let count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::CallbackCount)
            .unwrap_or(0);
        env.storage()
            .instance()
            .set(&DataKey::CallbackCount, &(count + 1));
        env.storage()
            .instance()
            .set(&DataKey::LastCallbackAmount, &amount);
    }

    pub fn callback_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::CallbackCount)
            .unwrap_or(0)
    }

    pub fn last_callback_amount(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::LastCallbackAmount)
            .unwrap_or(0)
    }

    fn require_admin(env: &Env, admin: &Address) {
        admin.require_auth();
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .expect("not initialized");
        if stored != *admin {
            panic!("unauthorized");
        }
    }

    fn config(env: &Env) -> AdversarialTokenConfig {
        env.storage()
            .instance()
            .get(&DataKey::Config)
            .unwrap_or(AdversarialTokenConfig {
                fee_bps: 0,
                balance_offset: 0,
                revert_on_transfer: false,
            })
    }

    fn raw_balance(env: &Env, id: &Address) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::Balance(id.clone()))
            .unwrap_or(0)
    }

    fn move_tokens(env: &Env, from: &Address, to: &Address, amount: i128) {
        let config = Self::config(env);
        if config.revert_on_transfer {
            panic!("adversarial revert");
        }
        if amount < 0 {
            panic!("negative transfer");
        }
        let from_balance = Self::raw_balance(env, from);
        if amount > from_balance {
            panic!("insufficient balance");
        }
        let fee = amount * i128::from(config.fee_bps) / 10_000;
        if from == to {
            // Self-transfer only skims the fee.
            env.storage()
                .instance()
                .set(&DataKey::Balance(from.clone()), &(from_balance - fee));
        } else {
            env.storage()
                .instance()
                .set(&DataKey::Balance(from.clone()), &(from_balance - amount));
            let to_balance = Self::raw_balance(env, to);
            env.storage().instance().set(
                &DataKey::Balance(to.clone()),
                &(to_balance + amount - fee),
            );
        }
        if let Some(target) = env
            .storage()
            .instance()
            .get::<DataKey, Address>(&DataKey::Callback)
        {
            env.storage().instance().remove(&DataKey::Callback);
            env.invoke_contract::<()>(
                &target,
                &Symbol::new(env, "on_token_transfer"),
                vec![
                    env,
                    from.clone().into_val(env),
                    to.clone().into_val(env),
                    amount.into_val(env),
                ],
            );
        }
    }
}
