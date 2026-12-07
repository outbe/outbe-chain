//! Unit tests for the HyperlaneController precompile.
//!
//! Cross-contract interaction goes through `HashMapStorageProvider`'s
//! sub-call stubs. `stub_sub_call_at_selector` pins a target's reply per
//! selector. `enable_sub_call_stub()` makes every other sub-call succeed
//! with empty returndata. The owner calls go to `CROSSCHAIN_BRIDGE_ADDRESS`
//! through `execute`, so the tests read them from that sub-call.

use alloy_primitives::{address, Address, Bytes, B256, U256};
use alloy_sol_types::{SolCall, SolError, SolEvent, SolValue};
use outbe_primitives::addresses::OUTBE_SYSTEM_TX_ADDRESS;
use outbe_primitives::error::PrecompileError;
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::{CROSSCHAIN_BRIDGE_ADDRESS, HYPERLANE_CONTROLLER_ADDRESS};
use outbe_system_common::crosschain_bridge::{callLocalCall, callRemoteCall};
use outbe_validatorset::contract::ValidatorSet;

use crate::domains::DomainContracts;
use crate::errors::HyperlaneControllerError;
use crate::precompile::{dispatch, IHyperlaneController};
use crate::schema::HyperlaneControllerContract;
use crate::sol_ext::{IHyperlaneRouter, IInterchainAccountRouter, IOwnable, IStorageMultisigIsm};
use crate::validate_validators;

const CHAIN_ID: u64 = 54_322_345;
const LOCAL: u32 = CHAIN_ID as u32;
const SEPOLIA: u32 = 11_155_111;
const BSC: u32 = 97;

fn deployer() -> Address {
    address!("0x00000000000000000000000000000000000000d1")
}
fn stranger() -> Address {
    address!("0x00000000000000000000000000000000000000b0")
}
fn ica_router() -> Address {
    address!("0x0000000000000000000000000000000000000626")
}
fn local_ism() -> Address {
    address!("0x0000000000000000000000000000000000000151")
}
fn sepolia_ism() -> Address {
    address!("0x0000000000000000000000000000000000000152")
}
fn bsc_ism() -> Address {
    address!("0x0000000000000000000000000000000000000153")
}
fn v(n: u8) -> Address {
    Address::repeat_byte(n)
}

fn word_addr(value: Address) -> Bytes {
    Bytes::from(value.abi_encode())
}

fn provider() -> HashMapStorageProvider {
    HashMapStorageProvider::new(CHAIN_ID)
}

/// Deployer still owns the local ISM, controller is its pending owner and
/// already owns the ICA router: the state right after `mise run owner:transfer`.
/// The router quotes a zero fee so `initialize` can dispatch the remote
/// `acceptOwnership()` calls without a balance.
fn stub_pre_initialize(p: &mut HashMapStorageProvider) {
    StorageHandle::enter(p, |storage| {
        HyperlaneControllerContract::new(storage)
            .deployer
            .write(deployer())
            .unwrap();
    });
    // The deployer enrolled the ICA router of each remote chain.
    p.stub_sub_call_at_selector(
        ica_router(),
        IHyperlaneRouter::routersCall::SELECTOR,
        Bytes::from(v(0xe0).into_word().abi_encode()),
    );
    p.stub_sub_call_at_selector(
        ica_router(),
        IInterchainAccountRouter::quoteGasPaymentCall::SELECTOR,
        Bytes::from(U256::ZERO.abi_encode()),
    );
    p.stub_sub_call_at_selector(
        ica_router(),
        IInterchainAccountRouter::callRemoteCall::SELECTOR,
        Bytes::from(B256::repeat_byte(0xaa).abi_encode()),
    );
    p.stub_sub_call_at_selector(
        local_ism(),
        IOwnable::ownerCall::SELECTOR,
        word_addr(deployer()),
    );
    p.stub_sub_call_at_selector(
        local_ism(),
        IStorageMultisigIsm::pendingOwnerCall::SELECTOR,
        word_addr(CROSSCHAIN_BRIDGE_ADDRESS),
    );
    p.stub_sub_call_at_selector(
        ica_router(),
        IOwnable::ownerCall::SELECTOR,
        word_addr(CROSSCHAIN_BRIDGE_ADDRESS),
    );
    stub_bridge(p);
    p.enable_sub_call_stub();
}

/// The bridge returns a message id to every owner call.
fn stub_bridge(p: &mut HashMapStorageProvider) {
    p.stub_sub_call_at(
        CROSSCHAIN_BRIDGE_ADDRESS,
        Bytes::from(B256::repeat_byte(0xaa).abi_encode()),
    );
}

fn hook(n: u8) -> Address {
    let mut bytes = [0u8; 20];
    bytes[18] = 0x0a;
    bytes[19] = n;
    Address::from(bytes)
}

fn announce(n: u8) -> Address {
    let mut bytes = [0u8; 20];
    bytes[18] = 0x0b;
    bytes[19] = n;
    Address::from(bytes)
}

fn relay(n: u8) -> Address {
    let mut bytes = [0u8; 20];
    bytes[18] = 0x0c;
    bytes[19] = n;
    Address::from(bytes)
}

fn contracts(ism: Address, hook: Address, validator_announce: Address) -> DomainContracts {
    DomainContracts {
        ism,
        hook,
        validator_announce,
        relay: relay(9),
    }
}

fn initialize_call() -> Bytes {
    IHyperlaneController::initializeCall {
        icaRouter: ica_router(),
        domains: vec![LOCAL, SEPOLIA, BSC],
        isms: vec![local_ism(), sepolia_ism(), bsc_ism()],
        hooks: vec![hook(1), hook(2), hook(3)],
        validatorAnnounces: vec![announce(1), announce(2), announce(3)],
        relays: vec![relay(1), relay(2), relay(3)],
    }
    .abi_encode()
    .into()
}

fn initialized_provider() -> HashMapStorageProvider {
    let mut p = provider();
    stub_pre_initialize(&mut p);
    StorageHandle::enter(&mut p, |storage| {
        dispatch(storage, &initialize_call(), deployer(), U256::ZERO).unwrap();
    });
    // The local ISM holds the deploy set {v1} / 1.
    stub_router_and_ism(&mut p, U256::ZERO, &[v(1)], 1);
    p
}

fn stub_router_and_ism(
    p: &mut HashMapStorageProvider,
    fee: U256,
    validators: &[Address],
    threshold: u8,
) {
    p.stub_sub_call_at_selector(
        ica_router(),
        IInterchainAccountRouter::quoteGasPaymentCall::SELECTOR,
        Bytes::from(fee.abi_encode()),
    );
    p.stub_sub_call_at_selector(
        ica_router(),
        IInterchainAccountRouter::callRemoteCall::SELECTOR,
        Bytes::from(B256::repeat_byte(0xaa).abi_encode()),
    );
    p.stub_sub_call_at_selector(
        local_ism(),
        IStorageMultisigIsm::validatorsAndThresholdCall::SELECTOR,
        Bytes::from(
            IStorageMultisigIsm::validatorsAndThresholdCall::abi_encode_returns(
                &IStorageMultisigIsm::validatorsAndThresholdReturn {
                    _0: validators.to_vec(),
                    _1: threshold,
                },
            ),
        ),
    );
}

fn topics(p: &HashMapStorageProvider) -> Vec<B256> {
    p.get_events(HYPERLANE_CONTROLLER_ADDRESS)
        .iter()
        .map(|log| log.topics()[0])
        .collect()
}

fn revert_selector(err: outbe_primitives::error::PrecompileError) -> [u8; 4] {
    match err {
        outbe_primitives::error::PrecompileError::RevertBytes(bytes) if bytes.len() >= 4 => {
            bytes[..4].try_into().expect("selector")
        }
        other => panic!("expected typed revert, got {other:?}"),
    }
}

/// The owner calls that the controller made through `CROSSCHAIN_BRIDGE_ADDRESS`
/// since sub-call `start`, as `(domain, to, data)`. `None` is a call on Outbe.
fn owner_calls(p: &HashMapStorageProvider, start: usize) -> Vec<(Option<u32>, Address, Bytes)> {
    let mut out = Vec::new();
    for input in &p.sub_call_inputs()[start..] {
        if input.target != CROSSCHAIN_BRIDGE_ADDRESS {
            continue;
        }
        if let Ok(local) = callLocalCall::abi_decode(&input.calldata) {
            out.push((None, local.call.to, local.call.data));
        } else {
            let remote = callRemoteCall::abi_decode(&input.calldata).unwrap();
            for call in remote.calls {
                out.push((Some(remote.domain), call.to, call.data));
            }
        }
    }
    out
}

#[test]
fn initialize_accepts_ism_ownership_and_stores_table() {
    let p = initialized_provider();
    let mut p = p;
    StorageHandle::enter(&mut p, |storage| {
        let c = HyperlaneControllerContract::new(storage);
        assert_eq!(c.ica_router.read().unwrap(), ica_router());
        assert_eq!(c.ism_by_domain.read(&LOCAL).unwrap(), local_ism());
        for (domain, n) in [(LOCAL, 1), (SEPOLIA, 2), (BSC, 3)] {
            assert_eq!(
                c.validator_announce_by_domain.read(&domain).unwrap(),
                announce(n)
            );
        }
        assert_eq!(c.ism_by_domain.read(&SEPOLIA).unwrap(), sepolia_ism());
        assert_eq!(c.domains.read_all().unwrap(), vec![LOCAL, SEPOLIA, BSC]);
        let call = IHyperlaneController::validatorAnnounceByDomainCall { domain: BSC };
        let ret = dispatch(
            c.storage.clone(),
            &call.abi_encode(),
            stranger(),
            U256::ZERO,
        )
        .unwrap();
        assert_eq!(
            IHyperlaneController::validatorAnnounceByDomainCall::abi_decode_returns(&ret).unwrap(),
            announce(3)
        );
    });
    let t = topics(&p);
    assert_eq!(
        t.iter()
            .filter(|h| **h == IHyperlaneController::HyperlaneChainAdded::SIGNATURE_HASH)
            .count(),
        3
    );
    // The owner accepts the local ISM and, through its Interchain Account,
    // the two remote ISMs.
    let accept = Bytes::from(IStorageMultisigIsm::acceptOwnershipCall {}.abi_encode());
    assert_eq!(
        owner_calls(&p, 0),
        vec![
            (None, local_ism(), accept.clone()),
            (Some(SEPOLIA), sepolia_ism(), accept.clone()),
            (Some(BSC), bsc_ism(), accept),
        ]
    );
    assert!(t.contains(&IHyperlaneController::IcaRouterSet::SIGNATURE_HASH));
    assert!(t.contains(&IHyperlaneController::GasMarkupSet::SIGNATURE_HASH));
    // Each chain gives its contracts. The ICA router of a remote chain comes
    // from the Outbe ICA router, and Outbe itself has none.
    let added: Vec<(u32, Address, Address)> = p
        .get_events(HYPERLANE_CONTROLLER_ADDRESS)
        .iter()
        .filter_map(|log| IHyperlaneController::HyperlaneChainAdded::decode_log_data(log).ok())
        .map(|e| (e.chainId, e.hook, e.icaRouter))
        .collect();
    assert_eq!(
        added,
        vec![
            (LOCAL, hook(1), Address::ZERO),
            (SEPOLIA, hook(2), v(0xe0)),
            (BSC, hook(3), v(0xe0)),
        ]
    );
}

