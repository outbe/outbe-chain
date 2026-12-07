//! Delivery of one message: the reads on the destination chain, the metadata
//! for the multisig ISM and the `deliver` transaction to the HyperlaneRelay.
//!
//! The flow follows hyperlane-monorepo `agents-v3.0.0`,
//! `rust/main/agents/relayer/src/msg/pending_message.rs` and
//! `msg/metadata/multisig/message_id_multisig.rs` (Apache-2.0, see
//! `LICENSE-APACHE`), and the Classic submit path of
//! `rust/main/chains/hyperlane-ethereum/src/tx.rs`. Changes:
//! - Only the message-id multisig ISM, also behind routing ISMs.
//! - No cache of the contract reads.
//! - The relayer does not call `Mailbox.process`. It sends every message to
//!   the HyperlaneRelay of the destination chain, and that contract calls
//!   the Mailbox. The contract emits an event for each message, and the
//!   delivery check of the liveness reads the events.
//! - The relayer sends and does not wait for the receipt, so more than one
//!   transaction of the key can be in the pool. The next look reads `delivered`. The nonce
//!   comes from the node: there is no local nonce state. The relayer reads
//!   for more than one message at the same time, so the order of the sends
//!   is not always the order of the messages.
//! - No gas price escalation of a delivery. A delivery that is not in a
//!   block after one turn is cancelled: the next relayer has the turn, and
//!   the nonce of the key must be free. See [`cancel_stuck`].
//! - The gas payment check is the upstream `OnChainFeeQuoting` policy with
//!   its default of one half (`msg/gas_payment/policies`). Changes: no
//!   payment index in the store, the relayer reads the `GasPayment` logs of
//!   the dispatch block for each message, so a later payment does not
//!   count. A message with too small a payment is dropped at once. The gas
//!   that earlier attempts used is not subtracted. The IGP address comes
//!   from the hooks of the Mailbox, not from the configuration.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use alloy_eips::{BlockId, BlockNumberOrTag};
use alloy_network::EthereumWallet;
use alloy_primitives::{keccak256, Address, Bytes, B256, U256};
use alloy_provider::{DynProvider, Provider, ProviderBuilder};
use alloy_rpc_types::{Filter, TransactionRequest};
use alloy_sol_types::{SolCall, SolEvent};
use eyre::Result;
use tracing::{debug, warn};

use crate::abi::{
    IAggregationHook, IHyperlaneRelay, IInterchainGasPaymaster, IIsm, IMailbox, IPostDispatchHook,
    IValidatorAnnounce,
};
use crate::client::{eth_call, send_lock};
use crate::config::ReorgPeriod;
use crate::errors::RelayError;
use crate::sync::Origin;

/// `IPostDispatchHook.HookTypes`.
const HOOK_AGGREGATION: u8 = 2;
const HOOK_IGP: u8 = 4;
/// `IInterchainSecurityModule.Types`.
const ISM_ROUTING: u8 = 1;
const ISM_MESSAGE_ID_MULTISIG: u8 = 5;
/// ISMs in a row that the relayer follows, as upstream `ISM_MAX_DEPTH`.
const ISM_MAX_DEPTH: usize = 13;
/// As upstream `MAX_VALIDATOR_SET_SIZE`.
const MAX_VALIDATOR_SET_SIZE: usize = 50;
/// Gas on top of the estimate, as upstream `GAS_LIMIT_BUFFER`.
const GAS_LIMIT_BUFFER: u64 = 75_000;
/// The time for which a transaction may be the first one of the key in the
/// pool before the relayer cancels it: one turn. After it the next relayer
/// delivers the message.
const CANCEL_AFTER: Duration = Duration::from_secs(RELAY_TURN_SECS);
/// The most transactions of the key in the pool of one chain. A node keeps
/// 16 transactions of one account that a block can take, by default. It is
/// also the number of messages that the relayer looks at at the same time.
pub const MAX_IN_POOL: u64 = 16;
/// The most messages in one `deliver` transaction.
// ponytail: a fixed number; a delivery uses about 160,000 gas, so 10 use
// 5% of an Outbe block. Set it from the block gas limit if that matters.
pub const MAX_BATCH: usize = 10;
/// The fee limit of a cancel, in estimates of the node. As upstream Lander,
/// `GAS_PRICE_CAP_MULTIPLIER`.
const CANCEL_FEE_CAP: u128 = 3;
/// The largest gas estimate of one delivery. The relayer has no gas payment
/// check yet, so `H` pays each delivery. Without a limit, a recipient that
/// uses all the gas of a block makes `H` pay for it, and `H` also pays the
/// liveness transactions. The default gas of `callRemote` is 200,000.
const MAX_DELIVERY_GAS: u64 = 3_000_000;
/// The fee cap of a delivery to Outbe, in base fees. See [`fee_cap`].
const OUTBE_FEE_CAP_BASE_FEES: u128 = 10;

