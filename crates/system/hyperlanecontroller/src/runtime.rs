use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolCall;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::CROSSCHAIN_BRIDGE_ADDRESS;

use crate::domains::{accept_remote_ism, DomainContracts};
use crate::errors::HyperlaneControllerError;
use crate::precompile::IHyperlaneController;
use crate::schema::HyperlaneControllerContract;
use crate::sol_ext::{ICrosschainBridge, IOwnable, IStorageMultisigIsm};

/// Hyperlane's multisig threshold is a `uint8`.
const MAX_VALIDATORS: usize = u8::MAX as usize;

/// The one-shot `initialize` input: the ICA router and the
/// `domain -> (ISM, hook, ValidatorAnnounce)` table as parallel lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerBootstrap<'a> {
    /// Interchain Account router that the controller must already own.
    pub ica_router: Address,
    /// Domains of the table. The local domain must be one of them.
    pub domains: &'a [u32],
    /// ISM of each domain, in the order of `domains`.
    pub isms: &'a [Address],
    /// Post-dispatch hook of each domain, in the order of `domains`.
    pub hooks: &'a [Address],
    /// ValidatorAnnounce of each domain, in the order of `domains`.
    pub validator_announces: &'a [Address],
    /// HyperlaneRelay of each domain, in the order of `domains`.
    pub relays: &'a [Address],
}

impl ControllerBootstrap<'_> {
    /// Checks the table shape.
    fn check_shape(&self) -> Result<()> {
        if self.domains.len() != self.isms.len() {
            return Err(HyperlaneControllerError::IsmLengthMismatch.into());
        }
        if self.domains.len() != self.hooks.len() {
            return Err(HyperlaneControllerError::HookLengthMismatch.into());
        }
        if self.domains.len() != self.validator_announces.len() {
            return Err(HyperlaneControllerError::ValidatorAnnounceLengthMismatch.into());
        }
        if self.domains.len() != self.relays.len() {
            return Err(HyperlaneControllerError::RelayLengthMismatch.into());
        }
        Ok(())
    }

    /// The ISM of the `local` domain.
    fn ism_of(&self, local: u32) -> Result<Address> {
        self.domains
            .iter()
            .zip(self.isms)
            .find(|(domain, _)| **domain == local)
            .map(|(_, ism)| *ism)
            .ok_or_else(|| HyperlaneControllerError::LocalDomainMissing { domain: local }.into())
    }
}