/// A failed sync emits its raw error. Before `initialize`, sync does nothing
/// and emits nothing.
#[test]
fn a_failed_sync_emits_validators_and_threshold_apply_failed() {
    use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
    let run = |p: &mut HashMapStorageProvider| {
        StorageHandle::enter(p, |storage| {
            let ctx = BlockRuntimeContext::new(
                BlockContext {
                    block_gas_limit: 0,
                    user_gas_used: 0,
                    block_number: 10,
                    timestamp: 1_700_000_000,
                    chain_id: CHAIN_ID,
                    genesis_hash: B256::ZERO,
                    genesis_timestamp: 1_700_000_000,
                    proposer: Address::ZERO,
                    validators: Vec::new(),
                },
                storage,
            );
            crate::lifecycle::sync_validators(&ctx).unwrap();
        });
    };
    let mut p = provider();
    StorageHandle::enter(&mut p, |storage| {
        assert!(!HyperlaneControllerContract::new(storage).sync().unwrap());
    });
    assert!(topics(&p).is_empty());

    let reason = Bytes::from_static(&[0xde, 0xad]);
    p.stub_sub_call_revert_at(HYPERLANE_CONTROLLER_ADDRESS, reason.clone());
    p.enable_sub_call_stub();
    run(&mut p);
    let failed = IHyperlaneController::ValidatorsAndThresholdApplyFailed::decode_log_data(
        p.get_events(HYPERLANE_CONTROLLER_ADDRESS).last().unwrap(),
    )
    .unwrap();
    assert_eq!(failed.errorData, reason);
}

#[test]
fn initialize_is_gated_and_one_shot() {
    // Not the deployer, even when it owns the ISM from calldata.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    p.stub_sub_call_at_selector(
        local_ism(),
        IOwnable::ownerCall::SELECTOR,
        word_addr(stranger()),
    );
    StorageHandle::enter(&mut p, |storage| {
        let err = dispatch(storage, &initialize_call(), stranger(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::NotDeployer::SELECTOR
        );
    });

    // No deployer seeded: nobody can initialize.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    StorageHandle::enter(&mut p, |storage| {
        HyperlaneControllerContract::new(storage.clone())
            .deployer
            .write(Address::ZERO)
            .unwrap();
        let err = dispatch(storage, &initialize_call(), Address::ZERO, U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::NotDeployer::SELECTOR
        );
    });

    // The deployer, but not the local ISM owner.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    p.stub_sub_call_at_selector(
        local_ism(),
        IOwnable::ownerCall::SELECTOR,
        word_addr(stranger()),
    );
    StorageHandle::enter(&mut p, |storage| {
        let err = dispatch(storage, &initialize_call(), deployer(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::NotIsmOwner::SELECTOR
        );
    });

    // Pending owner is not the controller.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    p.stub_sub_call_at_selector(
        local_ism(),
        IStorageMultisigIsm::pendingOwnerCall::SELECTOR,
        word_addr(stranger()),
    );
    StorageHandle::enter(&mut p, |storage| {
        let err = dispatch(storage, &initialize_call(), deployer(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::IsmNotPendingToOwner::SELECTOR
        );
    });

    // Router not yet transferred.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    p.stub_sub_call_at_selector(
        ica_router(),
        IOwnable::ownerCall::SELECTOR,
        word_addr(deployer()),
    );
    StorageHandle::enter(&mut p, |storage| {
        let err = dispatch(storage, &initialize_call(), deployer(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::NotOwnedByOwner::SELECTOR
        );
    });

    // Table without the local domain.
    let mut p = provider();
    stub_pre_initialize(&mut p);
    StorageHandle::enter(&mut p, |storage| {
        let call: Bytes = IHyperlaneController::initializeCall {
            icaRouter: ica_router(),
            domains: vec![SEPOLIA],
            isms: vec![sepolia_ism()],
            hooks: vec![hook(2)],
            validatorAnnounces: vec![announce(2)],
            relays: vec![relay(2)],
        }
        .abi_encode()
        .into();
        let err = dispatch(storage, &call, deployer(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::LocalDomainMissing::SELECTOR
        );
    });

    // ValidatorAnnounce list shorter than the domains, then a zero ValidatorAnnounce.
    for (announces, error) in [
        (
            vec![announce(1)],
            IHyperlaneController::ValidatorAnnounceLengthMismatch::SELECTOR,
        ),
        (
            vec![announce(1), Address::ZERO],
            IHyperlaneController::InvalidAddress::SELECTOR,
        ),
    ] {
        let mut p = provider();
        stub_pre_initialize(&mut p);
        StorageHandle::enter(&mut p, |storage| {
            let call: Bytes = IHyperlaneController::initializeCall {
                icaRouter: ica_router(),
                domains: vec![LOCAL, SEPOLIA],
                isms: vec![local_ism(), sepolia_ism()],
                hooks: vec![hook(1), hook(2)],
                validatorAnnounces: announces,
                relays: vec![relay(1), relay(2)],
            }
            .abi_encode()
            .into();
            let err = dispatch(storage.clone(), &call, deployer(), U256::ZERO).unwrap_err();
            assert_eq!(revert_selector(err), error);
            assert!(!HyperlaneControllerContract::new(storage)
                .is_initialized()
                .unwrap());
        });
    }

    // Second call.
    let mut p = initialized_provider();
    StorageHandle::enter(&mut p, |storage| {
        let err = dispatch(storage, &initialize_call(), deployer(), U256::ZERO).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::AlreadyInitialized::SELECTOR
        );
    });
}

#[test]
fn rotation_calls_every_remote_ism_then_the_local_one() {
    let mut p = initialized_provider();
    let start = p.sub_call_inputs().len();
    StorageHandle::enter(&mut p, |storage| {
        HyperlaneControllerContract::new(storage)
            .set_validators_and_threshold(&[v(1), v(2), v(3)], 2)
            .unwrap();
    });
    let set = Bytes::from(
        IStorageMultisigIsm::setValidatorsAndThresholdCall {
            _validators: vec![v(1), v(2), v(3)],
            _threshold: 2,
        }
        .abi_encode(),
    );
    assert_eq!(
        owner_calls(&p, start),
        vec![
            (Some(SEPOLIA), sepolia_ism(), set.clone()),
            (Some(BSC), bsc_ism(), set.clone()),
            (None, local_ism(), set),
        ]
    );
}

#[test]
fn domains_can_be_added_and_removed_except_the_local_one() {
    let mut p = initialized_provider();
    StorageHandle::enter(&mut p, |storage| {
        let mut c = HyperlaneControllerContract::new(storage);
        c.add_domain(1, contracts(v(5), hook(5), announce(5)), Address::ZERO)
            .unwrap();
        assert_eq!(c.domains.read_all().unwrap(), vec![LOCAL, SEPOLIA, BSC, 1]);
        c.add_domain(1, contracts(v(6), hook(6), announce(6)), Address::ZERO)
            .unwrap();
        assert_eq!(c.ism_by_domain.read(&1).unwrap(), v(6));
        assert_eq!(
            c.validator_announce_by_domain.read(&1).unwrap(),
            announce(6)
        );
        assert_eq!(c.domains.read_all().unwrap().len(), 4);

        c.remove_domain(SEPOLIA).unwrap();
        assert_eq!(c.domains.read_all().unwrap(), vec![LOCAL, BSC, 1]);
        assert_eq!(c.ism_by_domain.read(&SEPOLIA).unwrap(), Address::ZERO);
        assert_eq!(c.hook_by_domain.read(&SEPOLIA).unwrap(), Address::ZERO);
        assert_eq!(
            c.validator_announce_by_domain.read(&SEPOLIA).unwrap(),
            Address::ZERO
        );

        assert!(c.remove_domain(SEPOLIA).is_err());
        assert!(c.remove_domain(LOCAL).is_err());
        assert!(c
            .add_domain(LOCAL, contracts(v(7), hook(7), announce(7)), Address::ZERO)
            .is_err());
        assert!(c
            .add_domain(0, contracts(v(7), hook(7), announce(7)), Address::ZERO)
            .is_err());
        assert!(c
            .add_domain(2, contracts(v(7), hook(7), Address::ZERO), Address::ZERO)
            .is_err());
    });
}