/// The `maxFeePerGas` of a delivery. A transaction pays the base fee of its
/// block, not this cap: a high cap costs nothing while the chain is calm.
///
/// On Outbe the cap is 10 base fees. A delivery that stays in the pool,
/// because the base fee went above its cap, also stops every
/// `submitReport` behind it: the key has one nonce sequence, and ZeroFee
/// removes the fee of a transaction, not its place in that sequence. Missed
/// checkpoints lead to a jail.
fn fee_cap(estimate: u128, base_fee: u128, priority_fee: u128, outbe: bool) -> u128 {
    match outbe {
        true => estimate.max(
            base_fee
                .saturating_mul(OUTBE_FEE_CAP_BASE_FEES)
                .saturating_add(priority_fee),
        ),
        false => estimate,
    }
}

/// The fee of try number `bumps`: 12.5% more for each try, as the upstream
/// gas escalator, and at most [`CANCEL_FEE_CAP`] times `fee`. A node accepts
/// a transaction with a nonce of the pool only with 10% more than the fee in
/// the pool.
fn bumped(fee: u128, bumps: u32) -> u128 {
    let cap = fee.saturating_mul(CANCEL_FEE_CAP);
    (0..bumps).fold(fee, |fee, _| fee.saturating_add(fee.div_ceil(8)).min(cap))
}

/// The fee fields of a transaction. `tip` is `None` for a legacy
/// transaction: `cap` is then its gas price.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fees {
    cap: u128,
    tip: Option<u128>,
}

impl Fees {
    /// As upstream: a chain with no base fee or a zero base fee gets a legacy
    /// transaction with the gas price of the node.
    async fn estimate(dest: &Chain) -> Result<Self> {
        let provider = dest.provider();
        let base_fee = provider
            .get_fee_history(1, BlockNumberOrTag::Latest, &[])
            .await?
            .latest_block_base_fee();
        Ok(match base_fee {
            None | Some(0) => Self {
                cap: provider.get_gas_price().await?,
                tip: None,
            },
            Some(base_fee) => {
                let fees = provider.estimate_eip1559_fees().await?;
                let tip = fees.max_priority_fee_per_gas;
                Self {
                    cap: fee_cap(fees.max_fee_per_gas, base_fee, tip, dest.outbe),
                    tip: Some(tip),
                }
            }
        })
    }

    fn apply(self, tx: TransactionRequest) -> TransactionRequest {
        match self.tip {
            None => tx.gas_price(self.cap),
            Some(tip) => tx.max_fee_per_gas(self.cap).max_priority_fee_per_gas(tip),
        }
    }

    /// The fees of cancel number `bumps`: this estimate with its bumps, and
    /// not less than one bump above `in_pool`, the known fees of the
    /// transaction in the pool.
    fn for_cancel(self, bumps: u32, in_pool: Option<Fees>) -> Self {
        let floor = in_pool.filter(|f| f.tip.is_some() == self.tip.is_some());
        Self {
            cap: bumped(self.cap, bumps).max(floor.map_or(0, |f| bumped(f.cap, 1))),
            tip: self.tip.map(|tip| {
                bumped(tip, bumps).max(floor.and_then(|f| f.tip).map_or(0, |t| bumped(t, 1)))
            }),
        }
    }
}

/// The first transaction of the key that is not in a block.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Stuck {
    nonce: u64,
    /// The last send with this nonce, or the first time the relayer saw it.
    since: Instant,
    /// Cancels that the relayer tried for this nonce.
    bumps: u32,
    /// The fees of the last send. `None`: this process did not send it.
    fees: Option<Fees>,
}

/// The transactions of the key that the relayer knows in the pool of one
/// chain.
#[derive(Default)]
struct Pool {
    /// The first one, with its time.
    head: Option<Stuck>,
    /// The fees of each transaction that this process sent, by nonce.
    fees: BTreeMap<u64, Fees>,
}