impl HyperlaneControllerContract<'_> {
    pub(crate) fn owner_of(&self, target: Address) -> Result<Address> {
        let ret = self
            .storage
            .staticcall(target, IOwnable::ownerCall {}.abi_encode().into())?;
        IOwnable::ownerCall::abi_decode_returns(&ret)
            .map_err(|_| HyperlaneControllerError::UndecodableReturn("owner").into())
    }

    pub(crate) fn pending_owner_of(&self, target: Address) -> Result<Address> {
        let ret = self.storage.staticcall(
            target,
            IStorageMultisigIsm::pendingOwnerCall {}.abi_encode().into(),
        )?;
        IStorageMultisigIsm::pendingOwnerCall::abi_decode_returns(&ret)
            .map_err(|_| HyperlaneControllerError::UndecodableReturn("pendingOwner").into())
    }

    pub(crate) fn require_owned(&self, contract: Address) -> Result<()> {
        if contract == Address::ZERO {
            return Err(HyperlaneControllerError::InvalidAddress.into());
        }
        let owner = self.owner_of(contract)?;
        if owner != CROSSCHAIN_BRIDGE_ADDRESS {
            return Err(HyperlaneControllerError::NotOwnedByOwner { contract, owner }.into());
        }
        Ok(())
    }

    pub fn require_initialized(&self) -> Result<()> {
        if !self.is_initialized()? {
            return Err(HyperlaneControllerError::NotInitialized.into());
        }
        Ok(())
    }

    /// Hyperlane domain of this chain (= chain id).
    pub fn local_domain(&self) -> Result<u32> {
        u32::try_from(self.storage.chain_id()?)
            .map_err(|_| HyperlaneControllerError::InvalidDomain.into())
    }

    pub fn is_initialized(&self) -> Result<bool> {
        Ok(self.ica_router.read()? != Address::ZERO)
    }

    /// One-shot bootstrap:
    /// 1. Verifies that the owner (`CROSSCHAIN_BRIDGE_ADDRESS`) already owns the
    ///    ICA router.
    /// 2. The owner accepts the pending ownership of the local ISM.
    /// 3. Stores the router plus the whole `domain -> ISM` table.
    /// 4. The owner sends `acceptOwnership()` to every remote ISM through its
    ///    Interchain Account.
    ///
    /// The owner must have funds first, because each remote call pays the IGP
    /// quote.
    ///
    /// Only the deployer key, which genesis seeds, may call it. The deployer
    /// must also be the current owner of the local ISM and have staged
    /// `transferOwnership` to the owner. The ISM address comes from calldata,
    /// so the ISM owner check alone does not restrict the caller.
    pub fn initialize(
        &mut self,
        caller: Address,
        bootstrap: &ControllerBootstrap<'_>,
    ) -> Result<()> {
        if self.is_initialized()? {
            return Err(HyperlaneControllerError::AlreadyInitialized.into());
        }
        // Check the caller before any sub-call to a calldata address.
        let deployer = self.deployer.read()?;
        if deployer == Address::ZERO || caller != deployer {
            return Err(HyperlaneControllerError::NotDeployer { caller, deployer }.into());
        }
        bootstrap.check_shape()?;
        let local = self.local_domain()?;
        let local_ism = bootstrap.ism_of(local)?;
        self.require_ism_handover(local_ism, caller)?;
        self.require_owned(bootstrap.ica_router)?;

        let storage = self.storage.clone();
        storage.with_checkpoint(|| self.install(bootstrap, local, local_ism))
    }

    /// Requires that `caller` owns the local ISM and that the ISM ownership
    /// is pending to this controller.
    fn require_ism_handover(&self, local_ism: Address, caller: Address) -> Result<()> {
        let owner = self.owner_of(local_ism)?;
        if owner != caller {
            return Err(HyperlaneControllerError::NotIsmOwner { caller, owner }.into());
        }
        let pending = self.pending_owner_of(local_ism)?;
        if pending != CROSSCHAIN_BRIDGE_ADDRESS {
            return Err(HyperlaneControllerError::IsmNotPendingToOwner { pending }.into());
        }
        Ok(())
    }

    /// The owner takes the ownership of the local ISM. Then the controller
    /// stores the bootstrap table, and the owner takes the ownership of every
    /// remote ISM.
    fn install(
        &mut self,
        bootstrap: &ControllerBootstrap<'_>,
        local: u32,
        local_ism: Address,
    ) -> Result<()> {
        call_local(
            &self.storage,
            call(
                local_ism,
                IStorageMultisigIsm::acceptOwnershipCall {}.abi_encode(),
            ),
        )?;
        self.ica_router.write(bootstrap.ica_router)?;
        self.set_gas_markup(crate::gas::GAS_MARKUP_BPS)?;
        let table = bootstrap
            .domains
            .iter()
            .zip(bootstrap.isms)
            .zip(bootstrap.hooks)
            .zip(bootstrap.validator_announces)
            .zip(bootstrap.relays);
        for ((((domain, ism), hook), validator_announce), relay) in table {
            // The deployer enrolled the remote ICA routers before the hand-over.
            let remote_router = if *domain == local {
                Address::ZERO
            } else {
                Address::from_word(self.enrolled_ica_router(*domain)?)
            };
            let contracts = DomainContracts {
                ism: *ism,
                hook: *hook,
                validator_announce: *validator_announce,
                relay: *relay,
            };
            self.write_domain(*domain, contracts, remote_router)?;
            if *domain != local {
                accept_remote_ism(&self.storage, *domain, *ism)?;
            }
        }
        self.emit(IHyperlaneController::IcaRouterSet {
            icaRouter: bootstrap.ica_router,
        })
    }

    /// Mirrors the active Outbe validator set into every ISM (validators =
    /// the Hyperlane signer of every active validator, threshold =
    /// [`consensus_threshold`]). Returns `false` when the local ISM already
    /// matches. The epoch boundary step calls it once per epoch.
    pub fn sync(&mut self) -> Result<bool> {
        // Before `initialize` there are no ISMs: nothing to sync, so the
        // epoch boundary does not report a failure.
        if !self.is_initialized()? {
            return Ok(false);
        }
        let active = self.active_signers()?;
        let threshold = consensus_threshold(active.len())?;
        let (current, current_threshold) = self.current_validators()?;
        if current_threshold == threshold && same_set(&current, &active) {
            return Ok(false);
        }
        self.set_validators_and_threshold(&active, threshold)?;
        Ok(true)
    }
}

