//! `paynote`: private payments through the PayNote pool.
//!
//! Note secrets live in the `--dir` directory (see [`store`]). Proofs are built
//! in-process and are not stored. The signer of a transaction only pays its
//! gas: the pool ignores the sender of every call except `deposit`.
//!
//! NB: there is no relayer yet, so the signer's address is visible on chain
//! beside each call it sends. That includes `register`: a handle names no
//! account, but the transaction that registers it has a sender.

mod store;
mod sync;

use std::path::PathBuf;

use alloy_primitives::{Address, Bytes, B256, U256};
use alloy_sol_types::SolCall;
use clap::{Args, Subcommand};
use eyre::{bail, ensure, Result};
use outbe_paynote::client::{self, open_announcement, LockedNote, Note, ReceiverBundle};
use outbe_paynote::context::{credis_collateral_context, withdraw_context};
use outbe_paynote::errors::PayNoteError;
use outbe_paynote::hash::{kyc_commitment, kyc_salt};
use outbe_paynote::precompile::{IPayNote, IPayNoteRegistry};
use outbe_paynote::registry;
use outbe_paynote::runtime::PAYNOTE_TRANSFER_TIMELOCK_SECS;
use outbe_system_common::addresses::{CREDIS_FACTORY_ADDRESS, PAYNOTE_ADDRESS};
use outbe_zk::codec::field_from_b256;
use serde::{Deserialize, Serialize};

use self::store::{find_locked, find_ordinary, transfer_secrets, word, Held, Saved, Store, Wallet};
use super::{parse_amount, require_signer};
use crate::abi::ICredisFactory;
use crate::rpc::Rpc;

const WATCH_FILE: &str = "watch.json";
/// Slack between the latest block and the block that includes the transfer.
const DEADLINE_MARGIN_SECS: u64 = 60 * 60;
/// How long `register` waits for its transaction, in one-second polls.
const REGISTER_POLLS: u32 = 60;

#[derive(Args)]
pub struct PaynoteArgs {
    /// Directory that holds the wallet seed and the note secrets.
    #[arg(long, default_value = ".paynotes", global = true)]
    dir: PathBuf,

    #[command(subcommand)]
    cmd: PaynoteCmd,
}

#[derive(Subcommand)]
pub enum PaynoteCmd {
    /// Print the receiver bundle to give to senders. Creates the wallet on first use.
    Address,
    /// Publish the receiver bundle under a handle, so senders can pay the handle.
    /// Run it again to publish the wallet's current keys.
    Register {
        /// 3 to 32 characters from `a-z`, `0-9`, `.`, `-` and `_`.
        #[arg(long)]
        handle: String,
        /// Withdraw the keys. The handle stays yours and nobody can pay it.
        #[arg(long)]
        revoke: bool,
    },
    /// List the local notes that are on chain and unspent.
    Notes {
        /// Also list spent notes and notes that are not on chain.
        #[arg(long)]
        all: bool,
    },
    /// Deposit into a new note.
    Deposit {
        /// Amount in base units.
        #[arg(long)]
        amount: String,
        /// ERC20 token; native COEN when omitted. Approve the pool for the token first.
        #[arg(long)]
        asset: Option<Address>,
    },
    /// Merge two to four notes of one asset into one note.
    Merge {
        /// Commitments of the notes, comma-separated. Unique prefixes work.
        #[arg(long, value_delimiter = ',', required = true)]
        notes: Vec<String>,
    },
    /// Lock part of a note to a recipient and announce it on chain.
    Transfer {
        /// Commitment of the note to pay from.
        #[arg(long)]
        note: String,
        /// The recipient's receiver bundle, `st:outbe:0x…`, or their registered handle.
        #[arg(long)]
        to: String,
        /// Amount in base units.
        #[arg(long)]
        amount: String,
        /// Attach the sender's KYC: the 32-byte value that the KYC proof
        /// exposes. The transfer publishes a salted commitment to it.
        ///
        /// NB: the pool does not verify it yet.
        #[arg(long)]
        kyc: Option<B256>,
    },
    /// Resolve a locked transfer: accept it, decline it, or refund it after its deadline.
    #[command(alias = "resolveTransfer")]
    ResolveTransfer {
        /// Commitment of the locked note.
        #[arg(long)]
        note: String,
        /// As the recipient, return the note to its sender.
        #[arg(long, conflicts_with = "refund")]
        decline: bool,
        /// As the sender, take the note back once its deadline has passed.
        #[arg(long)]
        refund: bool,
    },
    /// Pay part of a note out to a public address.
    Withdraw {
        /// Commitment of the note to spend.
        #[arg(long)]
        note: String,
        /// Amount in base units.
        #[arg(long)]
        amount: String,
        #[arg(long)]
        recipient: Address,
    },
    /// Issue the Credis of a reservation. A native COEN note gives the collateral.
    #[command(alias = "issueCredis")]
    IssueCredis {
        /// Commitment of the native COEN note to spend.
        #[arg(long)]
        note: String,
        /// Id of the Credis reservation. The signer must be its owner.
        #[arg(long)]
        reservation: U256,
    },
    /// Print transfers addressed to this wallet as they appear, and save them.
    WatchTransfers {
        /// First block to scan. Defaults to where the last run stopped.
        #[arg(long)]
        from_block: Option<u64>,
        /// Poll interval in seconds.
        #[arg(long, default_value = "5")]
        interval: u64,
    },
}

