use super::*;
use crate::precompile::{IPayNoteRegistry, PAYNOTE_SET_RECEIVER_BASE_GAS};
use crate::registry::{owner_address, set_pay_note_receiver_digest, sign};
use alloy_sol_types::SolEvent;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::primitive::curve::{coords, mul_generator, Affine, Scalar};

const HANDLE: &str = "bob.shop";
const BOB_OWNER_KEY: B256 = B256::repeat_byte(0x0b);
const MALLORY_OWNER_KEY: B256 = B256::repeat_byte(0x0c);
/// Sends the calls. It is not Bob and must leave no trace.
const RELAYER: Address = Address::new([0x77; 20]);
const REVOKED: [B256; 3] = [B256::ZERO; 3];

/// `recipientPk`, `viewX`, `viewY` of a wallet with these two secrets.
fn keys(receive_key: u64, view_secret: u64) -> [B256; 3] {
    let view = Affine::from(mul_generator(&Scalar::from(view_secret)));
    let (x, y) = coords(&view).unwrap();
    [
        b256(crate::hash::note_sn(Field::from(receive_key)).unwrap()),
        b256(x),
        b256(y),
    ]
}

/// A `setPayNoteReceiver` call that `owner_key` signed for `nonce` on `chain_id`.
fn signed(
    chain_id: u64,
    handle: &str,
    keys: [B256; 3],
    new_owner: Address,
    (owner_key, nonce): (B256, u64),
) -> Vec<u8> {
    let digest = set_pay_note_receiver_digest(chain_id, handle, keys, new_owner, nonce);
    IPayNoteRegistry::setPayNoteReceiverCall {
        handle: handle.into(),
        recipientPk: keys[0],
        viewX: keys[1],
        viewY: keys[2],
        newOwner: new_owner,
        signature: sign(&digest, &owner_key).unwrap().into(),
    }
    .abi_encode()
}

fn send(storage: &StorageHandle, data: &[u8]) -> Result<(), PrecompileError> {
    dispatch(storage.clone(), data, RELAYER, U256::ZERO).map(drop)
}

fn resolve(storage: &StorageHandle, handle: &str) -> runtime::Receiver {
    let data = IPayNoteRegistry::getPayNoteReceiverCall {
        handle: handle.into(),
    }
    .abi_encode();
    assert_eq!(base_gas(&data), crate::precompile::PAYNOTE_VIEW_BASE_GAS);
    let out = dispatch(storage.clone(), &data, RELAYER, U256::ZERO).unwrap();
    let entry = IPayNoteRegistry::getPayNoteReceiverCall::abi_decode_returns(&out).unwrap();
    runtime::Receiver {
        keys: [entry.recipientPk, entry.viewX, entry.viewY],
        owner: entry.owner,
        nonce: entry.nonce,
    }
}

