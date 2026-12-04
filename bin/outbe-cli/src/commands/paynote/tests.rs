use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;

use alloy_primitives::{Address, U256};
use alloy_sol_types::{SolCall, SolEvent, SolValue};
use clap::Parser;
use outbe_paynote::client::{seal_announcement, LockedNote, Note};
use outbe_paynote::precompile::IPayNote;
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use serde_json::{json, Value};

use super::store::{
    find, find_locked, find_ordinary, random_field, transfer_secrets, word, Saved, Store,
};
use super::*;
use crate::rpc::mock::{call_map, MockRpc};

const CHAIN_ID: u64 = 7;

#[derive(Parser)]
struct Harness {
    #[command(flatten)]
    args: PaynoteArgs,
}

fn parse(args: &[&str]) -> Result<PaynoteArgs, clap::Error> {
    Harness::try_parse_from(std::iter::once(&"paynote").chain(args)).map(|harness| harness.args)
}

fn log<E: SolEvent>(block: u64, event: &E) -> Value {
    let data = event.encode_log_data();
    json!({
        "blockNumber": format!("{block:#x}"),
        "topics": data.topics(),
        "data": data.data,
    })
}

fn rpc(logs: Vec<Value>) -> MockRpc {
    MockRpc {
        chain_id: Ok(CHAIN_ID),
        block_number: Ok(10),
        logs,
        ..Default::default()
    }
}

/// A transfer of `amount` locked and announced to the wallet in `store`.
fn transfer_to(store: &Store, amount: u64) -> IPayNote::PayNoteTransferred {
    let bundle = store.wallet(CHAIN_ID).unwrap().bundle().unwrap();
    let parties = (bundle.recipient_pk, random_field(), random_field());
    let locked = LockedNote::new(CHAIN_ID, parties, 99, Address::ZERO, U256::from(amount)).unwrap();
    let commitment = word(&locked.commitment).unwrap();
    let ephemeral = outbe_zk::primitive::curve::base_to_scalar(&random_field());
    let sealed = seal_announcement(&bundle, &ephemeral, commitment, &locked.details()).unwrap();
    IPayNote::PayNoteTransferred {
        asset: locked.asset,
        lockedCommitment: commitment,
        nullifier: word(&locked.nullifier).unwrap(),
        deadline: locked.deadline,
        ephemeralPubKey: sealed.ephemeral_pub_key.into(),
        metadata: sealed.metadata.into(),
    }
}

#[test]
fn the_commands_parse() {
    let args = parse(&["merge", "--notes", "ab,cd,ef"]).unwrap();
    assert_eq!(args.dir, PathBuf::from(".paynotes"));
    assert!(matches!(args.cmd, PaynoteCmd::Merge { notes } if notes.len() == 3));

    let args = parse(&["completeTransfer", "--note", "ab", "--return", "--dir", "x"]).unwrap();
    assert_eq!(args.dir, PathBuf::from("x"));
    assert!(matches!(
        args.cmd,
        PaynoteCmd::CompleteTransfer {
            return_note: true,
            decline: false,
            ..
        }
    ));

    assert!(parse(&["complete-transfer", "--note", "ab", "--return", "--decline"]).is_err());
    assert!(parse(&["watch-transfers", "--from-block", "3"]).is_ok());
    assert!(parse(&["merge"]).is_err());
}

