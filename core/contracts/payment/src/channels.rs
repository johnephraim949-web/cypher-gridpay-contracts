//! Payment channel and streaming channel logic (issue #550).
//!
//! The entry points live in this module's own `#[contractimpl]` block
//! (the pattern escrow's `retainer.rs` already uses), with identical names
//! and signatures, so the exported Soroban WASM ABI is unchanged while the
//! monolith shrinks. Auth, reentrancy-guard scopes
//! and Checks-Effects-Interactions ordering are exactly as they were in
//! `lib.rs` — this is a move, not a rewrite.

//! Canonical signing domain for off-chain signatures.
//!
//! Every message a party signs off-chain for this contract is bound to the
//! network, the contract instance and the entry point it is meant for, so a
//! signature cannot be replayed on another network (Testnet -> Mainnet), on
//! another deployment of the contract, or against another entry point.
//!
//! Byte layout (documented for integrators in SECURITY.md and
//! sdk/typescript/README.md):
//!
//! ```text
//! domain_hash = sha256(
//!     "CYPHER_GRIDPAY_DOMAIN_V1"          24 bytes, ASCII
//!  || network_id                         32 bytes, sha256(network passphrase)
//!  || contract_address                   XDR ScVal of the contract address (40 bytes)
//!  || action_tag                         ASCII entry-point tag, e.g. "channel_settle"
//! )
//! digest = sha256(0x19 || 0x01 || domain_hash || struct_hash)      66-byte pre-image
//! ```
//!
//! The signer signs the 32-byte `digest`. `struct_hash` is defined per action;
//! see [`channel_settle_struct_hash`].
use soroban_sdk::{contractimpl, contracttype, xdr::ToXdr, Address, Bytes, BytesN, Env, Symbol};
#[allow(unused_imports)]
use soroban_sdk::{token, String, TryFromVal, U256, Val, Vec};

use crate::*;
#[allow(unused_imports)]
use crate::storage::StorageTier;

/// Domain tag; the trailing `V1` is the domain version.
pub const DOMAIN_TAG: &[u8] = b"CYPHER_GRIDPAY_DOMAIN_V1";
/// Version encoded in [`DOMAIN_TAG`].
pub const DOMAIN_VERSION: u32 = 1;
/// Prefix of the signed pre-image, so a digest can never be mistaken for a
/// plain hash or another encoding.
pub const SIGNED_DIGEST_PREFIX: [u8; 2] = [0x19, 0x01];
/// Action tag for [`crate::PaymentContract::settle_channel`].
pub const ACTION_CHANNEL_SETTLE: &str = "channel_settle";

/// The domain a signature is bound to. `protocol_name` and `version` are
/// informational (they are fixed by [`DOMAIN_TAG`]); `network_id` and
/// `contract_address` are the values hashed into every digest.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DomainSeparator {
    pub protocol_name: Symbol,
    pub version: u32,
    pub network_id: BytesN<32>,
    pub contract_address: Address,
}

impl DomainSeparator {
    /// The domain of the running contract on the current network.
    pub fn current(env: &Env) -> Self {
        DomainSeparator {
            protocol_name: Symbol::new(env, "CYPHER_GRIDPAY"),
            version: DOMAIN_VERSION,
            network_id: env.ledger().network_id(),
            contract_address: env.current_contract_address(),
        }
    }

    /// `domain_hash` for `action` (see the module docs for the layout).
    pub fn hash(&self, env: &Env, action: &str) -> BytesN<32> {
        let mut pre = Bytes::from_slice(env, DOMAIN_TAG);
        pre.append(&Bytes::from(self.network_id.clone()));
        pre.append(&self.contract_address.clone().to_xdr(env));
        pre.append(&Bytes::from_slice(env, action.as_bytes()));
        env.crypto().sha256(&pre).to_bytes()
    }
}

/// The digest a signer must sign for `action` with the given `struct_hash`:
/// `sha256(0x1901 || domain_hash || struct_hash)`.
pub fn signing_digest(env: &Env, action: &str, struct_hash: &BytesN<32>) -> BytesN<32> {
    let domain_hash = DomainSeparator::current(env).hash(env, action);
    let mut pre = Bytes::from_slice(env, &SIGNED_DIGEST_PREFIX);
    pre.append(&Bytes::from(domain_hash));
    pre.append(&Bytes::from(struct_hash.clone()));
    env.crypto().sha256(&pre).to_bytes()
}

