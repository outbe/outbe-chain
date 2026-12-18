use alloy_primitives::{Address, Bytes, LogData};
use alloy_sol_types::SolEvent;
use serde_json::{json, Value};

use super::*;
use crate::abi::{IInterchainGasPaymaster, IMailbox, IPostDispatchHook};
use crate::store::Leaf;
use crate::sync::connect;
use crate::sync::tests::{receipt_json, serve_json_rpc};

const MAILBOX: Address = Address::repeat_byte(0xb2);

fn raw(origin: u32, nonce: u32) -> Vec<u8> {
    raw_from(origin, nonce, Address::repeat_byte(0xaa))
}

fn raw_from(origin: u32, nonce: u32, sender: Address) -> Vec<u8> {
    let mut raw = vec![3u8];
    raw.extend_from_slice(&nonce.to_be_bytes());
    raw.extend_from_slice(&origin.to_be_bytes());
    raw.extend_from_slice(sender.into_word().as_slice());
    raw.extend_from_slice(&97u32.to_be_bytes());
    raw.extend_from_slice(&[0xbb; 32]);
    raw.extend_from_slice(b"body");
    raw
}

fn log(message: &[u8], block: u64) -> Value {
    let event = IMailbox::Dispatch {
        sender: Address::ZERO,
        destination: 97,
        recipient: B256::repeat_byte(0xbb),
        message: Bytes::copy_from_slice(message),
    };
    let data: LogData = event.encode_log_data();
    json!({
        "address": MAILBOX,
        "topics": data.topics(),
        "data": data.data,
        "blockNumber": format!("{block:#x}"),
        "blockHash": B256::ZERO,
        "transactionHash": B256::ZERO,
        "transactionIndex": "0x0",
        "logIndex": "0x0",
        "removed": false,
    })
}

#[tokio::test]
async fn take_in_accepts_only_messages_that_hash_to_the_leaf() {
    let messages = [raw(5, 0), raw(5, 1), raw(6, 2), raw(5, 3)];
    // The endpoint also returns a message that is not a stored leaf.
    let logs = vec![
        log(&messages[0], 10),
        log(&messages[1], 10),
        log(&raw(5, 99), 11),
        log(&messages[2], 12),
    ];
    let url = serve_json_rpc(move |req: &Value| {
        assert_eq!(req["method"], "eth_getLogs");
        json!({"jsonrpc": "2.0", "id": req["id"], "result": logs})
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let leaf = |i: usize, block| {
        (
            i as u32,
            Leaf {
                message_id: message_id(&messages[i]),
                block,
            },
        )
    };
    store
        .commit_batch(5, &[leaf(0, 10), leaf(1, 10), leaf(2, 12)], &[], 12)
        .unwrap();
    let origin = Origin {
        domain: 5,
        hook: Address::ZERO,
        validator_announce: Address::ZERO,
        mailbox: MAILBOX,
        start_block: 1,
    };
    let mut take_in = TakeIn::new(origin, store.clone());
    let provider = connect(&url).unwrap();

    // Before the validator sync is at the head, the relayer does not start.
    assert_eq!(
        take_in.tick(&provider, 999, false, (0, 1)).await.unwrap(),
        0
    );
    assert_eq!(store.relay_cursor(5).unwrap(), None);
    // The first run starts at the newest leaf: leaves 0 to 2 are older.
    assert_eq!(take_in.tick(&provider, 999, true, (0, 1)).await.unwrap(), 0);
    assert_eq!(store.relay_cursor(5).unwrap(), Some(3));
    assert_eq!(store.relay_back_cursor(5).unwrap(), 3);
    assert!(store.relay_rows(5).unwrap().is_empty());

    // No new leaf: the older leaves come in.
    assert_eq!(
        take_in.tick(&provider, 1_000, true, (0, 1)).await.unwrap(),
        3
    );
    let rows = store.relay_rows(5).unwrap();
    // Leaf 2 has origin 6 in its header: the cursor passes it, no row.
    assert_eq!(rows.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1]);
    assert_eq!(rows[1].1.message, messages[1]);
    assert_eq!(rows[1].1.first_seen, 1_000);
    assert_eq!(store.relay_back_cursor(5).unwrap(), 0);
    // No new leaf and no older leaf: no request.
    assert_eq!(
        take_in.tick(&provider, 1_001, true, (0, 1)).await.unwrap(),
        0
    );

    // The endpoint does not have the log of the new leaf 3: nothing moves.
    store.commit_batch(5, &[leaf(3, 13)], &[], 12).unwrap();
    let error = take_in
        .tick(&provider, 1_002, true, (0, 1))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no Dispatch log"), "{error}");
    assert_eq!(store.relay_cursor(5).unwrap(), Some(3));

    // An old leaf without its log is passed: it does not stop the others.
    // With two endpoints the first read is an error, so the caller reads
    // from the other endpoint. The second read passes the leaf.
    store.relay_start(5, 4).unwrap();
    let error = take_in
        .tick(&provider, 1_003, true, (0, 2))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("no Dispatch log"), "{error}");
    assert_eq!(store.relay_back_cursor(5).unwrap(), 4);
    // The same endpoint again does not pass the leaf.
    assert!(take_in.tick(&provider, 1_003, true, (0, 2)).await.is_err());
    assert_eq!(
        take_in.tick(&provider, 1_003, true, (1, 2)).await.unwrap(),
        4
    );
    assert_eq!(store.relay_back_cursor(5).unwrap(), 0);
    let indexes: Vec<u32> = store
        .relay_rows(5)
        .unwrap()
        .iter()
        .map(|(i, _)| *i)
        .collect();
    assert_eq!(indexes, [0, 1]);
}