#[test]
fn the_store_keeps_secrets_private_and_finds_notes_by_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("paynote")).unwrap();

    // The wallet is created once and read back unchanged.
    let bundle = store.wallet(CHAIN_ID).unwrap().bundle().unwrap();
    assert_eq!(store.wallet(CHAIN_ID).unwrap().bundle().unwrap(), bundle);
    assert!(store.wallet(CHAIN_ID + 1).is_err());

    // The seed alone reproduces the keys: a copy of the wallet file gives the
    // same bundle, and continues the note keys where the original stopped.
    let (first, second) = (
        store.next_note_key(CHAIN_ID).unwrap(),
        store.next_note_key(CHAIN_ID).unwrap(),
    );
    assert_ne!(first, second);
    let copy = Store::open(dir.path().join("copy")).unwrap();
    std::fs::copy(
        dir.path().join("paynote/wallet.json"),
        dir.path().join("copy/wallet.json"),
    )
    .unwrap();
    assert_eq!(copy.wallet(CHAIN_ID).unwrap().bundle().unwrap(), bundle);
    assert_eq!(
        copy.next_note_key(CHAIN_ID).unwrap(),
        store.next_note_key(CHAIN_ID).unwrap()
    );
    // A transfer's secrets depend only on the key of the note it spends.
    assert_eq!(
        transfer_secrets(&first).unwrap(),
        transfer_secrets(&first).unwrap()
    );
    assert_ne!(
        transfer_secrets(&first).unwrap(),
        transfer_secrets(&second).unwrap()
    );

    let note = Note::new(CHAIN_ID, random_field(), Address::ZERO, U256::from(5)).unwrap();
    let parties = (random_field(), random_field(), random_field());
    let locked = LockedNote::new(CHAIN_ID, parties, 9, Address::ZERO, U256::from(3)).unwrap();
    let saved = [
        Saved::ordinary(&note).unwrap(),
        Saved::locked(&locked).unwrap(),
    ];
    store.add(saved.clone()).unwrap();
    // Adding a note twice keeps one copy.
    store.add(saved).unwrap();

    let held = store.notes(CHAIN_ID).unwrap();
    assert_eq!(held.len(), 2);
    let commitment = word(&note.commitment).unwrap().to_string();
    assert_eq!(find_ordinary(&held, &commitment[..12]).unwrap(), &note);
    assert!(find_locked(&held, &commitment).is_err());
    let commitment = hex::encode(word(&locked.commitment).unwrap());
    assert_eq!(find_locked(&held, &commitment).unwrap(), &locked);
    assert!(find(&held, "").is_err());

    for file in ["wallet.json", "notes.json"] {
        let mode = std::fs::metadata(dir.path().join("paynote").join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
}

#[tokio::test]
async fn watching_saves_only_transfers_to_this_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let (mine, other) = (dir.path().join("mine"), dir.path().join("other"));
    let to_me = transfer_to(&Store::open(mine.clone()).unwrap(), 40);
    let to_other = transfer_to(&Store::open(other).unwrap(), 60);
    let client = rpc(vec![log(3, &to_other), log(4, &to_me)]);
    let session = Session::open(&client, mine).await.unwrap();

    assert_eq!(session.watch_tick(0).await.unwrap(), 11);

    let held = session.store.notes(CHAIN_ID).unwrap();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].commitment().unwrap(), to_me.lockedCommitment);
    assert_eq!(held[0].amount(), U256::from(40));
    // The cursor is saved, and a caught-up scan asks for nothing.
    let saved: Watch = session.store.read(WATCH_FILE).unwrap().unwrap();
    assert_eq!(saved.next_block, 11);
    assert_eq!(session.watch_tick(11).await.unwrap(), 11);
}

fn new_note(leaf_index: u32) -> IPayNote::PayNoteCreated {
    IPayNote::PayNoteCreated {
        commitment: word(&random_field()).unwrap(),
        leafIndex: leaf_index,
        rootAfter: Default::default(),
        asset: Address::ZERO,
        amountMinor: U256::ZERO,
    }
}

fn known_root(known: bool) -> Option<crate::rpc::mock::EthCallMap> {
    let key = (PAYNOTE_ADDRESS, IPayNote::isKnownRootCall::SELECTOR);
    Some(call_map(HashMap::from([(key, known.abi_encode())])))
}

#[tokio::test]
async fn the_tree_is_rebuilt_from_events_and_checked_against_the_pool() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().to_path_buf()).unwrap();
    let leaves = [new_note(0), new_note(1)];
    let logs = vec![log(2, &leaves[1]), log(1, &leaves[0])];

    // A root the pool does not know is rejected, and nothing is cached.
    let mut client = rpc(logs);
    client.eth_call_map = known_root(false);
    assert!(sync::tree(&client, &store, CHAIN_ID).await.is_err());

    client.eth_call_map = known_root(true);
    let tree = sync::tree(&client, &store, CHAIN_ID).await.unwrap();
    let expected: Vec<_> = leaves.iter().map(|leaf| leaf.commitment).collect();
    let actual: Vec<_> = tree
        .leaves()
        .iter()
        .map(|leaf| word(leaf).unwrap())
        .collect();
    assert_eq!(actual, expected);

    // The next run resumes after the scanned blocks and appends the new leaf.
    client.block_number = Ok(20);
    client.logs = vec![log(15, &new_note(2))];
    let tree = sync::tree(&client, &store, CHAIN_ID).await.unwrap();
    assert_eq!(tree.leaves().len(), 3);

    // A missing leaf means the node lacks history.
    client.block_number = Ok(30);
    client.logs = vec![log(25, &new_note(4))];
    assert!(sync::tree(&client, &store, CHAIN_ID).await.is_err());
}