/// `struct_hash` of a channel settlement:
/// `sha256(xdr(channel_id: u64) || xdr(merchant_amount: i128) || xdr(nonce: u64))`.
pub fn channel_settle_struct_hash(
    env: &Env,
    channel_id: u64,
    merchant_amount: i128,
    nonce: u64,
) -> BytesN<32> {
    let mut pre = Bytes::new(env);
    pre.append(&channel_id.to_xdr(env));
    pre.append(&merchant_amount.to_xdr(env));
    pre.append(&nonce.to_xdr(env));
    env.crypto().sha256(&pre).to_bytes()
}

/// Verifies `signature` by `public_key` over the domain-bound digest of
/// `struct_hash` for `action`. The domain is always this contract on this
/// network, so a signature made for another contract, network or action
/// fails. Traps on an invalid signature, like `ed25519_verify`.
pub fn verify_domain_signature(
    env: &Env,
    public_key: &BytesN<32>,
    action: &str,
    struct_hash: &BytesN<32>,
    signature: &BytesN<64>,
) {
    let digest = signing_digest(env, action, struct_hash);
    env.crypto()
        .ed25519_verify(public_key, &Bytes::from(digest), signature);
}

#[contractimpl]
impl PaymentContract {
    /// Opens a payment channel by depositing tokens from the customer.
    ///
    /// Creates a unidirectional payment channel for micropayments. The customer
    /// deposits tokens upfront and signs off-chain updates. The merchant settles
    /// the channel on-chain with a signed settlement transaction.
    ///
    /// # Arguments
    /// * `customer` - The customer opening the channel (must authorize).
    /// * `merchant` - The merchant who will receive settlement.
    /// * `token` - The token address for the channel.
    /// * `amount` - Amount to deposit into the channel.
    /// * `expires_at` - Ledger timestamp when the channel expires (0 for no expiry).
    /// * `customer_pk` - Customer's Ed25519 public key for signature verification.
    ///
    /// # Returns
    /// The channel ID on success.
    ///
    /// # Errors
    /// Returns an error if the amount is non-positive, the merchant is the zero address,
    /// or the token transfer fails.
    pub fn open_channel(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        amount: i128,
        expires_at: u64,
        customer_pk: BytesN<32>,
    ) -> Result<u64, Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "open_channel")?;
        Self::require_merchant_not_paused(&env, &merchant)?;
        customer.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        // Validate counterparty address is not zero address
        if Self::is_zero_address(&env, &merchant) {
            return Err(Error::Feature(FeatureError::InvalidCounterparty));
        }

        let token_client = token::Client::new(&env, &token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&customer, &contract_address, &amount);

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentChannelCounter))
            .unwrap_or(0);
        let channel_id = counter + 1;

        let channel = PaymentChannel {
            channel_id,
            customer: customer.clone(),
            merchant: merchant.clone(),
            token,
            deposited: amount,
            settled: 0,
            settled_nonce: 0,
            open: true,
            expires_at,
            customer_pk,
        };

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentChannel(channel_id)),
            &channel,
        );
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentChannelCounter),
            &channel_id,
        );

        (ChannelOpened {
            channel_id,
            customer,
            merchant,
            amount,
        })
        .publish(&env);

        Ok(channel_id)
    }

    /// Tops up an existing open payment channel with additional deposit.
    ///
    /// Allows a customer to add funds to a channel that has been drawn down,
    /// avoiding the need to close and reopen a new channel for continued
    /// micropayments.
    ///
    /// # Arguments
    /// * `customer` - The channel's customer (must authorize).
    /// * `channel_id` - The ID of the channel to top up.
    /// * `amount` - Amount to add to the channel's deposit.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the amount is non-positive, the channel is not found,
    /// the caller is not the channel's customer, the channel is closed, or the
    /// channel has expired.
    pub fn top_up_channel(
        env: Env,
        customer: Address,
        channel_id: u64,
        amount: i128,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "top_up_channel")?;
        customer.require_auth();
        if amount <= 0 {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        let mut channel: PaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentChannel(channel_id)))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;

        if channel.customer != customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if !channel.open {
            return Err(Error::Feature(FeatureError::ChannelClosed));
        }

        if channel.expires_at > 0 && env.ledger().timestamp() > channel.expires_at {
            return Err(Error::Feature(FeatureError::ChannelExpired));
        }

        let token_client = token::Client::new(&env, &channel.token);
        let contract_address = env.current_contract_address();
        token_client.transfer(&customer, &contract_address, &amount);

        channel.deposited += amount;

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentChannel(channel_id)),
            &channel,
        );

        (ChannelToppedUp {
            channel_id,
            amount,
            new_deposited: channel.deposited,
        })
        .publish(&env);

        Ok(())
    }

    /// Settles a payment channel with a signed off-chain state update.
    ///
    /// Verifies the customer's signature over (channel_id, merchant_amount, nonce),
    /// transfers funds to the merchant and refunds the remainder to the customer,
    /// then closes the channel.
    ///
    /// # Arguments
    /// * `channel_id` - The ID of the channel to settle.
    /// * `merchant_amount` - Amount to send to the merchant.
    /// * `nonce` - Strictly increasing nonce to prevent replay attacks.
    /// * `signature` - Ed25519 signature from the customer.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the channel is not found, closed, expired, nonce is stale,
    /// amount exceeds deposit, or signature verification fails.
    /// The signing domain of this contract on the current network
    /// (see `channels.rs`). Read-only.
    pub fn get_domain_separator(env: Env) -> DomainSeparator {
        DomainSeparator::current(&env)
    }

    /// The 32-byte digest a customer signs to authorize
    /// `settle_channel(channel_id, merchant_amount, nonce)` on this contract
    /// and network. Read-only; lets integrators check their own encoding.
    pub fn channel_settle_digest(
        env: Env,
        channel_id: u64,
        merchant_amount: i128,
        nonce: u64,
    ) -> BytesN<32> {
        let struct_hash =
            channels::channel_settle_struct_hash(&env, channel_id, merchant_amount, nonce);
        channels::signing_digest(&env, channels::ACTION_CHANNEL_SETTLE, &struct_hash)
    }

    pub fn settle_channel(
        env: Env,
        channel_id: u64,
        merchant_amount: i128,
        nonce: u64,
        signature: BytesN<64>,
    ) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "settle_channel")?;

        let mut channel: PaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentChannel(channel_id)))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;

        Self::require_merchant_not_paused(&env, &channel.merchant)?;

        if !channel.open {
            return Err(Error::Feature(FeatureError::ChannelClosed));
        }

        if channel.expires_at > 0 && env.ledger().timestamp() > channel.expires_at {
            return Err(Error::Feature(FeatureError::ChannelExpired));
        }

        // Enforce strictly increasing nonce to prevent stale off-chain state replay
        if nonce <= channel.settled_nonce {
            return Err(Error::Feature(FeatureError::InvalidNonce));
        }

        if merchant_amount < 0 || merchant_amount > channel.deposited {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }

        // The customer signs the domain-separated digest of (channel_id,
        // merchant_amount, nonce): bound to this network, this contract and
        // the settle_channel action, so it can't be replayed on another
        // network, another deployment or another entry point (see
        // channels.rs and SECURITY.md for the byte layout).
        let struct_hash =
            channels::channel_settle_struct_hash(&env, channel_id, merchant_amount, nonce);
        channels::verify_domain_signature(
            &env,
            &channel.customer_pk,
            channels::ACTION_CHANNEL_SETTLE,
            &struct_hash,
            &signature,
        );

        let customer_refund = channel.deposited - merchant_amount;

        // Issue #385: assert the claimed settlement conserves the original deposit —
        // the merchant's claim plus the customer's derived refund must sum exactly
        // to what was deposited, never more.
        if merchant_amount
            .checked_add(customer_refund)
            .ok_or(Error::Feature(FeatureError::BalanceSumMismatch))?
            != channel.deposited
        {
            return Err(Error::Feature(FeatureError::BalanceSumMismatch));
        }
        let token_client = token::Client::new(&env, &channel.token);
        let contract_address = env.current_contract_address();

        if merchant_amount > 0 {
            token_client.transfer(&contract_address, &channel.merchant, &merchant_amount);
        }
        if customer_refund > 0 {
            token_client.transfer(&contract_address, &channel.customer, &customer_refund);
        }

        channel.settled = merchant_amount;
        channel.settled_nonce = nonce;
        channel.open = false;

        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentChannel(channel_id)),
            &channel,
        );

        (ChannelSettled {
            channel_id,
            merchant_amount,
            customer_refund,
        })
        .publish(&env);

        Ok(())
    }

    /// Closes an expired payment channel and refunds the full deposit to the customer.
    ///
    /// Only the customer or merchant can call this. The channel must be open
    /// and past its expiration timestamp.
    ///
    /// # Arguments
    /// * `caller` - The address initiating the close (must be customer or merchant).
    /// * `channel_id` - The ID of the expired channel.
    ///
    /// # Returns
    /// `Ok(())` on success.
    ///
    /// # Errors
    /// Returns an error if the caller is not a channel participant, the channel
    /// is not found, already closed, or not yet expired.
    pub fn close_channel_expired(env: Env, caller: Address, channel_id: u64) -> Result<(), Error> {
        let _entry = reentrancy::ExternalEntry::acquire(&env)
            .map_err(|_| Error::Basic(BasicError::ReentrantCallDetected))?;
        Self::require_not_paused(&env, "close_channel_expired")?;
        caller.require_auth();

        let mut channel: PaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentChannel(channel_id)))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;

        if caller != channel.customer && caller != channel.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }

        if !channel.open {
            return Err(Error::Feature(FeatureError::ChannelClosed));
        }

        if channel.expires_at == 0 || env.ledger().timestamp() <= channel.expires_at {
            return Err(Error::Feature(FeatureError::ChannelNotExpired));
        }

        let refund_amount = channel.deposited;
        let token_client = token::Client::new(&env, &channel.token);
        let contract_address = env.current_contract_address();

        if refund_amount > 0 {
            token_client.transfer(&contract_address, &channel.customer, &refund_amount);
        }

        channel.open = false;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::PaymentChannel(channel_id)),
            &channel,
        );

        (ChannelExpiredClosed {
            channel_id,
            refunded_to: channel.customer.clone(),
        })
        .publish(&env);

        Ok(())
    }

    /// Retrieves a payment channel by its ID.
    ///
    /// # Arguments
    /// * `channel_id` - The channel ID.
    ///
    /// # Returns
    /// The `PaymentChannel` record.
    ///
    /// # Errors
    /// Returns an error if the channel is not found.
    pub fn get_channel(env: Env, channel_id: u64) -> Result<PaymentChannel, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::PaymentChannel(channel_id)))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))
    }

    // ── PREPAID VAULTS ──────────────────────────────────────────────────────

    /// Opens a time-streaming channel funded by the customer.
    pub fn open_streaming_channel(
        env: Env,
        customer: Address,
        merchant: Address,
        token: Address,
        deposit: i128,
        flow_rate_per_sec: i128,
        start_ts: u64,
        stop_ts: u64,
    ) -> Result<u64, Error> {
        Self::require_not_paused(&env, "open_streaming_channel")?;
        customer.require_auth();
        Self::require_merchant_not_paused(&env, &merchant)?;
        let now = env.ledger().timestamp();
        if deposit <= 0 || flow_rate_per_sec <= 0 || start_ts < now || stop_ts <= start_ts {
            return Err(Error::Basic(BasicError::InvalidAmount));
        }
        if Self::is_zero_address(&env, &merchant) {
            return Err(Error::Feature(FeatureError::InvalidCounterparty));
        }
        token::Client::new(&env, &token).transfer(
            &customer,
            &env.current_contract_address(),
            &deposit,
        );

        let counter: u64 = env
            .storage()
            .instance()
            .get(&DataKey::Feature(
                FeatureKey::StreamingPaymentChannelCounter,
            ))
            .unwrap_or(0);
        let channel_id = counter + 1;
        let channel = StreamingPaymentChannel {
            channel_id,
            customer,
            merchant,
            token,
            deposited: deposit,
            claimed: 0,
            flow_rate_per_sec,
            start_ts,
            stop_ts,
            open: true,
        };
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::StreamingPaymentChannel(channel_id)),
            &channel,
        );
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::StreamingPaymentChannelCounter),
            &channel_id,
        );
        Ok(channel_id)
    }

    /// Returns the unclaimed balance accrued by a streaming channel at the current ledger time.
    pub fn get_streaming_claimable(env: Env, channel_id: u64) -> Result<i128, Error> {
        let channel: StreamingPaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::StreamingPaymentChannel(
                channel_id,
            )))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;
        Ok(Self::streaming_earned(&env, &channel).saturating_sub(channel.claimed))
    }

    /// Retrieves a streaming channel by its ID.
    pub fn get_streaming_channel(
        env: Env,
        channel_id: u64,
    ) -> Result<StreamingPaymentChannel, Error> {
        env.storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::StreamingPaymentChannel(
                channel_id,
            )))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))
    }

    /// Claims the currently accrued streaming balance for the merchant.
    pub fn claim_streaming_channel(
        env: Env,
        merchant: Address,
        channel_id: u64,
    ) -> Result<i128, Error> {
        Self::require_not_paused(&env, "claim_streaming_channel")?;
        merchant.require_auth();
        Self::require_merchant_not_paused(&env, &merchant)?;
        let mut channel: StreamingPaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::StreamingPaymentChannel(
                channel_id,
            )))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;
        if merchant != channel.merchant {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if !channel.open {
            return Err(Error::Feature(FeatureError::ChannelClosed));
        }
        let earned = Self::streaming_earned(&env, &channel);
        let amount = earned.saturating_sub(channel.claimed);
        if amount <= 0 {
            return Err(Error::Payment(PaymentError::NothingToSettle));
        }
        channel.claimed = earned;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::StreamingPaymentChannel(channel_id)),
            &channel,
        );
        token::Client::new(&env, &channel.token).transfer(
            &env.current_contract_address(),
            &merchant,
            &amount,
        );
        Ok(amount)
    }

    /// Stops a stream and returns its unearned deposit to the customer.
    pub fn close_streaming_channel(
        env: Env,
        customer: Address,
        channel_id: u64,
    ) -> Result<i128, Error> {
        Self::require_not_paused(&env, "close_streaming_channel")?;
        customer.require_auth();
        let mut channel: StreamingPaymentChannel = env
            .storage()
            .instance()
            .get(&DataKey::Feature(FeatureKey::StreamingPaymentChannel(
                channel_id,
            )))
            .ok_or(Error::Feature(FeatureError::ChannelNotFound))?;
        if customer != channel.customer {
            return Err(Error::Basic(BasicError::Unauthorized));
        }
        if !channel.open {
            return Err(Error::Feature(FeatureError::ChannelClosed));
        }
        let earned = Self::streaming_earned(&env, &channel);
        let newly_earned = earned.saturating_sub(channel.claimed);
        let refund = channel.deposited.saturating_sub(earned);
        channel.claimed = earned;
        channel.open = false;
        env.storage().instance().set(
            &DataKey::Feature(FeatureKey::StreamingPaymentChannel(channel_id)),
            &channel,
        );
        let token_client = token::Client::new(&env, &channel.token);
        let contract_address = env.current_contract_address();
        if newly_earned > 0 {
            token_client.transfer(&contract_address, &channel.merchant, &newly_earned);
        }
        if refund > 0 {
            token_client.transfer(&contract_address, &customer, &refund);
        }
        Ok(refund)
    }

    /// Returns the cumulative amount vested by the channel's linear time schedule.
    pub(crate) fn streaming_earned(env: &Env, channel: &StreamingPaymentChannel) -> i128 {
        let now = env.ledger().timestamp().min(channel.stop_ts);
        let elapsed = now.saturating_sub(channel.start_ts) as i128;
        channel
            .flow_rate_per_sec
            .saturating_mul(elapsed)
            .min(channel.deposited)
    }
}