const VA: Address = Address::repeat_byte(0xa1);
const MAILBOX_97: Address = Address::repeat_byte(0xb9);
const ISM: Address = Address::repeat_byte(0x15);
const IGP: Address = Address::repeat_byte(0x19);
const ORIGIN_RELAY: Address = Address::repeat_byte(0x1d);
const RELAY: Address = Address::repeat_byte(0x1e);
const V: Address = Address::repeat_byte(0x77);
const W: Address = Address::repeat_byte(0x78);

/// What the test reads back from the mock chain.
#[derive(Default)]
struct Seen {
    /// The calldata of the last `eth_estimateGas` of a HyperlaneRelay call.
    estimate: Option<Bytes>,
    sent: u32,
    delivered: bool,
    free_sender: Address,
    /// The destination gas of the `GasPayment` log of each message. 0: the
    /// IGP has no log.
    paid: u64,
}

/// One endpoint for the origin chain 5, the destination chain 97 and
/// Outbe. The destination has a message-id multisig ISM with `validators`
/// and threshold 2. A sent transaction delivers the message.
async fn chains_rpc(
    dispatch: Value,
    validators: Vec<Address>,
    locations: Vec<Vec<String>>,
    seen: Arc<std::sync::Mutex<Seen>>,
) -> String {
    use alloy_sol_types::SolValue;

    use crate::abi::{IIsm, IValidatorAnnounce};

    serve_json_rpc(move |req: &Value| {
        let mut seen = seen.lock().unwrap();
        let result = match req["method"].as_str().unwrap() {
            // The IGP: one payment for the message id of the filter.
            "eth_getLogs" if req["params"][0]["address"] == json!(IGP) => match seen.paid {
                0 => json!([]),
                paid => {
                    let topics = &req["params"][0]["topics"];
                    let event = IInterchainGasPaymaster::GasPayment {
                        messageId: serde_json::from_value(topics[1].clone()).unwrap(),
                        destinationDomain: 97,
                        gasAmount: alloy_primitives::U256::from(paid),
                        payment: alloy_primitives::U256::from(1),
                    };
                    let data: LogData = event.encode_log_data();
                    assert_eq!(topics[2], json!(data.topics()[2]));
                    json!([{
                        "address": IGP,
                        "topics": data.topics(),
                        "data": data.data,
                        "blockNumber": "0xa",
                        "blockHash": B256::ZERO,
                        "transactionHash": B256::ZERO,
                        "transactionIndex": "0x0",
                        "logIndex": "0x0",
                        "removed": false,
                    }])
                }
            },
            "eth_getLogs" => dispatch.clone(),
            "eth_blockNumber" => json!("0x64"),
            "eth_chainId" => json!("0x61"),
            "eth_getTransactionCount" => json!("0x0"),
            "eth_getCode" => json!("0x60"),
            // 1.5 native tokens.
            "eth_getBalance" => json!("0x14d1120d7b160000"),
            "eth_gasPrice" | "eth_maxPriorityFeePerGas" => json!("0x3b9aca00"),
            "eth_feeHistory" => json!({
                "oldestBlock": "0x63",
                "baseFeePerGas": ["0x3b9aca00", "0x3b9aca00"],
                "gasUsedRatio": [0.5],
                "reward": [["0x3b9aca00"]],
            }),
            // The dry run of `Mailbox.process`, then the `deliver` call.
            "eth_estimateGas" => {
                let call = &req["params"][0];
                if call["to"] == json!(RELAY) {
                    seen.estimate = serde_json::from_value(call["input"].clone()).unwrap();
                }
                json!("0x186a0")
            }
            "eth_sendRawTransaction" => {
                seen.sent += 1;
                seen.delivered = true;
                json!(B256::repeat_byte(0xab))
            }
            "eth_getTransactionReceipt" => receipt_json(V, MAILBOX_97, 100, true),
            "eth_call" => {
                let call = &req["params"][0];
                let to: Address = serde_json::from_value(call["to"].clone()).unwrap();
                let input = if call["input"].is_null() {
                    &call["data"]
                } else {
                    &call["input"]
                };
                let data: Bytes = serde_json::from_value(input.clone()).unwrap();
                let selector: [u8; 4] = data[..4].try_into().unwrap();
                let out = match (to, selector) {
                    (VALIDATOR_SET_ADDRESS, _) => vec![V, W].abi_encode(),
                    (ORIGIN_RELAY, IHyperlaneRelay::FREE_SENDERCall::SELECTOR) => {
                        seen.free_sender.abi_encode()
                    }
                    // The IGP is the required hook of the origin Mailbox.
                    (MAILBOX, IMailbox::requiredHookCall::SELECTOR) => IGP.abi_encode(),
                    (MAILBOX, IMailbox::defaultHookCall::SELECTOR) => IGP.abi_encode(),
                    (IGP, IPostDispatchHook::hookTypeCall::SELECTOR) => 4u32.abi_encode(),
                    (MAILBOX_97, IMailbox::deliveredCall::SELECTOR) => seen.delivered.abi_encode(),
                    (MAILBOX_97, IMailbox::recipientIsmCall::SELECTOR) => ISM.abi_encode(),
                    (ISM, IIsm::moduleTypeCall::SELECTOR) => 5u32.abi_encode(),
                    (ISM, IIsm::validatorsAndThresholdCall::SELECTOR) => {
                        (validators.clone(), 2u32).abi_encode_params()
                    }
                    (VA, IValidatorAnnounce::getAnnouncedStorageLocationsCall::SELECTOR) => {
                        locations.abi_encode()
                    }
                    other => panic!("unexpected call {other:?}"),
                };
                json!(Bytes::from(out))
            }
            other => panic!("unexpected method {other}"),
        };
        json!({"jsonrpc": "2.0", "id": req["id"], "result": result})
    })
    .await
}