/// Bridge threshold for `n` active validators: the same 2/3 rule as the
/// validator vote quorum, rounded up (`ceil(2n / 3)`).
pub fn consensus_threshold(active: usize) -> Result<u8> {
    if active == 0 || active > MAX_VALIDATORS {
        return Err(HyperlaneControllerError::InvalidValidatorCount { count: active }.into());
    }
    u8::try_from(active.saturating_mul(2).div_ceil(3))
        .map_err(|_| HyperlaneControllerError::InvalidValidatorCount { count: active }.into())
}

fn same_set(left: &[Address], right: &[Address]) -> bool {
    let mut left = left.to_vec();
    let mut right = right.to_vec();
    left.sort_unstable();
    right.sort_unstable();
    left == right
}

/// Shape checks for the inputs that Hyperlane's `setValidatorsAndThreshold`
/// would reject on-chain.
pub fn validate_validators(
    validators: &[Address],
    threshold: u8,
) -> std::result::Result<(), HyperlaneControllerError> {
    if validators.is_empty() || validators.len() > MAX_VALIDATORS {
        return Err(HyperlaneControllerError::InvalidValidatorCount {
            count: validators.len(),
        });
    }
    if threshold == 0 || usize::from(threshold) > validators.len() {
        return Err(HyperlaneControllerError::InvalidThreshold {
            threshold,
            validators: validators.len(),
        });
    }
    for (index, validator) in validators.iter().enumerate() {
        if *validator == Address::ZERO || validators[..index].contains(validator) {
            return Err(HyperlaneControllerError::InvalidValidator {
                validator: *validator,
            });
        }
    }
    Ok(())
}

// Owner calls. The controller owns no contract: it calls the owner
// (`CROSSCHAIN_BRIDGE_ADDRESS`) like a contract, `callLocal` for a call on Outbe
// and `callRemote` for a call on another chain. The owner checks that the
// caller is in its allowed-caller list.

/// A zero-value call of `to`.
pub(crate) fn call(to: Address, data: impl Into<Bytes>) -> ICrosschainBridge::Call {
    ICrosschainBridge::Call {
        to,
        value: U256::ZERO,
        data: data.into(),
    }
}

/// The owner calls `call.to` on Outbe.
pub(crate) fn call_local(storage: &StorageHandle, call: ICrosschainBridge::Call) -> Result<()> {
    let data = ICrosschainBridge::callLocalCall { call }.abi_encode();
    storage
        .call(CROSSCHAIN_BRIDGE_ADDRESS, U256::ZERO, data.into())
        .map(|_| ())
}

/// The owner runs `calls` on `domain` through its Interchain Account.
pub(crate) fn call_remote(
    storage: &StorageHandle,
    domain: u32,
    calls: Vec<ICrosschainBridge::Call>,
) -> Result<()> {
    let data = ICrosschainBridge::callRemoteCall { domain, calls }.abi_encode();
    storage
        .call(CROSSCHAIN_BRIDGE_ADDRESS, U256::ZERO, data.into())
        .map(|_| ())
}
