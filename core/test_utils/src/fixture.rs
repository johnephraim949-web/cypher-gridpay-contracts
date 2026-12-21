//! One-stop protocol fixture: parties, funded tokens, and the three core
//! contract addresses, wired together.
//!
//! `test_utils` deliberately does not depend on the payment/escrow/refund
//! crates (they dev-depend on `test_utils`, so that would be a dependency
//! cycle). Callers register each contract through a closure; the fixture
//! owns the environment, the parties, the tokens, and the bookkeeping that
//! every test used to copy-paste.

use soroban_sdk::{
    testutils::{Address as _, MockAuth},
    token, Address, Env,
};

use crate::create_mock_token;

/// How authorizations are mocked for a fixture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthMode {
    /// Every `require_auth` succeeds (`env.mock_all_auths()`).
    MockAll,
    /// Nothing is mocked up front; call
    /// [`ProtocolFixture::mock_auths`] with explicit authorizations.
    Explicit,
}

/// Shared protocol test fixture.
///
/// `usdc` and `xlm` are Stellar asset contracts with `funding` minted to
/// `customer`. Merchant/arbitrator/admin start unfunded; mint more through
/// `token::StellarAssetClient` (authorizations are mocked in
/// [`AuthMode::MockAll`]).
pub struct ProtocolFixture {
    pub env: Env,
    pub admin: Address,
    pub customer: Address,
    pub merchant: Address,
    pub arbitrator: Address,
    pub usdc: Address,
    pub xlm: Address,
    pub payment: Option<Address>,
    pub escrow: Option<Address>,
    pub refund: Option<Address>,
    pub auth_mode: AuthMode,
}

impl ProtocolFixture {
    /// Fixture with all authorizations mocked and `1_000_000` of each
    /// token minted to the customer.
    pub fn new() -> Self {
        Self::with_funding(1_000_000)
    }

    /// Fixture with all authorizations mocked and `funding` of each token
    /// minted to the customer.
    pub fn with_funding(funding: i128) -> Self {
        Self::build(funding, AuthMode::MockAll)
    }

    /// Fixture with no authorizations mocked; authorize explicitly with
    /// [`ProtocolFixture::mock_auths`] before invoking contracts.
    pub fn explicit_auths(funding: i128) -> Self {
        Self::build(funding, AuthMode::Explicit)
    }

    fn build(funding: i128, auth_mode: AuthMode) -> Self {
        let env = Env::default();
        let admin = Address::generate(&env);
        let customer = Address::generate(&env);
        let merchant = Address::generate(&env);
        let arbitrator = Address::generate(&env);
        // Minting needs the asset admin's authorization, so setup always
        // mocks authorizations; in explicit mode the caller then narrows
        // them with `mock_auths`, which replaces the mocked set.
        env.mock_all_auths();
        let usdc = create_mock_token(&env, &customer, funding);
        let xlm = create_mock_token(&env, &customer, funding);
        Self {
            env,
            admin,
            customer,
            merchant,
            arbitrator,
            usdc,
            xlm,
            payment: None,
            escrow: None,
            refund: None,
            auth_mode,
        }
    }

    /// Replaces the mocked authorizations with exactly `auths`.
    pub fn mock_auths(&mut self, auths: &[MockAuth]) {
        self.auth_mode = AuthMode::Explicit;
        self.env.mock_auths(auths);
    }

    /// Mocks every authorization from here on.
    pub fn mock_all_auths(&mut self) {
        self.auth_mode = AuthMode::MockAll;
        self.env.mock_all_auths();
    }

    /// Registers the payment contract via `register` (which should also
    /// initialize it, typically with `self.admin`) and records its address.
    pub fn deploy_payment(&mut self, register: impl FnOnce(&Env) -> Address) -> Address {
        let address = register(&self.env);
        self.payment = Some(address.clone());
        address
    }

    /// Registers the escrow contract via `register` and records its address.
    pub fn deploy_escrow(&mut self, register: impl FnOnce(&Env) -> Address) -> Address {
        let address = register(&self.env);
        self.escrow = Some(address.clone());
        address
    }

    /// Registers the refund contract via `register` and records its address.
    pub fn deploy_refund(&mut self, register: impl FnOnce(&Env) -> Address) -> Address {
        let address = register(&self.env);
        self.refund = Some(address.clone());
        address
    }

    /// Asserts all three contracts are deployed at distinct addresses and
    /// returns `(payment, escrow, refund)`.
    pub fn require_all_deployed(&self) -> (Address, Address, Address) {
        let payment = self.payment.clone().expect("payment not deployed");
        let escrow = self.escrow.clone().expect("escrow not deployed");
        let refund = self.refund.clone().expect("refund not deployed");
        assert_ne!(payment, escrow, "payment and escrow share an address");
        assert_ne!(payment, refund, "payment and refund share an address");
        assert_ne!(escrow, refund, "escrow and refund share an address");
        (payment, escrow, refund)
    }

    /// Customer's balance of `token`.
    pub fn customer_balance(&self, token: &Address) -> i128 {
        token::Client::new(&self.env, token).balance(&self.customer)
    }

    /// Merchant's balance of `token`.
    pub fn merchant_balance(&self, token: &Address) -> i128 {
        token::Client::new(&self.env, token).balance(&self.merchant)
    }

    /// Mints `amount` of `token` to `holder` (mocked authorizations only).
    pub fn mint(&self, token: &Address, holder: &Address, amount: i128) {
        token::StellarAssetClient::new(&self.env, token).mint(holder, &amount);
    }
}

impl Default for ProtocolFixture {
    fn default() -> Self {
        Self::new()
    }
}