#[test]
fn add_domain_sends_ownership_and_the_local_set_in_one_message() {
    let mut p = initialized_provider();
    // The active set already differs from the local ISM: the new chain gets
    // the local ISM set, the same set as the other chains.
    stub_router_and_ism(&mut p, U256::ZERO, &[v(2), v(3)], 2);
    let start = p.sub_call_inputs().len();
    StorageHandle::enter(&mut p, |storage| {
        let mut c = HyperlaneControllerContract::new(storage);
        c.add_domain(1, contracts(v(5), hook(5), announce(5)), Address::ZERO)
            .unwrap();
    });
    let messages = p.sub_call_inputs()[start..]
        .iter()
        .filter(|input| input.target == CROSSCHAIN_BRIDGE_ADDRESS)
        .count();
    assert_eq!(messages, 1);
    let set = Bytes::from(
        IStorageMultisigIsm::setValidatorsAndThresholdCall {
            _validators: vec![v(2), v(3)],
            _threshold: 2,
        }
        .abi_encode(),
    );
    let accept = Bytes::from(IStorageMultisigIsm::acceptOwnershipCall {}.abi_encode());
    assert_eq!(
        owner_calls(&p, start),
        vec![(Some(1), v(5), accept), (Some(1), v(5), set)]
    );
}

#[test]
fn operations_require_initialization() {
    let mut p = provider();
    p.enable_sub_call_stub();
    StorageHandle::enter(&mut p, |storage| {
        let mut c = HyperlaneControllerContract::new(storage);
        assert!(matches!(
            c.set_validators_and_threshold(&[v(1)], 1),
            Err(outbe_primitives::error::PrecompileError::RevertBytes(_))
        ));
        assert!(c
            .add_domain(
                SEPOLIA,
                contracts(v(1), hook(1), announce(1)),
                Address::ZERO
            )
            .is_err());
    });
}

#[test]
fn validator_shape_checks() {
    assert!(validate_validators(&[v(1), v(2)], 2).is_ok());
    assert!(matches!(
        validate_validators(&[], 1),
        Err(HyperlaneControllerError::InvalidValidatorCount { .. })
    ));
    assert!(matches!(
        validate_validators(&[v(1)], 0),
        Err(HyperlaneControllerError::InvalidThreshold { .. })
    ));
    assert!(matches!(
        validate_validators(&[v(1)], 2),
        Err(HyperlaneControllerError::InvalidThreshold { .. })
    ));
    assert!(matches!(
        validate_validators(&[v(1), v(1)], 1),
        Err(HyperlaneControllerError::InvalidValidator { .. })
    ));
    assert!(matches!(
        validate_validators(&[Address::ZERO], 1),
        Err(HyperlaneControllerError::InvalidValidator { .. })
    ));
    let many: Vec<Address> = (0..=255u16)
        .map(|i| Address::from_word(B256::from(U256::from(i + 1))))
        .collect();
    assert!(matches!(
        validate_validators(&many, 1),
        Err(HyperlaneControllerError::InvalidValidatorCount { .. })
    ));
}

/// Registers `addr` with a BLS key that starts with `seed` and activates it
/// through a boundary. The first call also configures the validator set.
fn activate(storage: StorageHandle<'_>, addr: Address, seed: u8) -> Result<(), PrecompileError> {
    let mut vs = ValidatorSet::new(storage);
    if vs.config_max_validators.read()? == 0 {
        vs.test_configure_registry()?;
    }
    let mut pubkey = [0u8; 48];
    pubkey[0] = seed;
    let minimum = U256::from(1_000u64);
    vs.test_seed_authoritative_min_stake(minimum)?;
    vs.register_validator(addr, &pubkey)?;
    vs.test_seed_authoritative_bonded(addr, minimum)?;
    vs.activate_validator_via_boundary_for_test(addr)?;
    Ok(())
}

mod sync {
    use super::*;

    #[test]
    fn threshold_is_two_thirds_rounded_up() {
        assert_eq!(crate::consensus_threshold(1).unwrap(), 1);
        assert_eq!(crate::consensus_threshold(2).unwrap(), 2);
        assert_eq!(crate::consensus_threshold(3).unwrap(), 2);
        assert_eq!(crate::consensus_threshold(4).unwrap(), 3);
        assert_eq!(crate::consensus_threshold(255).unwrap(), 170);
        assert!(crate::consensus_threshold(0).is_err());
        assert!(crate::consensus_threshold(256).is_err());
    }

    #[test]
    fn sync_mirrors_the_active_set_and_is_idempotent() {
        let mut p = initialized_provider();
        // ISM currently holds a stale set {v1} / 1.
        stub_router_and_ism(&mut p, U256::ZERO, &[v(1)], 1);
        StorageHandle::enter(&mut p, |storage| {
            for (i, addr) in [v(1), v(2), v(3), v(4)].into_iter().enumerate() {
                activate(storage.clone(), addr, i as u8 + 1).unwrap();
            }
        });
        // v4 signs Hyperlane checkpoints with a dedicated key.
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            c.set_hyperlane_signer(v(4), v(9)).unwrap();
        });
        p.clear_events(HYPERLANE_CONTROLLER_ADDRESS);
        let call: Bytes = IHyperlaneController::syncCall {}.abi_encode().into();
        StorageHandle::enter(&mut p, |storage| {
            // Only the epoch boundary system transaction can rotate.
            let err = dispatch(storage.clone(), &call, stranger(), U256::ZERO).unwrap_err();
            assert_eq!(
                revert_selector(err),
                IHyperlaneController::NotSystemTransaction::SELECTOR
            );
            let ret = dispatch(storage, &call, OUTBE_SYSTEM_TX_ADDRESS, U256::ZERO).unwrap();
            assert!(IHyperlaneController::syncCall::abi_decode_returns(&ret).unwrap());
        });
        let (_, _, data) = owner_calls(&p, 0).pop().unwrap();
        let applied =
            IStorageMultisigIsm::setValidatorsAndThresholdCall::abi_decode(&data).unwrap();
        assert_eq!(applied._threshold, 3);
        assert_eq!(applied._validators.len(), 4);

        // ISM now reports the mirrored set (any order): nothing to do.
        stub_router_and_ism(&mut p, U256::ZERO, &[v(9), v(3), v(2), v(1)], 3);
        p.clear_events(HYPERLANE_CONTROLLER_ADDRESS);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            assert!(!c.sync().unwrap());
        });
        assert!(topics(&p).is_empty());

        // The validator address of v4 is not its signer: that set is stale.
        stub_router_and_ism(&mut p, U256::ZERO, &[v(4), v(3), v(2), v(1)], 3);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            assert!(c.sync().unwrap());
        });
    }
}

mod liveness {
    use super::*;
    use crate::schema::validator_domain_key;
    use crate::{Report, MAX_MISSES};
    use alloy_primitives::b256;

    const FIXTURE_HOOK: Address = address!("0x6543cef9bbe42d66b5b36ccaf9374de2b55f9cbc");
    const FIXTURE_VALIDATOR: Address = address!("0x4fe927ab711793954b3a29969ecd4a60d6d265d0");
    struct Checkpoint {
        root: B256,
        index: u32,
    }

    fn checkpoint_0() -> Checkpoint {
        Checkpoint {
            root: b256!("0xb8f3591fc1f80eaecba71902c5a172bb89783f96eb34dacf4fec14ef5d8e4765"),
            index: 0,
        }
    }

    fn checkpoint_2() -> Checkpoint {
        Checkpoint {
            root: b256!("0x5cd1ceeff6f033960677157f13b472fcfb1617638dbdfb0ab0cde36cd94bf050"),
            index: 2,
        }
    }

    fn submit_call(domain: u32, checkpoint: &Checkpoint, index: u32) -> Bytes {
        IHyperlaneController::submitReportCall {
            domain,
            index,
            root: checkpoint.root,
            latestIndex: 0,
            notServing: Vec::new(),
            notDelivered: Vec::new(),
        }
        .abi_encode()
        .into()
    }

    /// Initialized controller with the fixture hook on the local domain and
    /// the fixture validator active.
    fn liveness_provider() -> HashMapStorageProvider {
        let mut p = provider();
        stub_pre_initialize(&mut p);
        StorageHandle::enter(&mut p, |storage| {
            let call: Bytes = IHyperlaneController::initializeCall {
                icaRouter: ica_router(),
                domains: vec![LOCAL, SEPOLIA],
                isms: vec![local_ism(), sepolia_ism()],
                hooks: vec![FIXTURE_HOOK, hook(2)],
                validatorAnnounces: vec![announce(1), announce(2)],
                relays: vec![relay(1), relay(2)],
            }
            .abi_encode()
            .into();
            dispatch(storage.clone(), &call, deployer(), U256::ZERO).unwrap();
            activate(storage, FIXTURE_VALIDATOR, 1).unwrap();
        });
        p
    }

    /// Stores a submission of `index` at `block` under the
    /// `validator_domain_key` `key`.
    fn write_submission(
        c: &HyperlaneControllerContract<'_>,
        key: B256,
        index: u32,
        block: u64,
    ) -> Result<(), PrecompileError> {
        c.submitted_index.write(&key, index)?;
        c.submitted_block.write(&key, block)
    }

    #[test]
    fn submit_accepts_an_active_validator_and_rejects_the_rest() {
        let mut p = liveness_provider();
        p.set_block_number(100);
        p.clear_events(HYPERLANE_CONTROLLER_ADDRESS);
        StorageHandle::enter(&mut p, |storage| {
            let two = checkpoint_2();
            dispatch(
                storage.clone(),
                &submit_call(LOCAL, &two, 2),
                FIXTURE_VALIDATOR,
                U256::ZERO,
            )
            .unwrap();
            let view: Bytes = IHyperlaneController::submittedIndexCall {
                validator: FIXTURE_VALIDATOR,
                domain: LOCAL,
            }
            .abi_encode()
            .into();
            let ret = dispatch(storage.clone(), &view, stranger(), U256::ZERO).unwrap();
            assert_eq!(
                IHyperlaneController::submittedIndexCall::abi_decode_returns(&ret).unwrap(),
                2
            );

            let not_validator = dispatch(
                storage.clone(),
                &submit_call(LOCAL, &two, 2),
                stranger(),
                U256::ZERO,
            )
            .unwrap_err();
            assert_eq!(
                revert_selector(not_validator),
                IHyperlaneController::NotActiveValidator::SELECTOR
            );

            let no_hook = dispatch(
                storage.clone(),
                &submit_call(BSC, &two, 2),
                FIXTURE_VALIDATOR,
                U256::ZERO,
            )
            .unwrap_err();
            assert_eq!(
                revert_selector(no_hook),
                IHyperlaneController::UnknownHook::SELECTOR
            );

            let older = dispatch(
                storage.clone(),
                &submit_call(LOCAL, &checkpoint_0(), 0),
                FIXTURE_VALIDATOR,
                U256::ZERO,
            )
            .unwrap_err();
            assert_eq!(
                revert_selector(older),
                IHyperlaneController::StaleIndex::SELECTOR
            );

            let repeat = dispatch(
                storage,
                &submit_call(LOCAL, &two, 2),
                FIXTURE_VALIDATOR,
                U256::ZERO,
            )
            .unwrap_err();
            assert_eq!(
                revert_selector(repeat),
                IHyperlaneController::StaleIndex::SELECTOR
            );
        });
        let submitted = topics(&p)
            .iter()
            .filter(|h| **h == IHyperlaneController::CheckpointSubmitted::SIGNATURE_HASH)
            .count();
        assert_eq!(submitted, 1);
    }