/// A node that holds only the real PayNote pool, over in-memory storage. Each
/// gas estimate executes its call, since `send_tx` estimates once per
/// transaction. Every event sits in a block of its own.
struct PoolNode {
    provider: std::sync::Mutex<outbe_primitives::storage::hashmap::HashMapStorageProvider>,
}

const NOW: u64 = 1_700_000_000;

impl PoolNode {
    fn new() -> Self {
        let mut provider =
            outbe_primitives::storage::hashmap::HashMapStorageProvider::new(CHAIN_ID);
        provider.set_timestamp(U256::from(NOW));
        Self {
            provider: std::sync::Mutex::new(provider),
        }
    }

    fn call(&self, data: &[u8], value: U256) -> Result<Vec<u8>> {
        let mut provider = self.provider.lock().unwrap();
        // The pool holds what was deposited; the in-memory storage moves no value in.
        let held = provider.get_balance(PAYNOTE_ADDRESS);
        provider.set_balance(PAYNOTE_ADDRESS, held + value);
        provider
            .enter(|storage| {
                outbe_paynote::precompile::dispatch(storage, data, Address::ZERO, value)
            })
            .map(|output| output.to_vec())
            .map_err(|error| eyre::eyre!("{error:?}"))
    }

    fn balance(&self, address: Address) -> U256 {
        self.provider.lock().unwrap().get_balance(address)
    }
}

impl Rpc for PoolNode {
    async fn eth_call(&self, _to: Address, data: &[u8]) -> Result<Vec<u8>> {
        self.call(data, U256::ZERO)
    }
    async fn eth_block_number(&self) -> Result<u64> {
        Ok(self.provider.lock().unwrap().get_ordered_events().len() as u64)
    }
    async fn eth_chain_id(&self) -> Result<u64> {
        Ok(CHAIN_ID)
    }
    async fn eth_gas_price(&self) -> Result<U256> {
        Ok(U256::from(7))
    }
    async fn eth_get_transaction_count(&self, _address: Address) -> Result<u64> {
        Ok(0)
    }
    async fn eth_estimate_gas(
        &self,
        _from: Address,
        _to: Address,
        data: &[u8],
        value: U256,
    ) -> Result<u64> {
        self.call(data, value).map(|_| 21_000)
    }
    async fn eth_send_raw_transaction(&self, _raw_tx: &[u8]) -> Result<String> {
        Ok("0xfeed".to_string())
    }
    async fn outbe_consensus_status(&self) -> Result<Value> {
        Ok(Value::Null)
    }
    async fn eth_get_block_by_number(&self, _block: u64) -> Result<Value> {
        self.eth_get_latest_block().await
    }
    async fn eth_get_latest_block(&self) -> Result<Value> {
        Ok(json!({ "baseFeePerGas": "0x7", "timestamp": format!("{NOW:#x}") }))
    }
    async fn eth_get_logs(
        &self,
        _address: Address,
        topic0: alloy_primitives::B256,
        from: u64,
        to: u64,
    ) -> Result<Vec<Value>> {
        let provider = self.provider.lock().unwrap();
        Ok((1u64..)
            .zip(provider.get_ordered_events())
            .filter(|(block, log)| {
                (from..=to).contains(block) && log.data.topics().first() == Some(&topic0)
            })
            .map(|(block, log)| {
                json!({
                    "blockNumber": format!("{block:#x}"),
                    "topics": log.data.topics(),
                    "data": log.data.data,
                })
            })
            .collect())
    }
}