/// Decides what to do while `nonce` is the first transaction of the key in
/// the pool. `None`: wait. `Some(bumps)`: it is the first one for
/// [`CANCEL_AFTER`] or longer, send cancel number `bumps` now. `fees` are
/// the fees of the transaction when this process sent it.
fn cancel_now(
    stuck: &mut Option<Stuck>,
    nonce: u64,
    now: Instant,
    fees: Option<Fees>,
) -> Option<u32> {
    match stuck {
        Some(s) if s.nonce == nonce => (now.duration_since(s.since) >= CANCEL_AFTER).then(|| {
            s.bumps += 1;
            s.bumps
        }),
        // The transaction is the first one from now: a block took the
        // earlier ones, or this process did not send it (a `submitReport`, a
        // delivery before a restart). The time starts now.
        _ => {
            *stuck = Some(Stuck {
                nonce,
                since: now,
                bumps: 0,
                fees,
            });
            None
        }
    }
}

/// Length of one turn of the delivery order, in seconds: each next relayer
/// of a message waits one more turn before it sends. It is the same value for
/// every validator and every chain: a validator also uses it to decide if
/// another validator did not deliver a message in its turn, and all
/// validators must decide the same.
pub const RELAY_TURN_SECS: u64 = 20;

/// One running domain: the origin of its messages and the destination of the
/// messages of the other domains.
pub struct Chain {
    pub origin: Origin,
    pub providers: Vec<DynProvider>,
    pub period: ReorgPeriod,
    /// `HyperlaneController.ismByDomain` of this domain: the only ISM whose
    /// messages the relayer delivers to this chain.
    pub ism: Address,
    /// `HyperlaneController.relayByDomain` of this domain: the HyperlaneRelay
    /// that takes the deliveries to this chain. `None`: no delivery to this
    /// chain.
    pub relay: Option<Address>,
    /// This chain is Outbe: the liveness sends `submitReport` here with
    /// the same key and the same nonce sequence.
    pub outbe: bool,
    /// The provider in use. It moves after an RPC error.
    current: AtomicUsize,
    /// The transactions of the key that are not in a block yet.
    pool: Mutex<Pool>,
    /// The IGP of the Mailbox of this chain. See [`Chain::igp`].
    igp: tokio::sync::OnceCell<Address>,
}

impl Chain {
    pub fn new(
        origin: Origin,
        providers: Vec<DynProvider>,
        period: ReorgPeriod,
        ism: Address,
        outbe: bool,
    ) -> Self {
        Self {
            origin,
            providers,
            period,
            ism,
            relay: None,
            outbe,
            current: AtomicUsize::new(0),
            pool: Mutex::default(),
            igp: tokio::sync::OnceCell::new(),
        }
    }

    pub fn provider(&self) -> &DynProvider {
        &self.providers[self.current.load(Ordering::Relaxed) % self.providers.len()]
    }

    /// The IGP that takes the payments of the messages from this chain: the
    /// IGP in the required hook or in the default hook of the Mailbox, also
    /// one level inside an aggregation hook. Only its `GasPayment` events
    /// count. The first successful read stays for the life of this entry.
    pub async fn igp(&self) -> Result<Address> {
        let find = || async {
            find_igp(self.provider(), self.origin.mailbox)
                .await?
                .ok_or_else(|| RelayError::NoIgp(self.origin.domain).into())
        };
        self.igp.get_or_try_init(find).await.copied()
    }

    /// The index of the provider in use.
    pub fn endpoint(&self) -> usize {
        self.current.load(Ordering::Relaxed) % self.providers.len()
    }

    /// The next read uses the next endpoint.
    pub fn rotate(&self) {
        self.current.fetch_add(1, Ordering::Relaxed);
    }
}

/// The running domains. The daemon adds and removes them.
#[derive(Clone, Default)]
pub struct Chains(Arc<RwLock<HashMap<u32, Arc<Chain>>>>);

impl Chains {
    pub fn all(&self) -> Vec<Arc<Chain>> {
        self.0
            .read()
            .expect("chains lock")
            .values()
            .cloned()
            .collect()
    }

    pub fn get(&self, domain: u32) -> Option<Arc<Chain>> {
        self.0.read().expect("chains lock").get(&domain).cloned()
    }

    pub fn insert(&self, chain: Arc<Chain>) {
        self.0
            .write()
            .expect("chains lock")
            .insert(chain.origin.domain, chain);
    }

    pub fn retain(&self, keep: impl Fn(u32) -> bool) {
        self.0
            .write()
            .expect("chains lock")
            .retain(|domain, _| keep(*domain));
    }
}

