//! The ISMs and the domain table: reads of the ISMs, the validator rotation,
//! and adding or removing a chain. Every write to an ISM or the ICA router is
//! an owner call through the CrosschainBridge precompile (`runtime::call_local`,
//! `runtime::call_remote`).
//!
//! `sync` calls `set_validators_and_threshold` at the epoch boundary only. The
//! vote actions in `crosschainbridge` call `enroll_ica_router`, `add_domain` and
//! `remove_domain`.

use alloy_primitives::{Address, Bytes, B256};
use alloy_sol_types::SolCall;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;

use crate::errors::HyperlaneControllerError;
use crate::precompile::IHyperlaneController;
use crate::runtime::{call, call_local, call_remote, validate_validators};
use crate::schema::HyperlaneControllerContract;
use crate::sol_ext::{IHyperlaneRouter, IInterchainAccountRouter, IStorageMultisigIsm};

/// The contracts of one domain that the controller stores.
#[derive(Clone, Copy, Debug)]
pub struct DomainContracts {
    /// The multisig ISM that the controller owns.
    pub ism: Address,
    /// The MerkleTreeHook whose checkpoints the validators sign.
    pub hook: Address,
    pub validator_announce: Address,
    /// The HyperlaneRelay that takes the deliveries to the domain.
    pub relay: Address,
}