/// Serves the checkpoint of leaf 0 that `key` signed. Returns the location.
async fn bucket(key: &alloy_signer_local::PrivateKeySigner, want: &Want) -> String {
    use crate::checkpoint::{Checkpoint, CheckpointWithMessageId, Signed};

    let value = CheckpointWithMessageId {
        checkpoint: Checkpoint {
            merkle_tree_hook_address: want.hook.into_word(),
            mailbox_domain: want.domain,
            root: B256::repeat_byte(0x44),
            index: want.index,
        },
        message_id: want.message_id,
    };
    let body = serde_json::to_string(&Signed::sign(value, key).unwrap()).unwrap();
    let app = axum::Router::new().route(
        "/b/5/checkpoint_0_with_id.json",
        axum::routing::get(move || {
            let body = body.clone();
            async move { body }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let location = format!("s3+http://{}/b/5", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    location
}

#[tokio::test]
async fn a_message_goes_from_the_leaf_to_a_final_delivery() {
    // The gas estimate of the mock is 100,000: one half is paid.
    relay_delivery(Address::ZERO, 50_000).await;
}

#[tokio::test]
async fn only_the_external_relays_free_sender_can_skip_payment() {
    relay_delivery(Address::repeat_byte(0xaa), 0).await;
}

async fn relay_delivery(free_sender: Address, paid: u64) {
    use alloy_signer_local::PrivateKeySigner;

    use crate::config::ReorgPeriod;
    use deliver::Chain;

    let message = raw(5, 0);
    let id = message_id(&message);
    let hook = Address::repeat_byte(0x11);
    let want = Want {
        domain: 5,
        hook,
        index: 0,
        message_id: id,
    };
    // Three ISM validators. The second one serves no checkpoint.
    let keys: Vec<_> = (0..3).map(|_| PrivateKeySigner::random()).collect();
    let validators: Vec<Address> = keys.iter().map(|k| k.address()).collect();
    let locations = vec![
        vec![bucket(&keys[0], &want).await],
        vec!["s3+http://127.0.0.1:1/b/5".to_owned()],
        vec![bucket(&keys[2], &want).await],
    ];
    let seen = Arc::new(std::sync::Mutex::new(Seen {
        free_sender,
        paid,
        ..Seen::default()
    }));
    let other_message = raw(5, 1);
    let unpaid_message = raw_from(5, 2, Address::repeat_byte(0xab));
    let logs = json!([
        log(&message, 10),
        log(&other_message, 11),
        log(&unpaid_message, 12)
    ]);
    let url = chains_rpc(logs, validators, locations, seen.clone()).await;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let leaf = Leaf {
        message_id: id,
        block: 10,
    };
    store.commit_batch(5, &[(0, leaf)], &[], 10).unwrap();
    let origin = |domain, mailbox| Origin {
        domain,
        hook,
        validator_announce: VA,
        mailbox,
        start_block: 1,
    };
    // A separate origin relay makes a lookup on the destination fail the test.
    let chains_with = |ism, relay: Option<Address>| {
        let chains = Chains::default();
        for (domain, mailbox) in [(5, MAILBOX), (97, MAILBOX_97)] {
            let mut chain = Chain::new(
                origin(domain, mailbox),
                vec![connect(&url).unwrap()],
                ReorgPeriod::Blocks(0),
                ism,
                false,
            );
            chain.relay = if domain == 5 {
                relay.map(|_| ORIGIN_RELAY)
            } else {
                relay
            };
            chains.insert(Arc::new(chain));
        }
        chains
    };
    let chains = chains_with(ISM, Some(RELAY));
    let health = Arc::new(ValidatorHealth::new(store.clone()));
    let signer =
        Arc::new(DomainSigner::new(origin(5, MAILBOX), store.clone(), keys[0].clone()).unwrap());
    // The relayer of this domain started before leaf 0.
    store.relay_start(5, 0).unwrap();
    let relayer = |validator| Relayer {
        origin: origin(5, MAILBOX),
        store: store.clone(),
        chains: chains.clone(),
        fetcher: Arc::new(Fetcher::new().unwrap()),
        outbe: connect(&url).unwrap(),
        wallet: EthereumWallet::from(keys[0].clone()),
        validator,
        health: health.clone(),
        signer: signer.clone(),
    };
    let mut take_in = TakeIn::new(origin(5, MAILBOX), store.clone());

    // The destination chain has no HyperlaneRelay: the row waits, and this
    // is no failed attempt.
    let no_relay = Relayer {
        chains: chains_with(ISM, None),
        ..relayer(V)
    };
    no_relay.tick(&mut take_in, 1_000).await.unwrap();
    no_relay.tick(&mut take_in, 9_000).await.unwrap();
    assert_eq!(seen.lock().unwrap().sent, 0);
    assert_eq!(store.relay_rows(5).unwrap()[0].1.attempts, 0);
    assert!(!store.relay_rows(5).unwrap()[0].1.sent);

    // A relayer that is not an active validator never sends.
    let outsider = relayer(Address::repeat_byte(0x99));
    outsider.tick(&mut take_in, 1_000).await.unwrap();
    outsider.tick(&mut take_in, 9_000).await.unwrap();
    assert_eq!(seen.lock().unwrap().sent, 0);
    assert_eq!(store.relay_rows(5).unwrap()[0].1.first_seen, 1_000);

    // Two active validators: one has the first turn, the other waits one
    // turn of 20 seconds.
    let (first, second) = match turn_position(&[V, W], V, id) {
        Some(0) => (relayer(V), relayer(W)),
        _ => (relayer(W), relayer(V)),
    };
    second.tick(&mut take_in, 1_019).await.unwrap();
    assert_eq!(seen.lock().unwrap().sent, 0);

    let before_send = unix_now();
    first.tick(&mut take_in, 1_001).await.unwrap();
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.sent, 1);
        // The relayer sends to the HyperlaneRelay, not to the Mailbox.
        let call = IHyperlaneRelay::deliverCall::abi_decode(seen.estimate.as_ref().unwrap());
        let call = call.unwrap();
        assert_eq!(call.messages, [Bytes::copy_from_slice(&message)]);
        // hook, root, index, then the signatures of validators 0 and 2.
        let metadata = &call.metadata[0];
        assert_eq!(metadata.len(), 68 + 2 * 65);
        assert_eq!(&metadata[12..32], hook.as_slice());
        assert_eq!(&metadata[32..64], &[0x44; 32]);
        assert_eq!(&metadata[64..68], &[0; 4]);
    }
    // The row stays until the delivery is in a final block. The send is an
    // attempt, and the next look comes after the turn.
    let rows = store.relay_rows(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.attempts, 1);
    assert!(rows[0].1.sent);
    let after_turn = rows[0].1.next_attempt;
    assert!(after_turn >= before_send + RELAY_TURN_SECS);
    let status = health.status_json();
    assert_eq!(status["relayer"]["delivered"], 1);
    assert_eq!(status["relayer"]["last_delivery"]["destination"], 97);
    assert_eq!(
        status["domains"],
        json!({}),
        "no started domain in this test"
    );

    // Before the end of the turn no relayer looks at the row again.
    second.tick(&mut take_in, 1_050).await.unwrap();
    assert_eq!(store.relay_rows(5).unwrap().len(), 1);
    // The tick after the turn sees the final delivery: the row goes away.
    // The second relayer does not send a transaction after its wait.
    second.tick(&mut take_in, after_turn + 60).await.unwrap();
    assert!(store.relay_rows(5).unwrap().is_empty());
    assert_eq!(seen.lock().unwrap().sent, 1);

    // The recipient of the next message names an ISM that is not the ISM
    // of the controller: the relayer drops the message at once and reads
    // no storage location of that ISM.
    seen.lock().unwrap().delivered = false;
    let next = Leaf {
        message_id: message_id(&other_message),
        block: 11,
    };
    store.commit_batch(5, &[(1, next)], &[], 11).unwrap();
    // The destination chain does not run: the row waits, and this is no
    // failed attempt.
    let only_origin = Chains::default();
    only_origin.insert(chains.get(5).unwrap());
    let no_destination = Relayer {
        chains: only_origin,
        ..relayer(V)
    };
    no_destination.tick(&mut take_in, 2_000).await.unwrap();
    let rows = store.relay_rows(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].1.dropped && rows[0].1.attempts == 0);

    let strict = Relayer {
        chains: chains_with(Address::repeat_byte(0x16), Some(RELAY)),
        ..relayer(V)
    };
    strict.tick(&mut take_in, 2_000).await.unwrap();
    strict.tick(&mut take_in, 2_100).await.unwrap();
    let rows = store.relay_rows(5).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1.dropped && rows[0].1.attempts == 0);
    assert_eq!(seen.lock().unwrap().sent, 1);
    assert_eq!(health.status_json()["relayer"]["underpaid"], 0);

    // The sender of the next message did not pay the IGP: the relayer drops
    // the message at once and sends nothing.
    seen.lock().unwrap().paid = 0;
    let unpaid = Leaf {
        message_id: message_id(&unpaid_message),
        block: 12,
    };
    store.commit_batch(5, &[(2, unpaid)], &[], 12).unwrap();
    relayer(V).tick(&mut take_in, 3_000).await.unwrap();
    relayer(V).tick(&mut take_in, 3_100).await.unwrap();
    let rows = store.relay_rows(5).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[1].1.dropped && rows[1].1.attempts == 0);
    assert_eq!(seen.lock().unwrap().sent, 1);
    assert_eq!(health.status_json()["relayer"]["underpaid"], 1);
}

#[tokio::test]
async fn a_send_takes_ten_ready_messages() {
    // 25 looks. A look with an odd number has nothing to send.
    let mut sizes = Vec::new();
    let looks = futures::stream::iter(0..25);
    let ready = |look: &i32| look % 2 == 0;
    in_batches(looks, ready, |batch| {
        sizes.push((batch.len(), batch.iter().filter(|look| ready(look)).count()));
        async { Ok(()) }
    })
    .await
    .unwrap();
    // The first send has 10 ready messages of 19 looks. The rest goes last.
    assert_eq!(sizes, [(19, 10), (6, 3)]);
}