/// The place of `me` in the delivery order of a message: 0 sends at once,
/// each next place waits one more turn. Every relayer calculates the same
/// order from the active validators, so the relayers do not talk. The order
/// is different for each message: the work of a stopped relayer goes to all
/// the others in equal parts. `None`: `me` is not an active validator and
/// has no turn.
pub fn turn_position(active: &[Address], me: Address, message_id: B256) -> Option<usize> {
    if !active.contains(&me) {
        return None;
    }
    let mine = turn_rank(message_id, &me);
    Some(
        active
            .iter()
            .filter(|v| turn_rank(message_id, v) < mine)
            .count(),
    )
}

/// The validator that has the first turn of a message: it sends at once.
pub fn turn_owner(active: &[Address], message_id: B256) -> Option<Address> {
    active
        .iter()
        .copied()
        .min_by_key(|validator| turn_rank(message_id, validator))
}

/// The place of `validator` in the delivery order of a message: a lower value
/// sends earlier.
fn turn_rank(message_id: B256, validator: &Address) -> B256 {
    let mut buf = [0u8; 52];
    buf[..32].copy_from_slice(message_id.as_slice());
    buf[32..].copy_from_slice(validator.as_slice());
    keccak256(buf)
}

pub async fn delivered(
    provider: &DynProvider,
    mailbox: Address,
    message_id: B256,
    block: BlockId,
) -> Result<bool> {
    let call = IMailbox::deliveredCall {
        messageId: message_id,
    };
    let out = eth_call(provider, mailbox, call.abi_encode(), block).await?;
    Ok(IMailbox::deliveredCall::abi_decode_returns(&out)?)
}

/// The validators and the threshold of the ISM that checks `message` on the
/// destination chain. The ISM must be `trusted`, the ISM of the
/// HyperlaneController.
///
/// The recipient contract names its ISM, and the sender chooses the
/// recipient. Without this check, any sender gives the relayer a validator
/// set of its own: the relayer then reads the storage locations that the
/// sender announced, and pays the gas for a message that no Outbe validator
/// checked.
pub async fn multisig_ism(
    provider: &DynProvider,
    mailbox: Address,
    recipient: B256,
    message: &[u8],
    trusted: Address,
) -> Result<(Vec<Address>, usize)> {
    let call = |to: Address, data: Vec<u8>| eth_call(provider, to, data, BlockId::latest());
    let message = Bytes::copy_from_slice(message);
    let recipient = Address::from_word(recipient);
    let out = call(
        mailbox,
        IMailbox::recipientIsmCall { recipient }.abi_encode(),
    )
    .await?;
    let mut ism = IMailbox::recipientIsmCall::abi_decode_returns(&out)?;
    for _ in 0..ISM_MAX_DEPTH {
        let out = call(ism, IIsm::moduleTypeCall {}.abi_encode()).await?;
        match IIsm::moduleTypeCall::abi_decode_returns(&out)? {
            ISM_ROUTING => {
                let route = IIsm::routeCall {
                    message: message.clone(),
                };
                let out = call(ism, route.abi_encode()).await?;
                ism = IIsm::routeCall::abi_decode_returns(&out)?;
            }
            ISM_MESSAGE_ID_MULTISIG => {
                if ism != trusted {
                    return Err(RelayError::ForeignIsm { ism, trusted }.into());
                }
                let read = IIsm::validatorsAndThresholdCall { message };
                let out = call(ism, read.abi_encode()).await?;
                let set = IIsm::validatorsAndThresholdCall::abi_decode_returns(&out)?;
                let count = set.validators.len();
                if count == 0 || count > MAX_VALIDATOR_SET_SIZE || set.threshold == 0 {
                    return Err(RelayError::BadValidatorSet {
                        ism,
                        validators: count,
                        threshold: set.threshold,
                    }
                    .into());
                }
                return Ok((set.validators, usize::from(set.threshold)));
            }
            module => return Err(RelayError::UnsupportedIsm { ism, module }.into()),
        }
    }
    Err(RelayError::UnsupportedIsm {
        ism,
        module: ISM_ROUTING,
    }
    .into())
}

/// True when the recipient has code on the destination chain. A message to
/// an address without code can never be delivered.
pub async fn is_contract(provider: &DynProvider, recipient: B256) -> Result<bool> {
    let code = provider.get_code_at(Address::from_word(recipient)).await?;
    Ok(!code.is_empty())
}