    #[test]
    fn hyperlane_delegate_is_independent_from_oracle_and_checkpoint_signer() {
        use outbe_validatorset::delegation::ValidatorDelegateRole;

        let mut p = liveness_provider();
        let oracle = v(8);
        let hyperlane = v(9);
        StorageHandle::enter(&mut p, |storage| {
            let mut validators = ValidatorSet::new(storage.clone());
            validators
                .set_delegate(FIXTURE_VALIDATOR, ValidatorDelegateRole::Oracle, oracle)
                .unwrap();
            let set_signer: Bytes =
                IHyperlaneController::setHyperlaneSignerCall { signer: hyperlane }
                    .abi_encode()
                    .into();
            dispatch(storage.clone(), &set_signer, FIXTURE_VALIDATOR, U256::ZERO).unwrap();
            let checkpoint = submit_call(LOCAL, &checkpoint_2(), 2);
            assert_eq!(
                revert_selector(
                    dispatch(storage.clone(), &checkpoint, hyperlane, U256::ZERO).unwrap_err()
                ),
                IHyperlaneController::NotActiveValidator::SELECTOR,
                "the checkpoint signer is not a transaction sender"
            );

            validators
                .set_delegate(
                    FIXTURE_VALIDATOR,
                    ValidatorDelegateRole::Hyperlane,
                    hyperlane,
                )
                .unwrap();
            for sender in [oracle, FIXTURE_VALIDATOR, stranger()] {
                for input in [&set_signer, &checkpoint] {
                    assert_eq!(
                        revert_selector(
                            dispatch(storage.clone(), input, sender, U256::ZERO).unwrap_err()
                        ),
                        IHyperlaneController::NotActiveValidator::SELECTOR
                    );
                }
            }
            dispatch(storage.clone(), &checkpoint, hyperlane, U256::ZERO).unwrap();
            let controller = HyperlaneControllerContract::new(storage);
            assert_eq!(
                controller
                    .submitted_index
                    .read(&validator_domain_key(FIXTURE_VALIDATOR, LOCAL))
                    .unwrap(),
                2
            );
            assert_eq!(
                controller
                    .submitted_index
                    .read(&validator_domain_key(hyperlane, LOCAL))
                    .unwrap(),
                0
            );
        });
    }