impl PaynoteArgs {
    pub async fn run(self, client: &(impl Rpc + Sync), private_key: Option<&str>) -> Result<()> {
        let session = Session::open(client, self.dir).await?;
        match self.cmd {
            PaynoteCmd::Address => {
                println!("{}", session.wallet.bundle()?);
                Ok(())
            }
            PaynoteCmd::Register { handle, revoke } => {
                session.register(private_key, &handle, revoke).await
            }
            PaynoteCmd::Notes { all } => session.notes(all).await,
            PaynoteCmd::Deposit { amount, asset } => {
                session.deposit(private_key, &amount, asset).await
            }
            PaynoteCmd::Merge { notes } => session.merge(private_key, &notes).await,
            PaynoteCmd::Transfer {
                note,
                to,
                amount,
                kyc,
            } => {
                session
                    .transfer(private_key, (&note, &to, &amount), kyc)
                    .await
            }
            PaynoteCmd::ResolveTransfer {
                note,
                decline,
                refund,
            } => session.resolve(private_key, &note, decline, refund).await,
            PaynoteCmd::Withdraw {
                note,
                amount,
                recipient,
            } => {
                session
                    .withdraw(private_key, &note, &amount, recipient)
                    .await
            }
            PaynoteCmd::IssueCredis { note, reservation } => {
                session.issue_credis(private_key, &note, reservation).await
            }
            PaynoteCmd::WatchTransfers {
                from_block,
                interval,
            } => session.watch(from_block, interval).await,
        }
    }
}

/// Run a proof off the async runtime: it takes about a second, and the first
/// one may download the proving parameters.
async fn prove<T: Send + 'static>(
    job: impl FnOnce() -> Result<T, PayNoteError> + Send + 'static,
) -> Result<T> {
    Ok(tokio::task::spawn_blocking(job).await??)
}

#[derive(Default, Serialize, Deserialize)]
struct Watch {
    next_block: u64,
}

struct Session<'a, R> {
    client: &'a R,
    store: Store,
    wallet: Wallet,
    chain_id: u64,
}

impl<'a, R: Rpc + Sync> Session<'a, R> {
    async fn open(client: &'a R, dir: PathBuf) -> Result<Self> {
        let chain_id = client.eth_chain_id().await?;
        let store = Store::open(dir)?;
        let wallet = store.wallet(chain_id)?;
        Ok(Self {
            client,
            store,
            wallet,
            chain_id,
        })
    }

    async fn view<C: SolCall>(&self, call: C) -> Result<C::Return> {
        let result = self
            .client
            .eth_call(PAYNOTE_ADDRESS, &call.abi_encode())
            .await?;
        Ok(C::abi_decode_returns(&result)?)
    }

    async fn send(&self, private_key: Option<&str>, call: impl SolCall, value: U256) -> Result<()> {
        let signer = require_signer(private_key)?;
        let hash = signer
            .send_tx(self.client, PAYNOTE_ADDRESS, call.abi_encode(), value)
            .await?;
        println!("Transaction sent: {hash}");
        Ok(())
    }