/// Bob registers a handle, changes its keys, revokes it and restores it. Only
/// his owner key can change the entry, each signature works once, and the
/// handle is never free again.
#[test]
fn only_the_owner_key_changes_a_handle_and_each_signature_works_once() {
    let bob = owner_address(&BOB_OWNER_KEY).unwrap();
    let mallory = owner_address(&MALLORY_OWNER_KEY).unwrap();
    let (first, second) = (keys(21, 5), keys(23, 6));

    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    provider.enter(|storage| {
        assert_eq!(resolve(&storage, HANDLE), runtime::Receiver::default());

        let register = signed(CHAIN_ID, HANDLE, first, bob, (BOB_OWNER_KEY, 0));
        assert_eq!(base_gas(&register), PAYNOTE_SET_RECEIVER_BASE_GAS);
        send(&storage, &register).unwrap();
        let entry = runtime::Receiver {
            keys: first,
            owner: bob,
            nonce: 1,
        };
        assert_eq!(resolve(&storage, HANDLE), entry);

        // The first signature is spent, and Mallory cannot take a used handle.
        assert_revert(
            send(&storage, &register),
            "PayNote handle belongs to another owner",
        );
        let steal = signed(CHAIN_ID, HANDLE, second, mallory, (MALLORY_OWNER_KEY, 1));
        assert_revert(
            send(&storage, &steal),
            "PayNote handle belongs to another owner",
        );
        assert_eq!(resolve(&storage, HANDLE), entry);

        send(
            &storage,
            &signed(CHAIN_ID, HANDLE, second, bob, (BOB_OWNER_KEY, 1)),
        )
        .unwrap();
        assert_eq!(resolve(&storage, HANDLE).keys, second);

        // A revoked handle keeps its owner, so it is not free for Mallory.
        send(
            &storage,
            &signed(CHAIN_ID, HANDLE, REVOKED, bob, (BOB_OWNER_KEY, 2)),
        )
        .unwrap();
        assert_eq!(
            resolve(&storage, HANDLE),
            runtime::Receiver {
                keys: REVOKED,
                owner: bob,
                nonce: 3
            }
        );
        let take = signed(CHAIN_ID, HANDLE, first, mallory, (MALLORY_OWNER_KEY, 3));
        assert_revert(
            send(&storage, &take),
            "PayNote handle belongs to another owner",
        );
        send(
            &storage,
            &signed(CHAIN_ID, HANDLE, first, bob, (BOB_OWNER_KEY, 3)),
        )
        .unwrap();
        assert_eq!(resolve(&storage, HANDLE).keys, first);
    });

    // The entry does not point to the account that sent the calls.
    let events = provider.get_events(PAYNOTE_ADDRESS);
    assert_eq!(events.len(), 4);
    let last = IPayNoteRegistry::PayNoteReceiverSet::decode_log_data(&events[3]).unwrap();
    assert_eq!(
        (last.handle.as_str(), last.owner, last.nonce),
        (HANDLE, bob, 4)
    );
    for event in events {
        let relayer = RELAYER.as_slice();
        assert!(!event.data.windows(relayer.len()).any(|w| w == relayer));
    }
}

#[test]
fn a_malformed_registration_is_rejected() {
    let bob = owner_address(&BOB_OWNER_KEY).unwrap();
    let good = keys(21, 5);
    let by_bob = (BOB_OWNER_KEY, 0);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    provider.enter(|storage| {
        let long = "a".repeat(33);
        for handle in ["ab", long.as_str(), "Bob", "bob shop", "bоb"] {
            assert_revert(
                send(&storage, &signed(CHAIN_ID, handle, good, bob, by_bob)),
                "PayNote handle must be 3 to 32 characters from a-z, 0-9, '.', '-' and '_'",
            );
        }

        let [pk, x, y] = good;
        assert_revert(
            send(
                &storage,
                &signed(CHAIN_ID, HANDLE, [B256::ZERO, x, y], bob, by_bob),
            ),
            "PayNote receiver has a zero recipient key",
        );
        assert_revert(
            send(&storage, &signed(CHAIN_ID, HANDLE, [pk, x, x], bob, by_bob)),
            "PayNote receiver view key is not on the curve",
        );
        assert_revert(
            send(
                &storage,
                &signed(
                    CHAIN_ID,
                    HANDLE,
                    [pk, B256::repeat_byte(0xff), y],
                    bob,
                    by_bob,
                ),
            ),
            "PayNote receiver key is not a canonical field",
        );
        assert_revert(
            send(
                &storage,
                &signed(CHAIN_ID, HANDLE, good, Address::ZERO, by_bob),
            ),
            "PayNote receiver owner must be non-zero",
        );
        assert_revert(
            send(&storage, &signed(CHAIN_ID, HANDLE, REVOKED, bob, by_bob)),
            "PayNote handle is not registered",
        );

        // A signature that is not 65 bytes with a low `s` and `v` 27 or 28.
        let mut call = IPayNoteRegistry::setPayNoteReceiverCall::abi_decode(&signed(
            CHAIN_ID, HANDLE, good, bob, by_bob,
        ))
        .unwrap();
        let signature = call.signature.to_vec();
        for bad in [&signature[..64], &[&signature[..64], &[0u8][..]].concat()] {
            call.signature = bad.to_vec().into();
            assert_revert(
                send(&storage, &call.abi_encode()),
                "PayNote receiver signature is invalid",
            );
        }
        assert_eq!(resolve(&storage, HANDLE), runtime::Receiver::default());

        // A signature for another chain registers the handle to a key nobody
        // holds here, never to Bob.
        send(
            &storage,
            &signed(OTHER_CHAIN_ID, "other.chain", good, bob, by_bob),
        )
        .unwrap();
        assert_eq!(resolve(&storage, "other.chain").nonce, 1);
    });
}