/// The announced storage locations of each validator on the origin chain.
pub async fn announced(
    provider: &DynProvider,
    validator_announce: Address,
    validators: &[Address],
) -> Result<Vec<Vec<String>>> {
    let call = IValidatorAnnounce::getAnnouncedStorageLocationsCall {
        validators: validators.to_vec(),
    };
    let out = eth_call(
        provider,
        validator_announce,
        call.abi_encode(),
        BlockId::latest(),
    )
    .await?;
    Ok(IValidatorAnnounce::getAnnouncedStorageLocationsCall::abi_decode_returns(&out)?)
}

/// The metadata of the message-id multisig ISM:
/// `hook (32) || root (32) || index (4) || signatures (65 each)`.
pub fn metadata(hook: Address, root: B256, index: u32, signatures: &[[u8; 65]]) -> Vec<u8> {
    let mut v = Vec::with_capacity(68 + 65 * signatures.len());
    v.extend_from_slice(hook.into_word().as_slice());
    v.extend_from_slice(root.as_slice());
    v.extend_from_slice(&index.to_be_bytes());
    for signature in signatures {
        v.extend_from_slice(signature);
    }
    v
}

async fn hook_type(provider: &DynProvider, hook: Address) -> Result<u8> {
    let call = IPostDispatchHook::hookTypeCall {}.abi_encode();
    let out = eth_call(provider, hook, call, BlockId::latest()).await?;
    Ok(IPostDispatchHook::hookTypeCall::abi_decode_returns(&out)?)
}

/// The IGP in the required hook or in the default hook of `mailbox`, also
/// one level inside an aggregation hook. `None`: these hooks have no IGP.
async fn find_igp(provider: &DynProvider, mailbox: Address) -> Result<Option<Address>> {
    let call = IMailbox::requiredHookCall {}.abi_encode();
    let out = eth_call(provider, mailbox, call, BlockId::latest()).await?;
    let required = IMailbox::requiredHookCall::abi_decode_returns(&out)?;
    let call = IMailbox::defaultHookCall {}.abi_encode();
    let out = eth_call(provider, mailbox, call, BlockId::latest()).await?;
    let default = IMailbox::defaultHookCall::abi_decode_returns(&out)?;
    for hook in [required, default] {
        let hooks = match hook_type(provider, hook).await? {
            HOOK_AGGREGATION => {
                let call = IAggregationHook::hooksCall {
                    message: Bytes::new(),
                };
                let out = eth_call(provider, hook, call.abi_encode(), BlockId::latest()).await?;
                IAggregationHook::hooksCall::abi_decode_returns(&out)?
            }
            _ => vec![hook],
        };
        for hook in hooks {
            if hook_type(provider, hook).await? == HOOK_IGP {
                return Ok(Some(hook));
            }
        }
    }
    Ok(None)
}

/// The destination gas that the sender paid to the IGP of `origin` for the
/// message `id` to `destination`, in the block `block` of its dispatch.
pub async fn paid_gas(origin: &Chain, id: B256, destination: u32, block: u64) -> Result<U256> {
    let filter = Filter::new()
        .address(origin.igp().await?)
        .event_signature(IInterchainGasPaymaster::GasPayment::SIGNATURE_HASH)
        .topic1(id)
        .topic2(B256::left_padding_from(&destination.to_be_bytes()))
        .from_block(block)
        .to_block(block);
    let mut paid = U256::ZERO;
    for log in origin.provider().get_logs(&filter).await? {
        let event = IInterchainGasPaymaster::GasPayment::decode_log_data(log.data())?;
        paid = paid.saturating_add(event.gasAmount);
    }
    Ok(paid)
}

/// As the upstream `OnChainFeeQuoting` policy with its default: the sender
/// paid for one half of the gas of the delivery or more. The estimate of the
/// node is higher than the real use, and the sender set its gas limit before
/// the state of the recipient changed, so the two values are never equal.
fn paid_enough(paid: U256, gas: u64) -> bool {
    paid.saturating_mul(U256::from(2)) >= U256::from(gas)
}

/// One message for the HyperlaneRelay.
pub struct Delivery<'a> {
    pub metadata: &'a [u8],
    pub message: &'a [u8],
}

/// The checks of the gas of one message. `paid` is the gas that the sender
/// paid to the IGP. `None`: the message needs no payment.
/// [`RelayError::Underpaid`] when the payment is less than one half of `gas`.
fn check_gas(gas: u64, paid: Option<U256>) -> Result<()> {
    if gas > MAX_DELIVERY_GAS {
        return Err(RelayError::GasAboveLimit {
            gas,
            limit: MAX_DELIVERY_GAS,
        }
        .into());
    }
    if let Some(paid) = paid.filter(|paid| !paid_enough(*paid, gas)) {
        return Err(RelayError::Underpaid { paid, gas }.into());
    }
    Ok(())
}

