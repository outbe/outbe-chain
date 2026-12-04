//! EVM-level integration test for `IPayNoteRegistry`.
//!
//! The paynote crate's own tests call the dispatcher directly. This test runs
//! the registry through the real EVM, which pins what they cannot:
//!   * the pool address serves the second interface beside `IPayNote`.
//!   * the base gas of both selectors lets an ordinary call succeed.
//!   * `setPayNoteReceiver` takes no value.
//!   * the entry and its event hold no trace of the account that sent the call.

use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::{SolCall, SolEvent};
use evm2::evm::{CacheDB, EmptyDB};
use outbe_evm::test_support::EvmWorld;
use outbe_paynote::precompile::{IPayNote, IPayNoteRegistry};
use outbe_paynote::registry::{owner_address, set_pay_note_receiver_digest, sign};
use outbe_primitives::chain::CHAIN_ID;
use outbe_primitives::storage::{SubCallInput, SubCallStatus};
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::codec::field_to_b256;
use outbe_zk::primitive::curve::{coords, mul_generator, Affine, Scalar};

/// Sends every call. It is not Bob's account.
const RELAYER: Address = Address::new([0x77; 20]);
const BOB_OWNER_KEY: B256 = B256::repeat_byte(0x0b);
const HANDLE: &str = "bob.shop";

fn keys(receive_key: u64, view_secret: u64) -> [B256; 3] {
    let view = Affine::from(mul_generator(&Scalar::from(view_secret)));
    let (x, y) = coords(&view).unwrap();
    let serial = outbe_paynote::hash::note_sn(receive_key.into()).unwrap();
    [serial, x, y].map(|field| field_to_b256(&field).unwrap())
}

fn set_pay_note_receiver(keys: [B256; 3], nonce: u64) -> IPayNoteRegistry::setPayNoteReceiverCall {
    let owner = owner_address(&BOB_OWNER_KEY).unwrap();
    let digest = set_pay_note_receiver_digest(CHAIN_ID, HANDLE, keys, owner, nonce);
    IPayNoteRegistry::setPayNoteReceiverCall {
        handle: HANDLE.into(),
        recipientPk: keys[0],
        viewX: keys[1],
        viewY: keys[2],
        newOwner: owner,
        signature: sign(&digest, &BOB_OWNER_KEY).unwrap().into(),
    }
}

#[test]
fn the_pool_address_serves_the_registry_and_keeps_no_trace_of_the_sender() {
    let db = CacheDB::new(EmptyDB::default());
    let mut world = EvmWorld::new(db, std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()));
    let owner = owner_address(&BOB_OWNER_KEY).unwrap();
    let (first, second) = (keys(21, 5), keys(23, 6));
    let lookup = || IPayNoteRegistry::getPayNoteReceiverCall {
        handle: HANDLE.into(),
    };

    // The registry takes no value, with or without a valid signature.
    let funded = world
        .run(
            RELAYER,
            SubCallInput {
                target: PAYNOTE_ADDRESS,
                value: U256::from(1),
                calldata: set_pay_note_receiver(first, 0).abi_encode().into(),
                gas_limit: 5_000_000,
                is_static: false,
            },
        )
        .expect("a funded registration must not fail fatally");
    assert!(!matches!(funded.status, SubCallStatus::Success));
    assert_eq!(
        world.view(RELAYER, PAYNOTE_ADDRESS, lookup()).owner,
        Address::ZERO
    );

    world.ok(RELAYER, PAYNOTE_ADDRESS, set_pay_note_receiver(first, 0));
    world.ok(RELAYER, PAYNOTE_ADDRESS, set_pay_note_receiver(second, 1));
    let entry = world.view(RELAYER, PAYNOTE_ADDRESS, lookup());
    assert_eq!(
        (
            [entry.recipientPk, entry.viewX, entry.viewY],
            entry.owner,
            entry.nonce
        ),
        (second, owner, 2)
    );
    // The pool itself is untouched and still answers on the same address.
    assert_eq!(
        world.view(RELAYER, PAYNOTE_ADDRESS, IPayNote::leafCountCall {}),
        0
    );

    let logs = world.logs();
    assert_eq!(logs.len(), 2);
    for log in logs {
        assert_eq!(log.address, PAYNOTE_ADDRESS);
        let event = IPayNoteRegistry::PayNoteReceiverSet::decode_log_data(&log.data).unwrap();
        assert_eq!((event.handle.as_str(), event.owner), (HANDLE, owner));
        let relayer = RELAYER.as_slice();
        assert!(!log.data.data.windows(relayer.len()).any(|w| w == relayer));
    }
}