    #[test]
    fn a_signer_cannot_be_shared_between_active_validators() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            activate(storage.clone(), v(2), 2).unwrap();
            let mut c = HyperlaneControllerContract::new(storage);
            c.set_hyperlane_signer(v(2), v(9)).unwrap();
            let err = c.set_hyperlane_signer(FIXTURE_VALIDATOR, v(9)).unwrap_err();
            assert_eq!(
                revert_selector(err),
                IHyperlaneController::SignerTaken::SELECTOR
            );
            let err = c.set_hyperlane_signer(FIXTURE_VALIDATOR, v(2)).unwrap_err();
            assert_eq!(
                revert_selector(err),
                IHyperlaneController::SignerTaken::SELECTOR
            );
            c.set_hyperlane_signer(v(2), Address::ZERO).unwrap();
            c.set_hyperlane_signer(FIXTURE_VALIDATOR, v(9)).unwrap();
        });
    }

    #[test]
    fn registered_signer_replaces_the_validator_address() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            // A stranger key cannot register a signer, the validator can.
            let set: Bytes = IHyperlaneController::setHyperlaneSignerCall { signer: v(9) }
                .abi_encode()
                .into();
            assert!(dispatch(storage.clone(), &set, stranger(), U256::ZERO).is_err());
            dispatch(storage.clone(), &set, FIXTURE_VALIDATOR, U256::ZERO).unwrap();
            let signer = |storage: &StorageHandle| {
                HyperlaneControllerContract::new(storage.clone())
                    .hyperlane_signer(FIXTURE_VALIDATOR)
                    .unwrap()
            };
            assert_eq!(signer(&storage), v(9));
            // Zero resets to the validator address.
            let reset: Bytes = IHyperlaneController::setHyperlaneSignerCall {
                signer: Address::ZERO,
            }
            .abi_encode()
            .into();
            dispatch(storage.clone(), &reset, FIXTURE_VALIDATOR, U256::ZERO).unwrap();
            assert_eq!(signer(&storage), FIXTURE_VALIDATOR);
        });
    }

    const ROOT_A: B256 = B256::repeat_byte(0xa1);
    const ROOT_B: B256 = B256::repeat_byte(0xb2);

    /// Stores the vote `root` at `index` under the `validator_domain_key`
    /// `key`.
    fn write_vote(
        c: &HyperlaneControllerContract<'_>,
        key: B256,
        index: u32,
        root: B256,
    ) -> Result<(), PrecompileError> {
        c.vote_index.write(&key, index)?;
        c.vote_root.write(&key, root)
    }

    /// Activates v(2), v(3), v(4). With the fixture validator, the active set
    /// has four validators and the threshold is three.
    fn four_validators(storage: StorageHandle<'_>) {
        for (i, addr) in [v(2), v(3), v(4)].into_iter().enumerate() {
            activate(storage.clone(), addr, i as u8 + 2).unwrap();
        }
    }

    /// Makes `block` the first block of an epoch.
    fn start_epoch(storage: StorageHandle<'_>, block: u64) {
        outbe_validatorset::hooks::advance_epoch(storage, 1_700_000_000, block).unwrap();
    }

    fn module_ctx(
        block: u64,
        storage: StorageHandle<'_>,
    ) -> outbe_primitives::block::BlockRuntimeContext<'_> {
        outbe_primitives::block::BlockRuntimeContext::new(
            outbe_primitives::block::BlockContext {
                block_gas_limit: 0,
                user_gas_used: 0,
                block_number: block,
                timestamp: 1_700_000_000,
                chain_id: CHAIN_ID,
                genesis_hash: B256::ZERO,
                genesis_timestamp: 1_700_000_000,
                proposer: Address::ZERO,
                validators: Vec::new(),
            },
            storage,
        )
    }

    fn four() -> [Address; 4] {
        [FIXTURE_VALIDATOR, v(2), v(3), v(4)]
    }

    #[test]
    fn the_first_call_of_a_round_gives_the_report_and_the_latest_index() {
        use crate::schema::{complaints_key, Fault};
        use crate::MAX_REPORT_ADDRESSES;

        let mut p = liveness_provider();
        p.set_block_number(100);
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let mut c = HyperlaneControllerContract::new(storage.clone());
            let key = validator_domain_key(FIXTURE_VALIDATOR, LOCAL);
            let serving = complaints_key(v(3), LOCAL, Fault::NotServing);
            let delivered = complaints_key(v(4), LOCAL, Fault::NotDelivered);
            c.target_index.write(&LOCAL, 2).unwrap();
            assert_eq!(c.current_round().unwrap(), 1);

            // The vote carries the report. A validator named two times in one
            // list counts one time. The latest index of the report is above
            // the signed index.
            let report = Report {
                latest_index: 7,
                not_serving: &[v(3), v(3)],
                not_delivered: &[v(4)],
            };
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 2, ROOT_A, &report)
                .unwrap();
            assert_eq!(c.report_round.read(&key).unwrap(), 1);
            assert_eq!(c.submitted_index.read(&key).unwrap(), 7);
            assert_eq!(c.vote_root.read(&key).unwrap(), ROOT_A);
            assert_eq!(c.complaints_at(&serving, 1).unwrap(), 1);
            assert_eq!(c.complaints_at(&delivered, 1).unwrap(), 1);

            // A second validator adds its vote.
            c.record_submission(v(2), LOCAL, 2, ROOT_A, &report)
                .unwrap();
            assert_eq!(c.complaints_at(&serving, 1).unwrap(), 2);

            // A later call of the same round changes the vote, not the report.
            let other = Report {
                latest_index: 0,
                not_serving: &[v(4)],
                not_delivered: &[v(3)],
            };
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 2, ROOT_B, &other)
                .unwrap();
            assert_eq!(c.vote_root.read(&key).unwrap(), ROOT_B);
            assert_eq!(
                c.complaints_at(&complaints_key(v(4), LOCAL, Fault::NotServing), 1)
                    .unwrap(),
                0
            );

            // The views.
            let round: Bytes = IHyperlaneController::livenessRoundCall {}
                .abi_encode()
                .into();
            let ret = dispatch(storage.clone(), &round, stranger(), U256::ZERO).unwrap();
            assert_eq!(
                IHyperlaneController::livenessRoundCall::abi_decode_returns(&ret).unwrap(),
                1
            );
            let reported: Bytes = IHyperlaneController::reportedRoundCall {
                validator: FIXTURE_VALIDATOR,
                domain: LOCAL,
            }
            .abi_encode()
            .into();
            let ret = dispatch(storage, &reported, stranger(), U256::ZERO).unwrap();
            assert_eq!(
                IHyperlaneController::reportedRoundCall::abi_decode_returns(&ret).unwrap(),
                1
            );

            // The verdict starts the next round. The votes of round 1 do not
            // count in round 2, and the validator can report again.
            c.check_liveness().unwrap();
            assert_eq!(c.current_round().unwrap(), 2);
            assert_eq!(c.complaints_at(&serving, 2).unwrap(), 0);
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 2, ROOT_A, &report)
                .unwrap();
            assert_eq!(c.report_round.read(&key).unwrap(), 2);
            assert_eq!(c.complaints_at(&serving, 2).unwrap(), 1);

            // The two lists hold 32 addresses at most.
            let many = vec![v(9); MAX_REPORT_ADDRESSES + 1];
            let signed = checkpoint_2();
            let long = Report {
                latest_index: 0,
                not_serving: &many,
                not_delivered: &[],
            };
            let error = c
                .submit_report(FIXTURE_VALIDATOR, LOCAL, signed.index, signed.root, &long)
                .unwrap_err();
            assert_eq!(
                revert_selector(error),
                IHyperlaneController::ReportTooLong::SELECTOR
            );
        });
    }

    #[test]
    fn a_checkpoint_at_the_target_index_is_a_vote_and_a_new_root_replaces_it() {
        let mut p = liveness_provider();
        p.set_block_number(100);
        StorageHandle::enter(&mut p, |storage| {
            let two = checkpoint_2();
            let submit = submit_call(LOCAL, &two, 2);
            let mut c = HyperlaneControllerContract::new(storage.clone());
            let key = validator_domain_key(FIXTURE_VALIDATOR, LOCAL);

            // No target: the checkpoint is only the latest index.
            dispatch(storage.clone(), &submit, FIXTURE_VALIDATOR, U256::ZERO).unwrap();
            assert_eq!(c.vote_index.read(&key).unwrap(), 0);

            // Index 2 is the target now: the same checkpoint is a vote.
            c.target_index.write(&LOCAL, 2).unwrap();
            dispatch(storage.clone(), &submit, FIXTURE_VALIDATOR, U256::ZERO).unwrap();
            let view: Bytes = IHyperlaneController::targetVoteCall {
                validator: FIXTURE_VALIDATOR,
                domain: LOCAL,
            }
            .abi_encode()
            .into();
            let ret = dispatch(storage.clone(), &view, stranger(), U256::ZERO).unwrap();
            let vote = IHyperlaneController::targetVoteCall::abi_decode_returns(&ret).unwrap();
            assert_eq!((vote.index, vote.root), (2, two.root));

            // The same vote again changes nothing.
            let repeat = dispatch(storage, &submit, FIXTURE_VALIDATOR, U256::ZERO).unwrap_err();
            assert_eq!(
                revert_selector(repeat),
                IHyperlaneController::StaleIndex::SELECTOR
            );

            // Another root at the target replaces the vote. An index that is
            // not the target and not newer is stale.
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 2, ROOT_B, &Report::default())
                .unwrap();
            assert_eq!(c.vote_root.read(&key).unwrap(), ROOT_B);
            assert!(c
                .record_submission(FIXTURE_VALIDATOR, LOCAL, 1, ROOT_B, &Report::default())
                .is_err());

            // A newer index at the target is the vote and the latest index.
            c.target_index.write(&LOCAL, 9).unwrap();
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 9, ROOT_A, &Report::default())
                .unwrap();
            assert_eq!(c.submitted_index.read(&key).unwrap(), 9);
            assert_eq!(c.vote_index.read(&key).unwrap(), 9);
            assert_eq!(c.vote_root.read(&key).unwrap(), ROOT_A);
        });
    }

    /// Four validators. The target is the third-highest latest index, so one
    /// inflated submission cannot move it. A validator is on time only when
    /// its root at the target equals the root of the quorum.
    #[test]
    fn target_is_quorum_based_and_only_the_anchor_root_is_on_time() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let c = HyperlaneControllerContract::new(storage);
            // A submission of the block before the verdict counts.
            let old = 999;
            write_submission(&c, validator_domain_key(FIXTURE_VALIDATOR, LOCAL), 500, old).unwrap();
            write_submission(&c, validator_domain_key(v(2), LOCAL), 498, old).unwrap();
            write_submission(&c, validator_domain_key(v(3), LOCAL), 120, old).unwrap();
            write_submission(&c, validator_domain_key(v(4), LOCAL), 999_999, old).unwrap();
            // SEPOLIA: two submissions are fewer than the threshold.
            for addr in [FIXTURE_VALIDATOR, v(2)] {
                write_submission(&c, validator_domain_key(addr, SEPOLIA), 10, old).unwrap();
            }
        });
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            // The first verdict has no target: no miss. It sets the target.
            assert!(c.check_liveness().unwrap().is_empty());
            for addr in four() {
                assert_eq!(c.miss_count.read(&addr).unwrap(), 0);
            }
            assert_eq!(c.target_index.read(&LOCAL).unwrap(), 498);
            assert_eq!(c.target_index.read(&SEPOLIA).unwrap(), 0);

            // Three validators sign ROOT_A at the target. v(3) signs ROOT_B.
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                write_vote(&c, validator_domain_key(addr, LOCAL), 498, ROOT_A).unwrap();
            }
            write_vote(&c, validator_domain_key(v(3), LOCAL), 498, ROOT_B).unwrap();
            assert!(c.check_liveness().unwrap().is_empty());
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 1);
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                assert_eq!(c.miss_count.read(&addr).unwrap(), 0);
            }

            // v(3) replaces its vote. The vote of v(4) is for another index:
            // its inflated latest index does not help.
            write_vote(&c, validator_domain_key(v(3), LOCAL), 498, ROOT_A).unwrap();
            write_vote(&c, validator_domain_key(v(4), LOCAL), 999_999, ROOT_A).unwrap();
            assert!(c.check_liveness().unwrap().is_empty());
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 0);
            assert_eq!(c.miss_count.read(&v(4)).unwrap(), 1);
            // The target never decreases and did not move.
            assert_eq!(c.target_index.read(&LOCAL).unwrap(), 498);
        });
    }

    #[test]
    fn newcomer_is_stamped_and_evaluated_from_the_next_boundary() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let c = HyperlaneControllerContract::new(storage);
            for domain in [LOCAL, SEPOLIA] {
                c.target_index.write(&domain, 50).unwrap();
                for addr in [FIXTURE_VALIDATOR, v(2), v(3)] {
                    let key = validator_domain_key(addr, domain);
                    write_submission(&c, key, 50, 100).unwrap();
                    write_vote(&c, key, 50, ROOT_A).unwrap();
                }
            }
        });
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            c.check_liveness().unwrap();
            assert_eq!(c.miss_count.read(&v(4)).unwrap(), 0);
            assert_eq!(
                c.submitted_block
                    .read(&validator_domain_key(v(4), LOCAL))
                    .unwrap(),
                1_000
            );
        });
        p.set_block_number(2_200);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            c.check_liveness().unwrap();
            assert_eq!(c.miss_count.read(&v(4)).unwrap(), 1);
        });
    }

    #[test]
    fn no_target_and_no_quorum_root_produce_no_misses() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let c = HyperlaneControllerContract::new(storage);
            write_submission(&c, validator_domain_key(FIXTURE_VALIDATOR, LOCAL), 500, 100).unwrap();
            write_submission(&c, validator_domain_key(v(2), LOCAL), 500, 100).unwrap();
            write_submission(&c, validator_domain_key(v(3), LOCAL), 1, 100).unwrap();
            write_submission(&c, validator_domain_key(v(4), LOCAL), 1, 100).unwrap();
            for addr in four() {
                write_submission(&c, validator_domain_key(addr, SEPOLIA), 0, 100).unwrap();
            }
        });
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            // LOCAL: the third-highest index is 1. SEPOLIA never moved, so it
            // has no target.
            assert!(c.check_liveness().unwrap().is_empty());
            assert_eq!(c.target_index.read(&LOCAL).unwrap(), 1);
            assert_eq!(c.target_index.read(&SEPOLIA).unwrap(), 0);

            // Two roots with two votes each: no root has three votes, so
            // there is no anchor and no verdict.
            for (addr, root) in [
                (FIXTURE_VALIDATOR, ROOT_A),
                (v(2), ROOT_A),
                (v(3), ROOT_B),
                (v(4), ROOT_B),
            ] {
                write_vote(&c, validator_domain_key(addr, LOCAL), 1, root).unwrap();
            }
            assert!(c.check_liveness().unwrap().is_empty());
            for addr in four() {
                assert_eq!(c.miss_count.read(&addr).unwrap(), 0);
            }
        });
    }

    #[test]
    fn consecutive_misses_jail_and_sync_drops_the_validator() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let c = HyperlaneControllerContract::new(storage);
            c.target_index.write(&LOCAL, 500).unwrap();
            c.target_index.write(&SEPOLIA, 5).unwrap();
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                write_submission(&c, validator_domain_key(addr, LOCAL), 500, 100).unwrap();
                write_vote(&c, validator_domain_key(addr, LOCAL), 500, ROOT_A).unwrap();
            }
            // v(3) never signs the LOCAL target.
            write_submission(&c, validator_domain_key(v(3), LOCAL), 7, 100).unwrap();
            for addr in four() {
                write_submission(&c, validator_domain_key(addr, SEPOLIA), 5, 100).unwrap();
                write_vote(&c, validator_domain_key(addr, SEPOLIA), 5, ROOT_B).unwrap();
            }
        });
        let mut jailed = Vec::new();
        for boundary in 1..=MAX_MISSES {
            p.set_block_number(1_000 * u64::from(boundary));
            StorageHandle::enter(&mut p, |storage| {
                let mut c = HyperlaneControllerContract::new(storage);
                jailed = c.check_liveness().unwrap();
            });
        }
        assert_eq!(jailed, vec![v(3)]);
        // The third miss sets the count to 3, the jail sets it back to 0.
        let counts: Vec<(Address, u32)> = p
            .get_events(HYPERLANE_CONTROLLER_ADDRESS)
            .iter()
            .filter_map(|log| IHyperlaneController::LivenessMissCountSet::decode_log_data(log).ok())
            .map(|set| (set.validator, set.misses))
            .collect();
        assert_eq!(counts[counts.len() - 2..], [(v(3), MAX_MISSES), (v(3), 0)]);
        StorageHandle::enter(&mut p, |storage| {
            let vs = ValidatorSet::new(storage.clone());
            assert!(!vs.validator_lifecycle(v(3)).unwrap().is_active_status());
            let active: Vec<Address> = vs
                .get_active_validators()
                .unwrap()
                .into_iter()
                .map(|r| r.validator_address)
                .collect();
            assert_eq!(active.len(), 3);
            assert!(!active.contains(&v(3)));
            let c = HyperlaneControllerContract::new(storage);
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 0);
        });
    }

    #[test]
    fn liveness_jail_waits_for_the_epoch_boundary_to_rotate() {
        use outbe_primitives::block::{BlockContext, BlockRuntimeContext, ProtocolModule};

        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let c = HyperlaneControllerContract::new(storage);
            c.target_index.write(&LOCAL, 500).unwrap();
            c.target_index.write(&SEPOLIA, 5).unwrap();
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                write_submission(&c, validator_domain_key(addr, LOCAL), 500, 100).unwrap();
                write_vote(&c, validator_domain_key(addr, LOCAL), 500, ROOT_A).unwrap();
            }
            // v(3) never signs the LOCAL target.
            write_submission(&c, validator_domain_key(v(3), LOCAL), 7, 100).unwrap();
            for addr in four() {
                write_submission(&c, validator_domain_key(addr, SEPOLIA), 5, 100).unwrap();
                write_vote(&c, validator_domain_key(addr, SEPOLIA), 5, ROOT_B).unwrap();
            }
        });
        let start = p.sub_call_inputs().len();
        for epoch in 1..=u64::from(MAX_MISSES) {
            let block = 300 * epoch;
            p.set_block_number(block);
            StorageHandle::enter(&mut p, |storage| {
                // A block that is not the first block of an epoch: no verdict.
                let c = HyperlaneControllerContract::new(storage.clone());
                let round = c.current_round().unwrap();
                <crate::HyperlaneModule as ProtocolModule>::begin_block(&module_ctx(
                    block,
                    storage.clone(),
                ))
                .unwrap();
                assert_eq!(c.current_round().unwrap(), round);
                start_epoch(storage.clone(), block);
                let ctx = BlockRuntimeContext::new(
                    BlockContext {
                        block_gas_limit: 0,
                        user_gas_used: 0,
                        block_number: block,
                        timestamp: 1_700_000_000,
                        chain_id: CHAIN_ID,
                        genesis_hash: B256::ZERO,
                        genesis_timestamp: 1_700_000_000,
                        proposer: Address::ZERO,
                        validators: Vec::new(),
                    },
                    storage,
                );
                <crate::HyperlaneModule as ProtocolModule>::begin_block(&ctx).unwrap();
            });
        }
        StorageHandle::enter(&mut p, |storage| {
            let vs = ValidatorSet::new(storage);
            assert!(!vs.validator_lifecycle(v(3)).unwrap().is_active_status());
        });
        // No sync() call and no ISM call: the boundary step rotates.
        assert!(p.sub_call_inputs()[start..].iter().all(|input| {
            input.target != CROSSCHAIN_BRIDGE_ADDRESS
                && !input
                    .calldata
                    .starts_with(&IHyperlaneController::syncCall::SELECTOR)
        }));
    }

    /// Four validators, quorum 3. Every validator has the anchor root on
    /// LOCAL, so only the reports can give a miss.
    fn voted_at_the_target(c: &HyperlaneControllerContract<'_>) {
        c.target_index.write(&LOCAL, 500).unwrap();
        for addr in four() {
            let key = validator_domain_key(addr, LOCAL);
            write_submission(c, key, 500, 100).unwrap();
            write_vote(c, key, 500, ROOT_A).unwrap();
            write_submission(c, validator_domain_key(addr, SEPOLIA), 5, 100).unwrap();
        }
    }

    fn miss_events(p: &HashMapStorageProvider) -> Vec<(Address, u8)> {
        p.get_events(HYPERLANE_CONTROLLER_ADDRESS)
            .iter()
            .filter_map(|log| IHyperlaneController::LivenessMissCountSet::decode_log_data(log).ok())
            .filter(|set| set.misses != 0)
            .map(|miss| (miss.validator, miss.reasons))
            .collect()
    }

    #[test]
    fn a_quorum_of_complaints_is_a_miss_and_a_silent_reporter_gets_one_too() {
        use crate::miss_reason::{NOT_DELIVERED, NOT_SERVING, NO_COMPLAINT};

        let mut p = liveness_provider();
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let mut c = HyperlaneControllerContract::new(storage);
            voted_at_the_target(&c);
            // v(3) does not serve: the three others name it. v(4) did not
            // deliver: only two validators name it, this is no quorum.
            let full = Report {
                latest_index: 0,
                not_serving: &[v(3)],
                not_delivered: &[v(4)],
            };
            let serving_only = Report {
                latest_index: 0,
                not_serving: &[v(3)],
                not_delivered: &[],
            };
            c.record_submission(FIXTURE_VALIDATOR, LOCAL, 500, ROOT_B, &full)
                .unwrap();
            c.record_submission(v(2), LOCAL, 500, ROOT_B, &full)
                .unwrap();
            c.record_submission(v(4), LOCAL, 500, ROOT_B, &serving_only)
                .unwrap();
            // Its own report is empty: v(3) did not name itself.
            c.record_submission(v(3), LOCAL, 500, ROOT_B, &Report::default())
                .unwrap();
            assert!(c.check_liveness().unwrap().is_empty());
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 1);
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                assert_eq!(c.miss_count.read(&addr).unwrap(), 0, "{addr}");
            }
        });
        // The accused validator gets one miss with one reason: it is not a
        // silent reporter about itself.
        assert_eq!(miss_events(&p), [(v(3), NOT_SERVING)]);

        // Round 2: a quorum names v(4) in notDelivered. v(3) gave a report
        // and did not name it: no miss, because honest agents can get
        // different results in the delivery check.
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            let delivered = Report {
                latest_index: 0,
                not_serving: &[],
                not_delivered: &[v(4)],
            };
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                c.record_submission(addr, LOCAL, 500, ROOT_A, &delivered)
                    .unwrap();
            }
            c.record_submission(v(3), LOCAL, 500, ROOT_A, &Report::default())
                .unwrap();
            c.check_liveness().unwrap();
            assert_eq!(c.miss_count.read(&v(4)).unwrap(), 1);
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 0);
        });
        assert_eq!(miss_events(&p)[1..], [(v(4), NOT_DELIVERED)]);

        // Round 3: a quorum names v(4) in notServing. v(3) gave a report and
        // did not name it: v(3) did not do the check.
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            let serving = Report {
                latest_index: 0,
                not_serving: &[v(4)],
                not_delivered: &[],
            };
            for addr in [FIXTURE_VALIDATOR, v(2), v(4)] {
                c.record_submission(addr, LOCAL, 500, ROOT_B, &serving)
                    .unwrap();
            }
            c.record_submission(v(3), LOCAL, 500, ROOT_B, &Report::default())
                .unwrap();
            c.check_liveness().unwrap();
            assert_eq!(c.miss_count.read(&v(4)).unwrap(), 2);
            assert_eq!(c.miss_count.read(&v(3)).unwrap(), 1);
        });
        assert_eq!(
            miss_events(&p)[2..],
            [(v(3), NO_COMPLAINT), (v(4), NOT_SERVING)]
        );
    }

    #[test]
    fn a_validator_that_was_not_active_gets_no_miss_for_the_time_before() {
        use crate::miss_reason::{NOT_DELIVERED, NOT_SERVING};
        use outbe_validatorset::{write_committee_snapshot, CommitteeEntry, CommitteeSnapshot};

        let mut p = liveness_provider();
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let mut c = HyperlaneControllerContract::new(storage.clone());
            voted_at_the_target(&c);
            // In each round a quorum names v(4) in both lists.
            let both = Report {
                latest_index: 0,
                not_serving: &[v(4)],
                not_delivered: &[v(4)],
            };
            // v(4) is not in the committee of epoch 2, for example it was in jail.
            let committee = |epoch: u64| CommitteeSnapshot {
                committee: four()
                    .into_iter()
                    .filter(|addr| *addr != v(4) || epoch != 2)
                    .map(|address| CommitteeEntry {
                        address,
                        consensus_pubkey: [address[0]; 48],
                    })
                    .collect(),
                vrf_material_version: 1,
                vrf_group_public_key_bytes: Vec::new(),
                vrf_public_polynomial_hash: B256::ZERO,
            };
            // The first block of `epoch`: the boundary step, then the verdict.
            let mut verdict = |epoch: u64, root, misses: u32| {
                start_epoch(storage.clone(), 1_000 * epoch);
                write_committee_snapshot(storage.clone(), epoch, &committee(epoch)).unwrap();
                for addr in four() {
                    c.record_submission(addr, LOCAL, 500, root, &both).unwrap();
                }
                c.check_liveness().unwrap();
                assert_eq!(c.miss_count.read(&v(4)).unwrap(), misses, "epoch {epoch}");
            };
            // No committee of epoch 0: the verdict of epoch 1 excuses nobody.
            verdict(1, ROOT_B, 1);
            verdict(2, ROOT_A, 2);
            // The jail is not a part of this test: the count starts again.
            let reset = HyperlaneControllerContract::new(storage.clone());
            reset.miss_count.write(&v(4), 0).unwrap();
            // v(4) was not in the committee of epoch 2: no miss.
            verdict(3, ROOT_B, 0);
            // It was not in the committee of epoch 2: no miss for the delivery.
            verdict(4, ROOT_A, 1);
            verdict(5, ROOT_B, 2);
        });
        let both = NOT_SERVING | NOT_DELIVERED;
        assert_eq!(
            miss_events(&p),
            [
                (v(4), both),
                (v(4), both),
                (v(4), NOT_SERVING),
                (v(4), both)
            ]
        );
    }

    #[test]
    fn the_delivery_index_is_in_the_indexes_that_the_target_moved_over() {
        let mut p = liveness_provider();
        p.set_block_number(1_000);
        StorageHandle::enter(&mut p, |storage| {
            four_validators(storage.clone());
            let mut c = HyperlaneControllerContract::new(storage.clone());
            voted_at_the_target(&c);
            assert_eq!(c.delivery_index.read(&LOCAL).unwrap(), 0);
            // The quorum is at 600: the target moves from 500 to 600.
            for addr in [FIXTURE_VALIDATOR, v(2), v(3)] {
                write_submission(&c, validator_domain_key(addr, LOCAL), 600, 100).unwrap();
            }
            c.check_liveness().unwrap();
            assert_eq!(c.target_index.read(&LOCAL).unwrap(), 600);
            let delivery = c.delivery_index.read(&LOCAL).unwrap();
            assert!((501..=600).contains(&delivery), "{delivery}");
            let view: Bytes = IHyperlaneController::deliveryIndexCall { domain: LOCAL }
                .abi_encode()
                .into();
            let ret = dispatch(storage, &view, stranger(), U256::ZERO).unwrap();
            assert_eq!(
                IHyperlaneController::deliveryIndexCall::abi_decode_returns(&ret).unwrap(),
                delivery
            );
            // The target does not move in the next round: no delivery check.
            c.check_liveness().unwrap();
            assert_eq!(c.target_index.read(&LOCAL).unwrap(), 600);
            assert_eq!(c.delivery_index.read(&LOCAL).unwrap(), 0);
        });
    }

    #[test]
    fn removing_a_domain_clears_its_liveness_state() {
        let mut p = liveness_provider();
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            let key = validator_domain_key(FIXTURE_VALIDATOR, SEPOLIA);
            c.target_index.write(&SEPOLIA, 5).unwrap();
            write_submission(&c, key, 5, 100).unwrap();
            write_vote(&c, key, 5, ROOT_A).unwrap();
            c.remove_domain(SEPOLIA).unwrap();
            assert_eq!(c.target_index.read(&SEPOLIA).unwrap(), 0);
            assert_eq!(c.submitted_index.read(&key).unwrap(), 0);
            assert_eq!(c.submitted_block.read(&key).unwrap(), 0);
            assert_eq!(c.vote_index.read(&key).unwrap(), 0);
            assert_eq!(c.vote_root.read(&key).unwrap(), B256::ZERO);
        });
    }

    #[test]
    fn hyperlane_module_begin_block_runs_liveness_window() {
        use outbe_primitives::block::{BlockContext, BlockRuntimeContext, ProtocolModule};
        const EPOCH_START: u64 = 300;

        let mut provider = liveness_provider();
        provider.set_block_number(EPOCH_START);
        StorageHandle::enter(&mut provider, |storage| start_epoch(storage, EPOCH_START));
        provider.fail_mutation_at(0);
        let err = StorageHandle::enter(&mut provider, |storage| {
            let ctx = BlockRuntimeContext::new(
                BlockContext {
                    block_gas_limit: 0,
                    user_gas_used: 0,
                    block_number: EPOCH_START,
                    timestamp: 1_700_000_000,
                    chain_id: CHAIN_ID,
                    genesis_hash: alloy_primitives::B256::ZERO,
                    genesis_timestamp: 1_700_000_000,
                    proposer: alloy_primitives::Address::ZERO,
                    validators: Vec::new(),
                },
                storage,
            );
            <crate::HyperlaneModule as ProtocolModule>::begin_block(&ctx)
        })
        .expect_err("node-local storage failure in check_liveness must propagate");
        provider.clear_mutation_failure();
        assert!(
            err.is_node_local(),
            "expected node-local error, got: {err:?}"
        );

        StorageHandle::enter(&mut provider, |storage| {
            let ctx = BlockRuntimeContext::new(
                BlockContext {
                    block_gas_limit: 0,
                    user_gas_used: 0,
                    block_number: EPOCH_START,
                    timestamp: 1_700_000_000,
                    chain_id: CHAIN_ID,
                    genesis_hash: alloy_primitives::B256::ZERO,
                    genesis_timestamp: 1_700_000_000,
                    proposer: alloy_primitives::Address::ZERO,
                    validators: Vec::new(),
                },
                storage,
            );
            <crate::HyperlaneModule as ProtocolModule>::begin_block(&ctx).unwrap();
        });
    }
}