/// The dry run of one message: `Mailbox.process` as `relay` calls it.
/// Returns true when the Mailbox accepts the message. The gas of the call is
/// the gas of the message: see [`check_gas`].
///
/// A message that another relayer delivered, or that the ISM or the recipient
/// rejects, is an error and costs no gas. With `prove` it is not an error:
/// the result is false, and the relayer sends the message all the same. The
/// HyperlaneRelay then emits `Failed`, and the delivery check sees that this
/// relayer did its turn. A recipient can refuse one relayer.
pub async fn dry_run(
    dest: &Chain,
    relay: Address,
    delivery: &Delivery<'_>,
    (paid, prove): (Option<U256>, bool),
) -> Result<bool> {
    let call = IMailbox::processCall {
        metadata: Bytes::copy_from_slice(delivery.metadata),
        message: Bytes::copy_from_slice(delivery.message),
    };
    let tx = TransactionRequest::default()
        .from(relay)
        .to(dest.origin.mailbox)
        .input(Bytes::from(call.abi_encode()).into());
    match dest.provider().estimate_gas(tx).await {
        Ok(gas) => check_gas(gas, paid).map(|()| true),
        Err(_) if prove => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Sends `deliver(metadata, messages)` to `relay`, the HyperlaneRelay of the
/// destination chain, and returns the transaction hash. It does not wait for
/// the receipt: the caller reads `delivered` on a later look. Returns `None`
/// when the pool of the chain has [`MAX_IN_POOL`] transactions of the key.
///
/// The contract does not revert when the Mailbox rejects a message: it emits
/// a `Failed` event. The caller does the dry run of each message before:
/// see [`dry_run`]. A transaction has [`MAX_BATCH`] messages at most.
pub async fn deliver(
    dest: &Chain,
    wallet: &EthereumWallet,
    relay: Address,
    deliveries: &[Delivery<'_>],
) -> Result<Option<B256>> {
    let provider = dest.provider();
    let from = wallet.default_signer().address();
    let bytes = |d: &Delivery<'_>| {
        (
            Bytes::copy_from_slice(d.metadata),
            Bytes::copy_from_slice(d.message),
        )
    };
    let (metadata, messages) = deliveries.iter().map(bytes).unzip();
    let call = IHyperlaneRelay::deliverCall { metadata, messages };
    let tx = TransactionRequest::default()
        .from(from)
        .to(relay)
        .input(Bytes::from(call.abi_encode()).into());
    // The contract reverts when a Mailbox call has too little gas, so this
    // estimate is the gas at which each message has sufficient gas.
    let gas_limit = provider.estimate_gas(tx.clone()).await?;
    let gas_limit = gas_limit.saturating_add(GAS_LIMIT_BUFFER);
    // An RPC error here is an error of the attempt: a legacy transaction
    // has no fee cap.
    let fees = Fees::estimate(dest).await?;
    let mut tx = fees.apply(tx.gas_limit(gas_limit));
    let lock = send_lock(provider.get_chain_id().await?);
    let _one_at_a_time = lock.lock().await;
    let first = provider.get_transaction_count(from).await?;
    let in_pool = provider
        .get_transaction_count(from)
        .pending()
        .await?
        .saturating_sub(first);
    if in_pool > 0 {
        cancel(dest, wallet, first).await?;
    }
    if in_pool >= MAX_IN_POOL {
        debug!(domain = dest.origin.domain, %from, in_pool, "the pool is full; the delivery waits");
        return Ok(None);
    }
    let nonce = first + in_pool;
    tx.nonce = Some(nonce);
    let sent = ProviderBuilder::new()
        .wallet(wallet.clone())
        .connect_provider(provider.clone())
        .send_transaction(tx)
        .await?;
    let mut pool = dest.pool.lock().expect("pool lock");
    pool.fees.insert(nonce, fees);
    if in_pool == 0 {
        pool.head = Some(Stuck {
            nonce,
            since: Instant::now(),
            bumps: 0,
            fees: Some(fees),
        });
    }
    Ok(Some(*sent.tx_hash()))
}

/// Looks at the pool of `dest` when this process has a transaction there,
/// and cancels the first transaction of the key when it is the first one for
/// [`CANCEL_AFTER`] or longer. A delivery that is not in a block after its
/// turn stops every later transaction of the key: the deliveries and, on
/// Outbe, the liveness reports. The next relayer delivers its message.
pub async fn cancel_stuck(dest: &Chain, wallet: &EthereumWallet) -> Result<()> {
    {
        let pool = dest.pool.lock().expect("pool lock");
        if pool.head.is_none() && pool.fees.is_empty() {
            return Ok(());
        }
    }
    let provider = dest.provider();
    let from = wallet.default_signer().address();
    let lock = send_lock(provider.get_chain_id().await?);
    let _one_at_a_time = lock.lock().await;
    let first = provider.get_transaction_count(from).await?;
    let pending = provider.get_transaction_count(from).pending().await?;
    {
        let mut pool = dest.pool.lock().expect("pool lock");
        pool.fees = pool.fees.split_off(&first);
        if pending <= first {
            pool.head = None;
            return Ok(());
        }
    }
    cancel(dest, wallet, first).await
}

/// Cancels the transaction of the key at `nonce`, the first one in the pool,
/// when [`cancel_now`] says so: sends an empty transaction of the key to
/// itself with the same nonce and higher fees. The caller holds the send
/// lock of the chain. When the pool refuses the cancel, the next call sends
/// one with higher fees.
async fn cancel(dest: &Chain, wallet: &EthereumWallet, nonce: u64) -> Result<()> {
    let (bumps, in_pool) = {
        let mut pool = dest.pool.lock().expect("pool lock");
        let sent = pool.fees.get(&nonce).copied();
        let Some(bumps) = cancel_now(&mut pool.head, nonce, Instant::now(), sent) else {
            return Ok(());
        };
        (bumps, pool.head.and_then(|s| s.fees))
    };
    let provider = dest.provider();
    let from = wallet.default_signer().address();
    let fees = Fees::estimate(dest).await?.for_cancel(bumps, in_pool);
    let tx = TransactionRequest::default()
        .from(from)
        .to(from)
        .value(U256::ZERO);
    let gas = provider.estimate_gas(tx.clone()).await?;
    let mut tx = fees.apply(tx.gas_limit(gas));
    tx.nonce = Some(nonce);
    let sent = ProviderBuilder::new()
        .wallet(wallet.clone())
        .connect_provider(provider.clone())
        .send_transaction(tx)
        .await;
    match sent {
        Ok(sent) => {
            warn!(domain = dest.origin.domain, %from, nonce, cancel = bumps, hash = %sent.tx_hash(), "a transaction stays in the pool; cancel sent");
            let mut pool = dest.pool.lock().expect("pool lock");
            pool.fees.insert(nonce, fees);
            pool.head = Some(Stuck {
                nonce,
                since: Instant::now(),
                bumps,
                fees: Some(fees),
            });
            Ok(())
        }
        // The fees are not 10% above the fees in the pool. The time of the
        // nonce does not start again: the next call sends the next cancel.
        Err(error) if error.to_string().contains("underpriced") => {
            debug!(domain = dest.origin.domain, nonce, %error, "the pool refused the cancel");
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_turn_owner_has_position_zero() {
        let active: Vec<Address> = (1..=5).map(Address::repeat_byte).collect();
        for n in 0..20u8 {
            let id = B256::repeat_byte(n);
            let owner = turn_owner(&active, id).unwrap();
            assert_eq!(turn_position(&active, owner, id), Some(0));
        }
        assert_eq!(turn_owner(&[], B256::ZERO), None);
    }

    #[test]
    fn turn_order_is_a_permutation_that_depends_on_the_message() {
        let active: Vec<Address> = (1..=5).map(Address::repeat_byte).collect();
        let places = |id: u8| -> Vec<usize> {
            active
                .iter()
                .map(|v| turn_position(&active, *v, B256::repeat_byte(id)).unwrap())
                .collect()
        };
        let mut sorted = places(1);
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4]);
        // The same order on every relayer, another order for another message.
        assert_eq!(places(1), places(1));
        assert!((2..20).any(|id| places(id) != places(1)));
        // A relayer that is not an active validator has no turn.
        let outsider = Address::repeat_byte(9);
        assert_eq!(turn_position(&active, outsider, B256::ZERO), None);
    }

    #[test]
    fn fee_cap_of_outbe_is_ten_base_fees() {
        // Another chain: the estimate of the node, here 2 base fees + tip.
        assert_eq!(fee_cap(21, 10, 1, false), 21);
        // Outbe: 10 base fees + tip, so the delivery passes a base fee of 100.
        assert_eq!(fee_cap(21, 10, 1, true), 101);
        // A higher estimate stays.
        assert_eq!(fee_cap(500, 10, 1, true), 500);
    }

    #[test]
    fn a_cancel_fee_grows_to_three_estimates() {
        assert_eq!(bumped(800, 0), 800);
        // 12.5% for each try: above the 10% that a node needs.
        assert_eq!(bumped(800, 1), 900);
        assert_eq!(bumped(800, 2), 1013);
        assert_eq!(bumped(800, 50), 2400);
        // A small fee also grows. A zero tip stays zero.
        assert_eq!(bumped(1, 1), 2);
        assert_eq!(bumped(0, 5), 0);
        assert_eq!(bumped(u128::MAX, 3), u128::MAX);
    }

    #[test]
    fn a_cancel_is_above_the_estimate_and_above_the_fees_in_the_pool() {
        let estimate = Fees {
            cap: 800,
            tip: Some(80),
        };
        // The transaction in the pool is not known: only the estimate.
        let fees = estimate.for_cancel(1, None);
        assert_eq!((fees.cap, fees.tip), (900, Some(90)));
        // The market fell: the cancel is still one bump above the pool.
        let in_pool = Fees {
            cap: 4000,
            tip: Some(8),
        };
        let fees = estimate.for_cancel(1, Some(in_pool));
        assert_eq!((fees.cap, fees.tip), (4500, Some(90)));
        // Fees of another transaction type are not a floor.
        let legacy = Fees {
            cap: 4000,
            tip: None,
        };
        assert_eq!(estimate.for_cancel(1, Some(legacy)).cap, 900);
        assert_eq!(
            legacy.for_cancel(1, Some(estimate)),
            Fees {
                cap: 4500,
                tip: None
            }
        );
    }

    #[test]
    fn a_transaction_in_the_pool_waits_one_turn_then_gets_cancels() {
        let start = Instant::now();
        let late = start + CANCEL_AFTER;
        let mut stuck = None;
        // A transaction that this process did not send: the time starts now.
        assert_eq!(cancel_now(&mut stuck, 5, start, None), None);
        assert_eq!(
            cancel_now(&mut stuck, 5, late - Duration::from_secs(1), None),
            None
        );
        // After the turn: cancel 1. A refused cancel does not start the time
        // again, so the next call sends cancel 2.
        assert_eq!(cancel_now(&mut stuck, 5, late, None), Some(1));
        assert_eq!(cancel_now(&mut stuck, 5, late, None), Some(2));
        // A block took the transaction: the next nonce starts from zero.
        assert_eq!(cancel_now(&mut stuck, 6, late, None), None);
        assert_eq!(stuck.unwrap().bumps, 0);
        // A transaction that this process sent comes to the first place:
        // its time starts then, and its fees are known.
        let sent = Fees {
            cap: 800,
            tip: Some(80),
        };
        assert_eq!(cancel_now(&mut stuck, 7, late, Some(sent)), None);
        assert_eq!(stuck.unwrap().fees, Some(sent));
        assert_eq!(
            cancel_now(&mut stuck, 7, late + CANCEL_AFTER, None),
            Some(1)
        );
    }

    #[test]
    fn one_half_of_the_gas_is_enough() {
        let gas = 180_000;
        assert!(paid_enough(U256::from(180_000), gas));
        assert!(paid_enough(U256::from(90_000), gas));
        assert!(!paid_enough(U256::from(89_999), gas));
        assert!(!paid_enough(U256::ZERO, gas));
        assert!(paid_enough(U256::MAX, gas));
    }

    #[test]
    fn the_gas_of_a_message_has_a_limit_and_needs_one_half_paid() {
        let paid = Some(U256::from(90_000));
        assert!(check_gas(180_000, paid).is_ok());
        assert!(check_gas(180_001, paid).is_err());
        // A message that needs no payment.
        assert!(check_gas(MAX_DELIVERY_GAS, None).is_ok());
        assert!(check_gas(MAX_DELIVERY_GAS + 1, None).is_err());
    }

    #[test]
    fn metadata_layout() {
        let hook = Address::repeat_byte(0x11);
        let m = metadata(hook, B256::repeat_byte(0x22), 7, &[[3; 65], [4; 65]]);
        assert_eq!(m.len(), 68 + 130);
        assert_eq!(&m[..12], &[0; 12]);
        assert_eq!(&m[12..32], hook.as_slice());
        assert_eq!(&m[32..64], &[0x22; 32]);
        assert_eq!(&m[64..68], &[0, 0, 0, 7]);
        assert_eq!(&m[68..133], &[3; 65]);
        assert_eq!(&m[133..], &[4; 65]);
    }
}