    /// Timestamp of the latest block, the pool's clock.
    async fn now(&self) -> Result<u64> {
        let block = self.client.eth_get_latest_block().await?;
        block["timestamp"]
            .as_str()
            .and_then(|hex| u64::from_str_radix(hex.trim_start_matches("0x"), 16).ok())
            .ok_or_else(|| eyre::eyre!("latest block has no timestamp"))
    }

    async fn status(&self, note: &Held) -> Result<&'static str> {
        let on_chain = self.view(IPayNote::hasCommitmentCall {
            commitment: note.commitment()?,
        });
        if !on_chain.await? {
            return Ok("not on chain");
        }
        let spent = self.view(IPayNote::isSpentCall {
            nullifier: note.nullifier()?,
        });
        Ok(match note {
            _ if spent.await? => "spent",
            Held::Ordinary(_) => "spendable",
            Held::Locked(locked) if locked.recipient_pk == self.wallet.recipient_pk()? => {
                "incoming"
            }
            Held::Locked(_) => "outgoing",
        })
    }

    async fn register(&self, key: Option<&str>, handle: &str, revoke: bool) -> Result<()> {
        require_signer(key)?;
        registry::handle_key(handle)?;
        let owner_key = self.wallet.owner_key()?;
        let owner = registry::owner_address(&owner_key)?;
        let lookup = IPayNoteRegistry::receiverOfCall {
            handle: handle.into(),
        };
        let entry = self.view(lookup.clone()).await?;
        ensure!(
            entry.owner.is_zero() || entry.owner == owner,
            "handle {handle} belongs to another wallet"
        );
        let keys = if revoke {
            [B256::ZERO; 3]
        } else {
            self.wallet.bundle()?.keys()?
        };
        let digest = registry::set_receiver_digest(self.chain_id, handle, keys, owner, entry.nonce);
        let call = IPayNoteRegistry::setReceiverCall {
            handle: handle.into(),
            recipientPk: keys[0],
            viewX: keys[1],
            viewY: keys[2],
            newOwner: owner,
            signature: registry::sign(&digest, &owner_key)?.into(),
        };
        self.send(key, call, U256::ZERO).await?;

        // Another registration may land first. Do not report a handle that
        // points to someone else's keys.
        for _ in 0..REGISTER_POLLS {
            let now = self.view(lookup.clone()).await?;
            if now.nonce > entry.nonce {
                ensure!(
                    now.owner == owner && [now.recipientPk, now.viewX, now.viewY] == keys,
                    "handle {handle} was taken by another wallet first"
                );
                println!(
                    "{handle}: {}",
                    if revoke { "revoked" } else { "registered" }
                );
                return Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        bail!("the registration of {handle} is not on chain yet, check it again later");
    }

    /// The bundle that `to` names: a bundle itself, or a registered handle.
    async fn receiver(&self, to: &str) -> Result<ReceiverBundle> {
        if to.starts_with("st:outbe:") {
            return Ok(ReceiverBundle::parse(to, self.chain_id)?);
        }
        registry::handle_key(to)?;
        let entry = self
            .view(IPayNoteRegistry::receiverOfCall { handle: to.into() })
            .await?;
        ensure!(!entry.owner.is_zero(), "handle {to} is not registered");
        let keys = [entry.recipientPk, entry.viewX, entry.viewY];
        ensure!(keys != [B256::ZERO; 3], "handle {to} is revoked");
        let (recipient_pk, view_key) = registry::receiver_keys(&keys[0], &keys[1], &keys[2])?;
        let bundle = ReceiverBundle {
            chain_id: self.chain_id,
            recipient_pk,
            view_key,
        };
        // The entry can change. Show what the payment is locked to.
        println!("{to} is {bundle} (version {})", entry.nonce);
        Ok(bundle)
    }

    async fn notes(&self, all: bool) -> Result<()> {
        for note in self.store.notes(self.chain_id)? {
            let status = self.status(&note).await?;
            if all || !matches!(status, "spent" | "not on chain") {
                println!(
                    "{}  {status:<12}  {}  {}",
                    note.commitment()?,
                    asset_name(note.asset()),
                    note.amount()
                );
            }
        }
        Ok(())
    }

    async fn deposit(
        &self,
        signer: Option<&str>,
        amount: &str,
        asset: Option<Address>,
    ) -> Result<()> {
        let amount = parse_amount(amount)?;
        let asset = asset.unwrap_or(Address::ZERO);
        let key = self.store.next_note_key(self.chain_id)?;
        let note = Note::new(self.chain_id, key, asset, amount)?;
        self.store.add([Saved::ordinary(&note)?])?;
        let call = IPayNote::depositCall {
            asset,
            amount,
            noteSn: word(&note.serial)?,
        };
        let value = if asset.is_zero() { amount } else { U256::ZERO };
        self.send(signer, call, value).await?;
        println!("Note: {}", word(&note.commitment)?);
        Ok(())
    }

    async fn merge(&self, key: Option<&str>, prefixes: &[String]) -> Result<()> {
        require_signer(key)?;
        let held = self.store.notes(self.chain_id)?;
        let mut inputs = Vec::new();
        let mut total = U256::ZERO;
        for prefix in prefixes {
            let note = find_ordinary(&held, prefix)?.clone();
            total = total
                .checked_add(note.amount)
                .ok_or_else(|| eyre::eyre!("merged amount overflows"))?;
            inputs.push(note);
        }
        ensure!(
            inputs.iter().all(|note| note.asset == inputs[0].asset),
            "merged notes must hold one asset"
        );
        let output_key = self.store.next_note_key(self.chain_id)?;
        let output = Note::new(self.chain_id, output_key, inputs[0].asset, total)?;
        self.store.add([Saved::ordinary(&output)?])?;

        let tree = sync::tree(self.client, &self.store, self.chain_id).await?;
        let (chain_id, merged) = (self.chain_id, output.clone());
        let proof = prove(move || {
            let inputs: Vec<&Note> = inputs.iter().collect();
            client::merge_proof(chain_id, &tree, &inputs, &merged)
        })
        .await?;
        let call = IPayNote::mergePayNotesCall {
            proof: proof.into(),
        };
        self.send(key, call, U256::ZERO).await?;
        println!("Note: {}", word(&output.commitment)?);
        Ok(())
    }

    async fn transfer(
        &self,
        key: Option<&str>,
        (note, to, amount): (&str, &str, &str),
        kyc: Option<B256>,
    ) -> Result<()> {
        require_signer(key)?;
        let held = self.store.notes(self.chain_id)?;
        let note = find_ordinary(&held, note)?.clone();
        let bundle = self.receiver(to).await?;
        let amount = parse_amount(amount)?;
        ensure!(amount <= note.amount, "the note holds only {}", note.amount);

        // The refund key differs per transfer: the recipient sees its serial
        // and must not be able to link two payments of one sender.
        let (refund_key, rho, ephemeral) = transfer_secrets(&note.key)?;
        let refund = Note::new(self.chain_id, refund_key, note.asset, amount)?;
        let deadline = self
            .now()
            .await?
            .saturating_add(PAYNOTE_TRANSFER_TIMELOCK_SECS)
            .saturating_add(DEADLINE_MARGIN_SECS);
        let mut locked = LockedNote::new(
            self.chain_id,
            (bundle.recipient_pk, refund.serial, rho),
            deadline,
            note.asset,
            amount,
        )?;
        if let Some(inner) = kyc {
            locked.kyc_commitment = kyc_commitment(field_from_b256(&inner)?, rho)?;
        }
        let announcement = client::seal_announcement(
            &bundle,
            &ephemeral,
            word(&locked.commitment)?,
            &locked.details(),
        )?;
        let change = note.change(self.chain_id, amount)?;
        // The refund note exists on chain only if the transfer is declined or refunded.
        let mut created = vec![Saved::locked(&locked)?, Saved::ordinary(&refund)?];
        if let Some(change) = &change {
            created.push(Saved::ordinary(change)?);
        }
        self.store.add(created)?;

        let tree = sync::tree(self.client, &self.store, self.chain_id).await?;
        let (chain_id, sealed, sent) = (self.chain_id, announcement.clone(), locked.clone());
        let proof = prove(move || {
            let (index, _) = client::witness(&tree, note.commitment)?;
            client::transfer_proof(chain_id, &tree, index, &note, (&sent, &sealed))
        })
        .await?;
        let call = IPayNote::transferCall {
            proof: proof.into(),
            ephemeralPubKey: announcement.ephemeral_pub_key.into(),
            metadata: announcement.metadata.into(),
            kycProof: Bytes::new(),
        };
        self.send(key, call, U256::ZERO).await?;
        println!("Locked note: {}", word(&locked.commitment)?);
        if kyc.is_some() {
            println!("KYC commitment: {}", word(&locked.kyc_commitment)?);
        }
        if let Some(change) = change {
            println!("Change note: {}", word(&change.commitment)?);
        }
        Ok(())
    }

    async fn resolve(
        &self,
        key: Option<&str>,
        note: &str,
        decline: bool,
        refund: bool,
    ) -> Result<()> {
        require_signer(key)?;
        let held = self.store.notes(self.chain_id)?;
        let locked = find_locked(&held, note)?.clone();
        let now = self.now().await?;
        let (auth_key, output_serial) = if refund {
            // The sender saved the refund note beside the locked one.
            let refund_key = held.iter().find_map(|held| match held {
                Held::Ordinary(note) if note.serial == locked.sender_serial => Some(note.key),
                _ => None,
            });
            let Some(refund_key) = refund_key else {
                bail!("this wallet did not send that note");
            };
            ensure!(
                locked.deadline <= now,
                "the refund opens at {}, the chain time is {now}",
                locked.deadline
            );
            (refund_key, locked.sender_serial)
        } else {
            ensure!(
                locked.recipient_pk == self.wallet.recipient_pk()?,
                "that note is not locked to this wallet; use --refund to take back a note you sent"
            );
            let serial = if decline {
                locked.sender_serial
            } else {
                let output_key = self.store.next_note_key(self.chain_id)?;
                let output = Note::new(self.chain_id, output_key, locked.asset, locked.amount)?;
                self.store.add([Saved::ordinary(&output)?])?;
                output.serial
            };
            (self.wallet.receive_key(), serial)
        };
        let output = outbe_paynote::hash::note_commitment(
            self.chain_id,
            output_serial,
            locked.asset,
            locked.amount,
        )?;

        let tree = sync::tree(self.client, &self.store, self.chain_id).await?;
        let chain_id = self.chain_id;
        let proof = prove(move || {
            let (index, _) = client::witness(&tree, locked.commitment)?;
            let auth = (auth_key, now);
            client::claim_proof(chain_id, &tree, index, &locked, auth, output_serial)
        })
        .await?;
        let call = IPayNote::resolveTransferCall {
            proof: proof.into(),
        };
        self.send(key, call, U256::ZERO).await?;
        if !decline {
            println!("Note: {}", word(&output)?);
        }
        Ok(())
    }

    async fn withdraw(
        &self,
        key: Option<&str>,
        note: &str,
        amount: &str,
        recipient: Address,
    ) -> Result<()> {
        require_signer(key)?;
        let held = self.store.notes(self.chain_id)?;
        let note = find_ordinary(&held, note)?.clone();
        let amount = parse_amount(amount)?;
        ensure!(amount <= note.amount, "the note holds only {}", note.amount);
        let context = withdraw_context(recipient)?;
        let change = note.change(self.chain_id, amount)?;
        if let Some(change) = &change {
            self.store.add([Saved::ordinary(change)?])?;
        }

        let tree = sync::tree(self.client, &self.store, self.chain_id).await?;
        let chain_id = self.chain_id;
        let proof = prove(move || {
            let (index, _) = client::witness(&tree, note.commitment)?;
            client::spend_proof(chain_id, &tree, index, &note, context, amount)
        })
        .await?;
        let call = IPayNote::withdrawCall {
            proof: proof.into(),
            recipient,
        };
        self.send(key, call, U256::ZERO).await?;
        if let Some(change) = change {
            println!("Change note: {}", word(&change.commitment)?);
        }
        Ok(())
    }

    /// Spends exactly the collateral of the reservation from a native COEN note and issues
    /// its Credis. The pool moves the collateral to the Credis module.
    async fn issue_credis(&self, key: Option<&str>, note: &str, reservation: U256) -> Result<()> {
        let signer = require_signer(key)?;
        let held = self.store.notes(self.chain_id)?;
        let note = find_ordinary(&held, note)?.clone();
        ensure!(
            note.asset.is_zero(),
            "the collateral must be a native COEN note"
        );
        let call = ICredisFactory::getCredisReservationCall {
            credisReservationId: reservation,
        };
        let terms = self
            .client
            .eth_call(CREDIS_FACTORY_ADDRESS, &call.abi_encode())
            .await?;
        let terms = ICredisFactory::getCredisReservationCall::abi_decode_returns(&terms)?;
        let collateral = terms.collateralMinor;
        ensure!(!collateral.is_zero(), "no reservation {reservation}");
        ensure!(
            collateral <= note.amount,
            "the note holds {}, the collateral is {collateral}",
            note.amount
        );
        let context = credis_collateral_context(reservation, collateral)?;
        let change = note.change(self.chain_id, collateral)?;
        if let Some(change) = &change {
            self.store.add([Saved::ordinary(change)?])?;
        }

        let tree = sync::tree(self.client, &self.store, self.chain_id).await?;
        let chain_id = self.chain_id;
        let proof = prove(move || {
            let (index, _) = client::witness(&tree, note.commitment)?;
            client::spend_proof(chain_id, &tree, index, &note, context, collateral)
        })
        .await?;
        let call = ICredisFactory::issueCredisCall {
            credisReservationId: reservation,
            payNoteProof: proof.into(),
        };
        let hash = signer
            .send_tx(
                self.client,
                CREDIS_FACTORY_ADDRESS,
                call.abi_encode(),
                U256::ZERO,
            )
            .await?;
        println!("Transaction sent: {hash}");
        println!("Collateral: {collateral}");
        if let Some(change) = change {
            println!("Change note: {}", word(&change.commitment)?);
        }
        Ok(())
    }

    /// The transfers in blocks `from..=to` that this wallet can resolve.
    async fn incoming(&self, from: u64, to: u64) -> Result<Vec<(u64, LockedNote)>> {
        let (view_secret, recipient_pk) = (self.wallet.view_secret(), self.wallet.recipient_pk()?);
        let mut found = Vec::new();
        for (block, event) in
            sync::events::<IPayNote::NoteTransferred>(self.client, from, to).await?
        {
            let Some(details) =
                open_announcement(&view_secret, recipient_pk, self.chain_id, &event)
            else {
                continue;
            };
            let locked = LockedNote {
                kyc_commitment: details.kyc_commitment,
                ..LockedNote::new(
                    self.chain_id,
                    (recipient_pk, details.sender_serial, details.rho),
                    event.deadline,
                    event.asset,
                    details.amount,
                )?
            };
            found.push((block, locked));
        }
        Ok(found)
    }

    /// Scan from `next` to the latest block, print and save what is found, and
    /// return the block to scan from next time.
    ///
    /// NB: a transfer in a block that is later reorganized away stays in the
    /// store and shows as "not on chain".
    async fn watch_tick(&self, next: u64) -> Result<u64> {
        let latest = self.client.eth_block_number().await?;
        if next > latest {
            return Ok(next);
        }
        for (block, locked) in self.incoming(next, latest).await? {
            self.store.add([Saved::locked(&locked)?])?;
            println!(
                "Incoming transfer in block {block}: {} {}, note {}, refundable by the sender after {}",
                locked.amount,
                asset_name(locked.asset),
                word(&locked.commitment)?,
                locked.deadline
            );
            let kyc = word(&locked.kyc_commitment)?;
            if !kyc.is_zero() {
                // NB: nothing has verified the commitment. The sender opens it
                // with the value their KYC proof exposes and this salt.
                println!(
                    "  KYC commitment {kyc}, salt {}",
                    word(&kyc_salt(locked.rho)?)?
                );
            }
        }
        let next = latest.saturating_add(1);
        self.store.write(WATCH_FILE, &Watch { next_block: next })?;
        Ok(next)
    }

    async fn watch(&self, from_block: Option<u64>, interval: u64) -> Result<()> {
        let saved: Watch = self.store.read(WATCH_FILE)?.unwrap_or_default();
        let mut next = from_block.unwrap_or(saved.next_block);
        println!("Watching transfers to {}", self.wallet.bundle()?);
        loop {
            next = self.watch_tick(next).await?;
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
    }
}

fn asset_name(asset: Address) -> String {
    if asset.is_zero() {
        "COEN".to_string()
    } else {
        asset.to_string()
    }
}

#[cfg(test)]
mod tests;
