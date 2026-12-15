//! A message goes at once to the target router of each chain that is not Off, as a remote owner
//! call of CrosschainBridge. A send that reverts leaves the other chains alone.

use alloy_primitives::{Bytes, B256, U256};
use alloy_sol_types::SolCall;
use outbe_core_common::addresses::INTEX_AUCTION_TARGET_ROUTER_ADDRESS;
use outbe_primitives::error::{PassFailure, PrecompileError, Result};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::CROSSCHAIN_BRIDGE_ADDRESS;
use outbe_system_common::crosschain_bridge::callRemoteCall;

use crate::schema::IntexFactoryContract;
use crate::targets::{pack_target, TargetMode};
use crate::transport::gas::ica_gas_limit;
use crate::transport::send::{receiveFromOutbeCall, send_to, Outcome, SEND_GAS_RESERVE};

const MESSAGE_GAS: u64 = 500_000;

fn payload() -> Bytes {
    Bytes::from(vec![1, 3, 7])
}

fn provider(targets: &[(u32, TargetMode)]) -> HashMapStorageProvider {
    let mut storage = HashMapStorageProvider::new(1);
    StorageHandle::enter(&mut storage, |s| {
        let factory = IntexFactoryContract::new(s);
        for &(chain_id, mode) in targets {
            factory
                .target_chains
                .push(pack_target(chain_id, mode))
                .unwrap();
        }
    });
    storage
}

fn message_id() -> Bytes {
    Bytes::from(B256::repeat_byte(0xAB).to_vec())
}

fn send(storage: &mut HashMapStorageProvider, chains: &[u32]) -> Result<Vec<Outcome>> {
    StorageHandle::enter(storage, |s| {
        let mut outcomes = Vec::new();
        send_to(&s, chains, MESSAGE_GAS, &payload(), |outcome| {
            outcomes.push(outcome);
            Ok(())
        })?;
        Ok(outcomes)
    })
}

#[test]
fn a_message_goes_to_the_target_router_through_the_bridge() {
    let mut storage = provider(&[(97, TargetMode::Series)]);
    storage.stub_sub_call_at(CROSSCHAIN_BRIDGE_ADDRESS, message_id());
    let outcomes = send(&mut storage, &[97]).unwrap();
    assert_eq!(
        outcomes,
        [Outcome::Sent {
            chain_id: 97,
            message_id: B256::repeat_byte(0xAB),
        }]
    );

    let call = storage
        .sub_call_inputs()
        .iter()
        .find(|input| input.target == CROSSCHAIN_BRIDGE_ADDRESS)
        .map(|input| callRemoteCall::abi_decode(&input.calldata).unwrap())
        .unwrap();
    assert_eq!(call.domain, 97);
    assert_eq!(call.gasLimit, U256::from(ica_gas_limit(MESSAGE_GAS)));
    assert_eq!(call.calls.len(), 1);
    assert_eq!(call.calls[0].to, INTEX_AUCTION_TARGET_ROUTER_ADDRESS);
    assert_eq!(call.calls[0].value, U256::ZERO);
    assert_eq!(
        receiveFromOutbeCall::abi_decode(&call.calls[0].data)
            .unwrap()
            .message,
        payload()
    );
}

#[test]
fn a_local_send_requires_the_router_and_propagates_its_revert() {
    use outbe_primitives::storage::Bytecode;
    let mut storage = provider(&[(1, TargetMode::Auctions), (97, TargetMode::Auctions)]);
    storage.stub_sub_call_at(CROSSCHAIN_BRIDGE_ADDRESS, message_id());
    assert!(send(&mut storage, &[1]).is_err());
    StorageHandle::enter(&mut storage, |s| {
        s.set_code(
            INTEX_AUCTION_TARGET_ROUTER_ADDRESS,
            Bytecode::new_raw(Bytes::from_static(&[0])),
        )
        .unwrap();
    });
    assert_eq!(send(&mut storage, &[1, 97]).unwrap().len(), 2);
    let reason = Bytes::from_static(&[0xde, 0xad]);
    storage.stub_sub_call_revert_at(CROSSCHAIN_BRIDGE_ADDRESS, reason.clone());
    assert!(
        matches!(send(&mut storage, &[1]), Err(PrecompileError::RevertBytes(data)) if data == reason)
    );
}

#[test]
fn a_reverted_send_is_reported_and_the_other_chains_still_get_the_message() {
    let mut storage = provider(&[(97, TargetMode::Series), (98, TargetMode::Auctions)]);
    // The first send gets no message id back, as a reverted call does.
    storage.stub_sub_call_sequence_at_selector(
        CROSSCHAIN_BRIDGE_ADDRESS,
        callRemoteCall::SELECTOR,
        [Bytes::new(), message_id()],
    );
    let outcomes = send(&mut storage, &[97, 98]).unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [
            Outcome::Failed { chain_id: 97, .. },
            Outcome::Sent { chain_id: 98, .. }
        ]
    ));
}

#[test]
fn a_send_the_bridge_reverts_is_reported_with_its_revert_data() {
    let mut storage = provider(&[(97, TargetMode::Series)]);
    storage.stub_sub_call_revert_at(CROSSCHAIN_BRIDGE_ADDRESS, Bytes::from(vec![0xde, 0xad]));
    let outcomes = send(&mut storage, &[97]).unwrap();
    assert_eq!(
        outcomes,
        [Outcome::Failed {
            chain_id: 97,
            error_data: Bytes::from(vec![0xde, 0xad]),
        }]
    );
}

#[test]
fn a_send_without_its_gas_reserve_fails_instead_of_reporting() {
    let mut storage = provider(&[(97, TargetMode::Series)]);
    storage.stub_sub_call_at(CROSSCHAIN_BRIDGE_ADDRESS, message_id());
    storage.set_gas_limit(SEND_GAS_RESERVE - 1);
    let error = send(&mut storage, &[97]).unwrap_err();
    assert_eq!(error.pass_failure(), PassFailure::Stop);
    assert!(storage.sub_call_inputs().is_empty());
}

#[test]
fn a_cycle_task_without_its_gas_reserve_stays_pending() {
    let mut storage = provider(&[(97, TargetMode::Series)]);
    storage.stub_sub_call_at(CROSSCHAIN_BRIDGE_ADDRESS, message_id());
    storage.set_gas_limit(10 * SEND_GAS_RESERVE);
    storage.enable_production_storage_gas_metering();
    let error = StorageHandle::enter(&mut storage, |s| {
        s.with_trigger_budget(SEND_GAS_RESERVE - 1, || {
            send_to(&s, &[97], MESSAGE_GAS, &payload(), |_| Ok(()))
        })
    })
    .unwrap_err();
    assert!(matches!(
        error,
        PrecompileError::TriggerBudgetExceeded { .. }
    ));
    assert!(storage.sub_call_inputs().is_empty());
}

#[test]
fn a_chain_in_off_or_outside_the_registry_gets_nothing() {
    let mut storage = provider(&[(97, TargetMode::Series), (98, TargetMode::Off)]);
    storage.stub_sub_call_at(CROSSCHAIN_BRIDGE_ADDRESS, message_id());
    let outcomes = send(&mut storage, &[97, 98, 99]).unwrap();
    assert!(matches!(
        outcomes.as_slice(),
        [Outcome::Sent { chain_id: 97, .. }]
    ));
    assert_eq!(storage.sub_call_inputs().len(), 1);
}