mod vote_target {
    use super::*;
    use crate::sol_ext::IHyperlaneRouter;
    use crate::HyperlaneVoteTarget;
    use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
    use outbe_system_common::vote_target::{TargetExecutionOutcome, VoteTarget, VoteTargetContext};

    const APPROVED_AT: u64 = 30;
    const DELAY: u64 = 100;
    const UNLOCK: u64 = APPROVED_AT + DELAY;
    const ARBITRUM: u32 = 42_161;

    fn context() -> VoteTargetContext {
        VoteTargetContext {
            proposer: v(1),
            attached_value: U256::ZERO,
            block_number: APPROVED_AT,
            chain_id: CHAIN_ID,
        }
    }

    fn add_arbitrum() -> String {
        format!(
            r#"{{"operation":"addHyperlaneChain","executionDelayBlocks":{DELAY},"chainId":{ARBITRUM},"icaRouter":"{:#x}","ism":"{:#x}","hook":"{:#x}","validatorAnnounce":"{:#x}","relay":"{:#x}"}}"#,
            v(0xe1),
            v(0xd1),
            hook(9),
            announce(9),
            relay(9)
        )
    }

    fn remove(chain_id: u32) -> String {
        format!(
            r#"{{"operation":"removeHyperlaneChain","executionDelayBlocks":{DELAY},"chainId":{chain_id}}}"#
        )
    }