impl HyperlaneControllerContract<'_> {
    /// Enrolls the ICA router of `domain` on the Outbe ICA router, so that a
    /// remote call can reach that chain. The router keeps the first
    /// enrollment forever, so the same router is a no-op and another router
    /// reverts.
    pub fn enroll_ica_router(&self, domain: u32, router: Address) -> Result<()> {
        let ica_router = self.ica_router.read()?;
        let enrolled = self.enrolled_ica_router(domain)?;
        if enrolled == router.into_word() {
            return Ok(());
        }
        if enrolled != B256::ZERO {
            return Err(HyperlaneControllerError::RemoteRouterMismatch { domain, enrolled }.into());
        }
        let data = IHyperlaneRouter::enrollRemoteRouterCall {
            _domain: domain,
            _router: router.into_word(),
        }
        .abi_encode();
        call_local(&self.storage, call(ica_router, data))
    }

    /// The ICA router of `domain` that the Outbe ICA router enrolled. Zero
    /// means none.
    pub(crate) fn enrolled_ica_router(&self, domain: u32) -> Result<B256> {
        let ret = self.storage.staticcall(
            self.ica_router.read()?,
            IHyperlaneRouter::routersCall { _domain: domain }
                .abi_encode()
                .into(),
        )?;
        IHyperlaneRouter::routersCall::abi_decode_returns(&ret).map_err(|_| {
            HyperlaneControllerError::UndecodableReturn("InterchainAccountRouter routers").into()
        })
    }

    /// Address that executes default-salt calls from an EVM owner on an enrolled domain.
    pub fn local_ica_for(&self, domain: u32, owner: Address) -> Result<Address> {
        let local = self.ica_router.read()?;
        if local.is_zero() {
            return Err(HyperlaneControllerError::NotInitialized.into());
        }
        let enrolled = self.enrolled_ica_router(domain)?;
        let router = Address::from_word(enrolled);
        if router.is_zero() || router.into_word() != enrolled {
            return Err(HyperlaneControllerError::UnknownDomain { domain }.into());
        }
        let input = IInterchainAccountRouter::getLocalInterchainAccountCall {
            origin: domain,
            owner,
            router,
            ism: Address::ZERO,
        };
        let ret = self.storage.staticcall(local, input.abi_encode().into())?;
        IInterchainAccountRouter::getLocalInterchainAccountCall::abi_decode_returns(&ret).map_err(
            |_| HyperlaneControllerError::UndecodableReturn("getLocalInterchainAccount").into(),
        )
    }

    /// Current set as stored by the local ISM (the source of truth).
    pub(crate) fn current_validators(&self) -> Result<(Vec<Address>, u8)> {
        let local_ism = self.local_ism()?;
        let ret = self.storage.staticcall(
            local_ism,
            IStorageMultisigIsm::validatorsAndThresholdCall {
                _message: Bytes::new(),
            }
            .abi_encode()
            .into(),
        )?;
        let decoded = IStorageMultisigIsm::validatorsAndThresholdCall::abi_decode_returns(&ret)
            .map_err(|_| HyperlaneControllerError::UndecodableReturn("validatorsAndThreshold"))?;
        Ok((decoded._0, decoded._1))
    }

    pub(crate) fn local_ism(&self) -> Result<Address> {
        self.require_initialized()?;
        let local = self.local_domain()?;
        let ism = self.ism_by_domain.read(&local)?;
        if ism == Address::ZERO {
            return Err(HyperlaneControllerError::LocalDomainMissing { domain: local }.into());
        }
        Ok(ism)
    }

    /// Full rotation: `setValidatorsAndThreshold` on every remote ISM through
    /// the Interchain Account, then on the local ISM. All calls run under one
    /// checkpoint. Any failure leaves every ISM untouched.
    pub fn set_validators_and_threshold(
        &mut self,
        validators: &[Address],
        threshold: u8,
    ) -> Result<()> {
        validate_validators(validators, threshold)?;
        let local = self.local_domain()?;
        let local_ism = self.local_ism()?;
        let data: Bytes = IStorageMultisigIsm::setValidatorsAndThresholdCall {
            _validators: validators.to_vec(),
            _threshold: threshold,
        }
        .abi_encode()
        .into();

        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            for domain in self.domains.read_all()? {
                if domain != local {
                    let ism = self.ism_by_domain.read(&domain)?;
                    call_remote(&self.storage, domain, vec![call(ism, data.clone())])?;
                }
            }
            call_local(&self.storage, call(local_ism, data))
        })
    }

    /// Connects a remote chain (or replaces its ISM). One ICA message takes
    /// the ownership of its ISM and sets the validator set of the local ISM,
    /// so the new chain gets the same set as the other chains. The local
    /// domain is fixed at `initialize`.
    pub fn add_domain(
        &mut self,
        domain: u32,
        contracts: DomainContracts,
        ica_router: Address,
    ) -> Result<()> {
        let ism = contracts.ism;
        self.require_initialized()?;
        self.require_remote_domain(domain)?;
        let (validators, threshold) = self.current_validators()?;
        validate_validators(&validators, threshold)?;
        let set = IStorageMultisigIsm::setValidatorsAndThresholdCall {
            _validators: validators,
            _threshold: threshold,
        }
        .abi_encode();
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.write_domain(domain, contracts, ica_router)?;
            call_remote(
                &self.storage,
                domain,
                vec![
                    call(
                        ism,
                        IStorageMultisigIsm::acceptOwnershipCall {}.abi_encode(),
                    ),
                    call(ism, set),
                ],
            )
        })
    }

    /// Disconnects a remote chain from validator synchronisation.
    pub fn remove_domain(&mut self, domain: u32) -> Result<()> {
        self.require_initialized()?;
        self.require_remote_domain(domain)?;
        if self.ism_by_domain.read(&domain)? == Address::ZERO {
            return Err(HyperlaneControllerError::UnknownDomain { domain }.into());
        }
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.ism_by_domain.clear(&domain)?;
            self.hook_by_domain.clear(&domain)?;
            self.validator_announce_by_domain.clear(&domain)?;
            self.relay_by_domain.clear(&domain)?;
            self.clear_liveness(domain)?;
            let remaining: Vec<u32> = self
                .domains
                .read_all()?
                .into_iter()
                .filter(|entry| *entry != domain)
                .collect();
            self.domains.clear()?;
            for entry in remaining {
                self.domains.push(entry)?;
            }
            self.emit(IHyperlaneController::HyperlaneChainRemoved { chainId: domain })
        })
    }

    pub fn require_remote_domain(&self, domain: u32) -> Result<()> {
        if domain == 0 {
            return Err(HyperlaneControllerError::InvalidDomain.into());
        }
        if domain == self.local_domain()? {
            return Err(HyperlaneControllerError::LocalDomainNotAllowed { domain }.into());
        }
        Ok(())
    }

    /// Writes the contracts of `domain`. `ica_router` is the ICA router of
    /// that chain for the event, zero for Outbe. The controller does not
    /// store it: the Outbe ICA router holds the enrollment.
    pub(crate) fn write_domain(
        &mut self,
        domain: u32,
        contracts: DomainContracts,
        ica_router: Address,
    ) -> Result<()> {
        let DomainContracts {
            ism,
            hook,
            validator_announce,
            relay,
        } = contracts;
        if domain == 0 {
            return Err(HyperlaneControllerError::InvalidDomain.into());
        }
        if [ism, hook, validator_announce, relay].contains(&Address::ZERO) {
            return Err(HyperlaneControllerError::InvalidAddress.into());
        }
        if self.ism_by_domain.read(&domain)? == Address::ZERO {
            self.domains.push(domain)?;
        }
        self.ism_by_domain.write(&domain, ism)?;
        self.hook_by_domain.write(&domain, hook)?;
        self.validator_announce_by_domain
            .write(&domain, validator_announce)?;
        self.relay_by_domain.write(&domain, relay)?;
        self.emit(IHyperlaneController::HyperlaneChainAdded {
            chainId: domain,
            ism,
            hook,
            validatorAnnounce: validator_announce,
            icaRouter: ica_router,
        })?;
        self.emit(IHyperlaneController::HyperlaneRelaySet {
            chainId: domain,
            relay,
        })
    }
}

/// Accepts the pending ownership of a remote ISM from the Interchain Account:
/// a remote owner call of `ism.acceptOwnership()`.
pub(crate) fn accept_remote_ism(storage: &StorageHandle, domain: u32, ism: Address) -> Result<()> {
    call_remote(
        storage,
        domain,
        vec![call(
            ism,
            IStorageMultisigIsm::acceptOwnershipCall {}.abi_encode(),
        )],
    )
}