/// The commitments of the local notes that the pool reports as `status`.
async fn notes_in(session: &Session<'_, PoolNode>, status: &str) -> Vec<(String, U256)> {
    let mut found = Vec::new();
    for note in session.store.notes(CHAIN_ID).unwrap() {
        if session.status(&note).await.unwrap() == status {
            found.push((note.commitment().unwrap().to_string(), note.amount()));
        }
    }
    found
}

/// The whole flow against the real pool with real proofs: Alice deposits twice,
/// merges, and transfers 40 to Bob's bundle. Bob learns of it from the event
/// alone, accepts it and withdraws to a public address.
#[tokio::test]
async fn a_payment_travels_from_a_deposit_to_a_withdrawal() {
    let key = Some("0x1111111111111111111111111111111111111111111111111111111111111111");
    let dir = tempfile::tempdir().unwrap();
    let node = PoolNode::new();
    let alice = Session::open(&node, dir.path().join("alice"))
        .await
        .unwrap();
    let bob = Session::open(&node, dir.path().join("bob")).await.unwrap();

    alice.deposit(key, "100", None).await.unwrap();
    alice.deposit(key, "50", None).await.unwrap();
    let deposits = notes_in(&alice, "spendable").await;
    assert_eq!(deposits.len(), 2);
    alice
        .merge(key, &[deposits[0].0.clone(), deposits[1].0.clone()])
        .await
        .unwrap();
    let merged = notes_in(&alice, "spendable").await;
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].1, U256::from(150));

    // Bob publishes his bundle under a handle. Alice cannot take the handle,
    // and she pays it without ever seeing the bundle.
    bob.set_receiver(key, "bob.shop", false).await.unwrap();
    assert!(alice.set_receiver(key, "bob.shop", false).await.is_err());
    assert_eq!(
        alice.receiver("bob.shop").await.unwrap(),
        bob.wallet.bundle().unwrap()
    );
    assert!(alice.receiver("carol").await.is_err());
    // Alice attaches her KYC. Bob reads its commitment from the event.
    let kyc = B256::with_last_byte(7);
    alice
        .transfer(key, (&merged[0].0, "bob.shop", "40"), Some(kyc))
        .await
        .unwrap();
    let change = notes_in(&alice, "spendable").await;
    assert_eq!(change.len(), 1);
    assert_eq!(change[0].1, U256::from(110));
    assert_eq!(notes_in(&alice, "outgoing").await.len(), 1);
    // The deadline has not passed, so Alice cannot take the note back.
    let sent = notes_in(&alice, "outgoing").await.remove(0).0;
    assert!(alice.complete(key, &sent, false, true).await.is_err());
    // Nor can she accept a note locked to Bob.
    assert!(alice.complete(key, &sent, false, false).await.is_err());

    // Bob knows nothing until he scans the pool's events.
    assert!(notes_in(&bob, "incoming").await.is_empty());
    bob.watch_tick(0).await.unwrap();
    let incoming = notes_in(&bob, "incoming").await;
    assert_eq!(incoming.len(), 1);
    assert_eq!(incoming[0], (sent, U256::from(40)));
    let received = bob.store.notes(CHAIN_ID).unwrap();
    let received = find_locked(&received, &incoming[0].0).unwrap();
    assert_eq!(
        received.kyc_commitment,
        outbe_paynote::hash::kyc_commitment(
            outbe_zk::codec::field_from_b256(&kyc).unwrap(),
            received.rho
        )
        .unwrap()
    );

    bob.complete(key, &incoming[0].0, false, false)
        .await
        .unwrap();
    let accepted = notes_in(&bob, "spendable").await;
    assert_eq!(accepted.len(), 1);
    let recipient = Address::repeat_byte(0xb0);
    bob.withdraw(key, &accepted[0].0, "30", recipient)
        .await
        .unwrap();
    assert_eq!(node.balance(recipient), U256::from(30));
    let rest = notes_in(&bob, "spendable").await;
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].1, U256::from(10));

    // A revoked handle cannot be paid, and it is still Bob's.
    bob.set_receiver(key, "bob.shop", true).await.unwrap();
    assert!(alice.receiver("bob.shop").await.is_err());
    assert!(alice.set_receiver(key, "bob.shop", false).await.is_err());
    bob.set_receiver(key, "bob.shop", false).await.unwrap();
    assert!(alice.receiver("bob.shop").await.is_ok());
}