    fn approve(p: &mut HashMapStorageProvider, payload: &str) {
        StorageHandle::enter(p, |storage| {
            let ctx = BlockRuntimeContext::new(
                BlockContext {
                    block_gas_limit: 0,
                    user_gas_used: 0,
                    block_number: APPROVED_AT,
                    timestamp: 1_700_000_000,
                    chain_id: CHAIN_ID,
                    genesis_hash: alloy_primitives::B256::ZERO,
                    genesis_timestamp: 1_700_000_000,
                    proposer: alloy_primitives::Address::ZERO,
                    validators: Vec::new(),
                },
                storage,
            );
            assert_eq!(
                HyperlaneVoteTarget
                    .handle_approved(&ctx, U256::ONE, payload.as_bytes(), context())
                    .unwrap(),
                TargetExecutionOutcome::Applied
            );
        });
        p.set_block_number(UNLOCK);
    }

    fn apply(p: &mut HashMapStorageProvider, payload: &str) -> Result<Bytes, PrecompileError> {
        let call = IHyperlaneController::applyApprovedCall {
            proposalId: U256::ONE,
            payload: payload.as_bytes().to_vec().into(),
        };
        StorageHandle::enter(p, |storage| {
            dispatch(storage, &call.abi_encode(), stranger(), U256::ZERO)
        })
    }

    #[test]
    fn validate_accepts_both_actions_and_rejects_bad_fields() {
        for payload in [add_arbitrum(), remove(ARBITRUM)] {
            HyperlaneVoteTarget
                .validate(payload.as_bytes(), context())
                .unwrap_or_else(|e| panic!("{payload}: {e:?}"));
        }
        let zero = format!("{:#x}", Address::ZERO);
        for payload in [
            "{}".to_string(),
            remove(LOCAL),
            remove(0),
            add_arbitrum().replace(&format!("{:#x}", v(0xd1)), &zero),
            add_arbitrum().replace(&format!("{:#x}", announce(9)), &zero),
            add_arbitrum().replace(&format!(r#","validatorAnnounce":"{:#x}""#, announce(9)), ""),
            add_arbitrum().replace('}', r#","extra":1}"#),
            r#"{"operation":"setBridgePaused","chainId":97}"#.to_string(),
            remove(ARBITRUM).replace(&format!(r#""executionDelayBlocks":{DELAY},"#), ""),
            remove(ARBITRUM).replace(&format!(":{DELAY},"), ":49,"),
        ] {
            assert!(
                HyperlaneVoteTarget
                    .validate(payload.as_bytes(), context())
                    .is_err(),
                "{payload}"
            );
        }
    }

    #[test]
    fn add_hyperlane_chain_enrolls_the_ica_router_once_then_adds_the_domain() {
        let enrolled = |p: &mut HashMapStorageProvider, router: B256| {
            p.stub_sub_call_at_selector(
                ica_router(),
                IHyperlaneRouter::routersCall::SELECTOR,
                Bytes::from(router.abi_encode()),
            );
        };
        let enroll = Bytes::from(
            IHyperlaneRouter::enrollRemoteRouterCall {
                _domain: ARBITRUM,
                _router: v(0xe1).into_word(),
            }
            .abi_encode(),
        );

        // A new chain: enroll on Outbe, then accept the remote ISM through the ICA.
        let mut p = initialized_provider();
        enrolled(&mut p, B256::ZERO);
        approve(&mut p, &add_arbitrum());
        let start = p.sub_call_inputs().len();
        apply(&mut p, &add_arbitrum()).unwrap();
        let sent = owner_calls(&p, start);
        assert_eq!(sent[0], (None, ica_router(), enroll));
        assert_eq!(sent[1].0, Some(ARBITRUM));
        StorageHandle::enter(&mut p, |storage| {
            let c = HyperlaneControllerContract::new(storage);
            assert_eq!(c.ism_by_domain.read(&ARBITRUM).unwrap(), v(0xd1));
            assert_eq!(
                c.validator_announce_by_domain.read(&ARBITRUM).unwrap(),
                announce(9)
            );
        });

        // The deployer enrolled the same router: no second enrollment.
        let mut p = initialized_provider();
        enrolled(&mut p, v(0xe1).into_word());
        approve(&mut p, &add_arbitrum());
        let start = p.sub_call_inputs().len();
        apply(&mut p, &add_arbitrum()).unwrap();
        assert!(owner_calls(&p, start)
            .iter()
            .all(|(domain, _, _)| domain.is_some()));

        // Another router is enrolled: nothing applies.
        let mut p = initialized_provider();
        enrolled(&mut p, v(0xe2).into_word());
        approve(&mut p, &add_arbitrum());
        let err = apply(&mut p, &add_arbitrum()).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::RemoteRouterMismatch::SELECTOR
        );
    }

    #[test]
    fn apply_waits_for_the_delay_runs_once_rejects_another_payload_and_drops_an_expired_action() {
        let mut p = initialized_provider();
        approve(&mut p, &remove(SEPOLIA));
        p.set_block_number(UNLOCK - 1);
        let err = apply(&mut p, &remove(SEPOLIA)).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::ApprovedActionLocked::SELECTOR
        );
        p.set_block_number(UNLOCK);
        let err = apply(&mut p, &remove(BSC)).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::ApprovedPayloadMismatch::SELECTOR
        );
        apply(&mut p, &remove(SEPOLIA)).unwrap();
        let err = apply(&mut p, &remove(SEPOLIA)).unwrap_err();
        assert_eq!(
            revert_selector(err),
            IHyperlaneController::UnknownApprovedAction::SELECTOR
        );

        let mut p = initialized_provider();
        approve(&mut p, &remove(BSC));
        p.set_block_number(
            UNLOCK + outbe_chain_constants::get_governance_voting_window_blocks() + 1,
        );
        apply(&mut p, &remove(BSC)).unwrap();
        StorageHandle::enter(&mut p, |storage| {
            let c = HyperlaneControllerContract::new(storage);
            assert_eq!(c.ism_by_domain.read(&BSC).unwrap(), bsc_ism());
        });
    }

    #[test]
    fn set_gas_config_makes_the_controller_the_gas_oracle_of_the_domain() {
        use crate::sol_ext::IInterchainGasPaymaster::{
            setDestinationGasConfigsCall, DomainGasConfig, GasParam,
        };
        let payload = format!(
            r#"{{"operation":"setGasConfig","executionDelayBlocks":{DELAY},"igp":"{:#x}","chainId":{ARBITRUM},"gasOverhead":200000}}"#,
            v(0x16)
        );
        let mut p = initialized_provider();
        approve(&mut p, &payload);
        let start = p.sub_call_inputs().len();
        apply(&mut p, &payload).unwrap();

        let expected = setDestinationGasConfigsCall {
            _configs: vec![GasParam {
                remoteDomain: ARBITRUM,
                config: DomainGasConfig {
                    gasOracle: HYPERLANE_CONTROLLER_ADDRESS,
                    gasOverhead: alloy_primitives::aliases::U96::from(200_000u64),
                },
            }],
        };
        assert_eq!(
            owner_calls(&p, start),
            vec![(None, v(0x16), Bytes::from(expected.abi_encode()))]
        );
    }

    #[test]
    fn set_outbe_gas_data_sends_the_outbe_gas_price_to_the_remote_gas_oracle() {
        use crate::sol_ext::IStorageGasOracle::{setRemoteGasDataConfigsCall, RemoteGasDataConfig};
        let payload = format!(
            r#"{{"operation":"setOutbeGasData","executionDelayBlocks":{DELAY},"chainId":{ARBITRUM},"gasOracle":"{:#x}","gasPrice":"8"}}"#,
            v(0x17)
        );
        let mut p = initialized_provider();
        approve(&mut p, &payload);
        let start = p.sub_call_inputs().len();
        apply(&mut p, &payload).unwrap();

        let expected = setRemoteGasDataConfigsCall {
            _configs: vec![RemoteGasDataConfig {
                remoteDomain: LOCAL,
                tokenExchangeRate: crate::TOKEN_EXCHANGE_RATE_SCALE,
                gasPrice: 8,
            }],
        };
        assert_eq!(
            owner_calls(&p, start),
            vec![(Some(ARBITRUM), v(0x17), Bytes::from(expected.abi_encode()))]
        );
    }

    #[test]
    fn vote_step_calls_apply_approved_once_the_delay_ends() {
        let payload = remove(ARBITRUM);
        let mut p = initialized_provider();
        p.enable_sub_call_stub();
        approve(&mut p, &payload);
        StorageHandle::enter(&mut p, |storage| {
            outbe_system_common::vote_target::vote_proposals(storage)
                .create(&outbe_system_common::vote_target::ProposalRecord {
                    id: U256::ONE,
                    proposer: v(1),
                    target_module: HYPERLANE_CONTROLLER_ADDRESS,
                    payload: payload.clone(),
                    created_height: 0,
                    voting_deadline_height: 0,
                    status: outbe_system_common::vote_target::ProposalStatus::Approved.to_u8(),
                })
                .unwrap();
        });
        let run = |p: &mut HashMapStorageProvider, block| {
            StorageHandle::enter(p, |storage| {
                crate::apply_due_approved_actions(&storage, block).unwrap()
            })
        };
        let start = p.sub_call_inputs().len();
        run(&mut p, UNLOCK - 1);
        assert_eq!(p.sub_call_inputs().len(), start);
        run(&mut p, UNLOCK);
        let calls = &p.sub_call_inputs()[start..];
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].target, HYPERLANE_CONTROLLER_ADDRESS);
        let expected = IHyperlaneController::applyApprovedCall {
            proposalId: U256::ONE,
            payload: payload.as_bytes().to_vec().into(),
        }
        .abi_encode();
        assert_eq!(calls[0].calldata.to_vec(), expected);
        StorageHandle::enter(&mut p, |storage| {
            let c = HyperlaneControllerContract::new(storage);
            assert_eq!(c.queued_approved_actions.len().unwrap(), 0);
        });
    }

    #[test]
    fn set_gas_markup_writes_the_markup() {
        let payload = format!(
            r#"{{"operation":"setGasMarkup","executionDelayBlocks":{DELAY},"markupBps":5000}}"#
        );
        let mut p = initialized_provider();
        p.clear_events(HYPERLANE_CONTROLLER_ADDRESS);
        approve(&mut p, &payload);
        let created = IHyperlaneController::HyperlaneActionCreated::decode_log_data(
            p.get_events(HYPERLANE_CONTROLLER_ADDRESS).last().unwrap(),
        )
        .unwrap();
        assert_eq!((created.proposalId, created.kind), (U256::ONE, 4));
        apply(&mut p, &payload).unwrap();
        StorageHandle::enter(&mut p, |storage| {
            let c = HyperlaneControllerContract::new(storage);
            assert_eq!(c.gas_markup_bps.read().unwrap(), 5_000);
        });
        let markup = p
            .get_events(HYPERLANE_CONTROLLER_ADDRESS)
            .iter()
            .find_map(|log| IHyperlaneController::GasMarkupSet::decode_log_data(log).ok())
            .unwrap();
        assert_eq!(markup.markupBps, 5_000);
    }

    #[test]
    fn a_chain_gets_its_relay_when_it_is_added_and_loses_it_when_removed() {
        let mut p = initialized_provider();
        let relay_of = |p: &mut HashMapStorageProvider, domain: u32| {
            StorageHandle::enter(p, |storage| {
                HyperlaneControllerContract::new(storage)
                    .relay_by_domain
                    .read(&domain)
                    .unwrap()
            })
        };
        // `initialize` writes the relay of each domain, also of Outbe.
        assert_eq!(relay_of(&mut p, LOCAL), relay(1));
        assert_eq!(relay_of(&mut p, SEPOLIA), relay(2));
        let set: Vec<(u32, Address)> = p
            .get_events(HYPERLANE_CONTROLLER_ADDRESS)
            .iter()
            .filter_map(|log| IHyperlaneController::HyperlaneRelaySet::decode_log_data(log).ok())
            .map(|event| (event.chainId, event.relay))
            .collect();
        assert_eq!(
            set,
            [(LOCAL, relay(1)), (SEPOLIA, relay(2)), (BSC, relay(3))]
        );

        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            c.add_domain(
                ARBITRUM,
                contracts(v(5), hook(5), announce(5)),
                Address::ZERO,
            )
            .unwrap();
        });
        assert_eq!(relay_of(&mut p, ARBITRUM), relay(9));
        // A chain without a relay is not added.
        StorageHandle::enter(&mut p, |storage| {
            let mut c = HyperlaneControllerContract::new(storage);
            let no_relay = DomainContracts {
                relay: Address::ZERO,
                ..contracts(v(6), hook(6), announce(6))
            };
            assert!(c.add_domain(1, no_relay, Address::ZERO).is_err());
            c.remove_domain(ARBITRUM).unwrap();
        });
        assert_eq!(relay_of(&mut p, ARBITRUM), Address::ZERO);
    }
}

mod gas_oracle {
    use super::*;
    use outbe_oracle::schema::OracleContract;

    fn quote(p: &mut HashMapStorageProvider, domain: u32) -> Result<Bytes, PrecompileError> {
        let call = IHyperlaneController::getExchangeRateAndGasPriceCall {
            destinationDomain: domain,
        };
        StorageHandle::enter(p, |storage| {
            dispatch(storage, &call.abi_encode(), stranger(), U256::ZERO)
        })
    }

    #[test]
    fn the_quote_is_one_to_one_and_the_oracle_price_plus_the_default_markup() {
        let mut p = initialized_provider();
        StorageHandle::enter(&mut p, |storage| {
            let oracle = OracleContract::new(storage);
            oracle.gas_price.write(&BSC, U256::from(1_000)).unwrap();
        });

        let ret = IHyperlaneController::getExchangeRateAndGasPriceCall::abi_decode_returns(
            &quote(&mut p, BSC).unwrap(),
        )
        .unwrap();
        assert_eq!(ret.tokenExchangeRate, crate::TOKEN_EXCHANGE_RATE_SCALE);
        assert_eq!(ret.gasPrice, 2_000);
    }

    #[test]
    fn a_domain_without_an_oracle_gas_price_reverts() {
        let mut p = initialized_provider();
        assert_eq!(
            revert_selector(quote(&mut p, BSC).unwrap_err()),
            IHyperlaneController::NoGasPrice::SELECTOR
        );
    }
}
