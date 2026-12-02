//! Runtime implementation for the EnclaveRegistry native precompile.

use alloy_primitives::{Address, Bytes, B256, U256};
use alloy_sol_types::SolCall;
use ed25519_dalek::{Signature as Ed25519Signature, VerifyingKey as Ed25519VerifyingKey};
use outbe_attestersregistry::{AttestersRegistryContract, IAttestersRegistry};
use outbe_primitives::error::Result;
use outbe_system_common::addresses::{ATTESTERS_REGISTRY_ADDRESS, ENCLAVE_REGISTRY_ADDRESS};

use crate::errors::EnclaveRegistryError;
use crate::precompile::IEnclaveRegistry;
use crate::schema::{
    DeploymentRecord, DeploymentRecordEntryExt, EnclaveRegistryContract,
    ProviderPolicyRecordEntryExt,
};
use crate::snp::{MAX_CERT_LEN, REPORT_LEN};

pub const DEFAULT_RETIRING_GRACE: u64 = 7200;
pub const MIN_SCHEMA: u16 = 6;
pub const DEFAULT_MAX_SCHEMA: u16 = 8;
pub const REGISTRATION_VERSION: u8 = 1;
pub const REGISTRATION_VERSION_BOUND: u8 = 2;

const MAX_REGISTRATION: usize = 2048;
const MAX_MANIFEST: usize = 4096;
const MAX_ENTRIES: usize = 64;

const STATUS_NONE: u8 = 0;
pub(crate) const STATUS_ACTIVE: u8 = 1;
pub(crate) const STATUS_RETIRING: u8 = 2;

/// `keccak256("eip1967.proxy.admin") - 1`
const PROXY_ADMIN_SLOT: U256 = U256::from_be_bytes(alloy_primitives::hex!(
    "b53127684a568b3173ae13b9f8a6016e243e63b6e8ee1178d6a717850b5d6103"
));

const EXTERNAL_ATTESTER_CALL_GAS: u64 = 100_000;

/// Strict Ed25519 signature verification (rejects non-canonical encodings and small-order keys).
pub fn verify_ed25519_strict(pk: B256, sig: &[u8], message: &[u8]) -> bool {
    let Ok(sig_bytes): std::result::Result<[u8; 64], _> = sig.try_into() else {
        return false;
    };
    let Ok(verifying_key) = Ed25519VerifyingKey::from_bytes(pk.as_ref()) else {
        return false;
    };
    let signature = Ed25519Signature::from_bytes(&sig_bytes);
    verifying_key.verify_strict(message, &signature).is_ok()
}

/// Byte-wise `tcb >= floor`: every component byte of `TCB_VERSION` is at or above `floor`'s.
pub fn tcb_at_least(tcb: u64, floor: u64) -> bool {
    let tcb_bytes = tcb.to_le_bytes();
    let floor_bytes = floor.to_le_bytes();
    tcb_bytes
        .iter()
        .zip(floor_bytes.iter())
        .all(|(t, f)| t >= f)
}

impl EnclaveRegistryContract<'_> {
    /// Seeds initial genesis/test configuration directly.
    pub fn bootstrap(
        &mut self,
        admin: Address,
        attesters_registry: Address,
        devnet_admin_register: bool,
    ) -> Result<()> {
        if admin == Address::ZERO || attesters_registry == Address::ZERO {
            return Err(EnclaveRegistryError::ZeroAddress.into());
        }
        self.admin.write(admin)?;
        self.attesters_registry.write(attesters_registry)?;
        self.max_schema.write(DEFAULT_MAX_SCHEMA)?;
        self.min_registration_version
            .write(REGISTRATION_VERSION_BOUND)?;
        self.retiring_grace.write(DEFAULT_RETIRING_GRACE)?;
        self.devnet_admin_register.write(devnet_admin_register)?;
        Ok(())
    }

    /// ABI `initialize(_admin, _attestersRegistry)` preserving `SystemProxy` admin gating.
    pub fn initialize(
        &mut self,
        caller: Address,
        admin: Address,
        attesters_registry: Address,
    ) -> Result<()> {
        if self.admin.read()? != Address::ZERO {
            return Err(EnclaveRegistryError::AlreadyInitialized.into());
        }
        let proxy_admin_word = self
            .storage
            .sload(ENCLAVE_REGISTRY_ADDRESS, PROXY_ADMIN_SLOT)?;
        let proxy_admin = Address::from_word(B256::from(proxy_admin_word));
        if proxy_admin == Address::ZERO || caller != proxy_admin {
            return Err(EnclaveRegistryError::NotAdmin.into());
        }
        if admin == Address::ZERO || attesters_registry == Address::ZERO {
            return Err(EnclaveRegistryError::ZeroAddress.into());
        }
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.admin.write(admin)?;
            self.attesters_registry.write(attesters_registry)?;
            self.max_schema.write(MIN_SCHEMA)?;
            self.min_registration_version
                .write(REGISTRATION_VERSION_BOUND)?;
            self.retiring_grace.write(DEFAULT_RETIRING_GRACE)?;
            Ok(())
        })
    }

    fn require_admin(&self, caller: Address) -> Result<()> {
        let admin = self.admin.read()?;
        if admin == Address::ZERO || caller != admin {
            return Err(EnclaveRegistryError::NotAdmin.into());
        }
        Ok(())
    }

    pub(crate) fn attester_is_active(&self, attester: Address) -> Result<bool> {
        let reg_addr = self.attesters_registry.read()?;
        if reg_addr == ATTESTERS_REGISTRY_ADDRESS {
            return AttestersRegistryContract::new(self.storage.clone()).is_active(attester);
        }
        if reg_addr == Address::ZERO {
            return Ok(false);
        }
        let calldata = IAttestersRegistry::isActiveCall { attester }.abi_encode();
        match self.storage.staticcall_with_gas(
            reg_addr,
            Bytes::from(calldata),
            EXTERNAL_ATTESTER_CALL_GAS,
        ) {
            Ok(returndata) => IAttestersRegistry::isActiveCall::abi_decode_returns(&returndata)
                .map_err(|_| EnclaveRegistryError::AttesterNotActive.into()),
            Err(_) => Ok(false),
        }
    }

    pub(crate) fn attester_has_submit_su(&self, attester: Address) -> Result<bool> {
        let reg_addr = self.attesters_registry.read()?;
        if reg_addr == ATTESTERS_REGISTRY_ADDRESS {
            return AttestersRegistryContract::new(self.storage.clone()).has_permission(
                attester,
                IAttestersRegistry::PermissionBit::SubmitSpendingUnit,
            );
        }
        if reg_addr == Address::ZERO {
            return Ok(false);
        }
        let calldata = IAttestersRegistry::hasPermissionCall {
            attester,
            bit: IAttestersRegistry::PermissionBit::SubmitSpendingUnit,
        }
        .abi_encode();
        match self.storage.staticcall_with_gas(
            reg_addr,
            Bytes::from(calldata),
            EXTERNAL_ATTESTER_CALL_GAS,
        ) {
            Ok(returndata) => {
                IAttestersRegistry::hasPermissionCall::abi_decode_returns(&returndata)
                    .map_err(|_| EnclaveRegistryError::AttesterNotPermitted.into())
            }
            Err(_) => Ok(false),
        }
    }

    // -----------------------------------------------------------------------
    // Registration & lifecycle
    // -----------------------------------------------------------------------

    /// Registers an enclave deployment after verifying attester, SEV-SNP hardware,
    /// allowlisted certified measurement, and runtime manifest policy.
    pub fn register(
        &mut self,
        caller: Address,
        call: &IEnclaveRegistry::registerCall,
    ) -> Result<()> {
        if call.registration.len() > MAX_REGISTRATION
            || call.report.len() != REPORT_LEN
            || call.vcek.len() > MAX_CERT_LEN
            || call.manifest.len() > MAX_MANIFEST
        {
            return Err(EnclaveRegistryError::InputTooLarge.into());
        }

        // 1. The attester.
        let (attester, enclave_pk, rm_digest, certified) =
            self.check_attester(caller, call.registration.as_ref())?;

        // 2. The payload.
        if self.deployments.entry(enclave_pk).status().read()? != STATUS_NONE {
            return Err(EnclaveRegistryError::AlreadyRegistered { enclave_pk }.into());
        }

        // 3. The hardware.
        let (mh, chip, tcb, line) = self.verify_report(
            enclave_pk,
            rm_digest,
            call.report.as_ref(),
            call.vcek.as_ref(),
            call.product,
        )?;

        // 4. The measurement.
        if !self.allowed_measurements.read(&mh)? {
            return Err(EnclaveRegistryError::MeasurementNotAllowed {
                measurement_hash: mh,
            }
            .into());
        }
        if !certified.contains(&mh) {
            return Err(EnclaveRegistryError::MeasurementNotCertified {
                measurement_hash: mh,
            }
            .into());
        }

        // 5. The manifest and its provider.
        let (provider_id, base_url_hash) =
            self.check_manifest(call.manifest.as_ref(), rm_digest)?;

        // 6. The record.
        let block_number = self.storage.block_number()?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.create_record(
                &DeploymentRecord {
                    enclave_pk,
                    attester,
                    rm_digest,
                    provider_id,
                    base_url_hash,
                    registered_at: block_number,
                    retiring_until: 0,
                    status: STATUS_ACTIVE,
                    tcb,
                    product: line,
                },
                mh,
            )?;
            self.deployment_chip_ids.list(&enclave_pk).push(chip)?;
            self.emit(IEnclaveRegistry::DeploymentRegistered {
                enclavePk: enclave_pk,
                attester,
                providerId: provider_id,
                measurementHash: mh,
                rmDigest: rm_digest,
            })?;
            Ok(())
        })
    }

    /// Certifies another allowlisted launch measurement for a live deployment.
    pub fn add_measurement(
        &mut self,
        caller: Address,
        enclave_pk: B256,
        report: &[u8],
        vcek: &[u8],
        product: u8,
    ) -> Result<()> {
        if report.len() != REPORT_LEN || vcek.len() > MAX_CERT_LEN {
            return Err(EnclaveRegistryError::InputTooLarge.into());
        }
        let d = self.live_by_attester(caller, enclave_pk)?;
        let (mh, chip, tcb) = self.verify_live(&d, report, vcek, product)?;
        if !self.allowed_measurements.read(&mh)? {
            return Err(EnclaveRegistryError::MeasurementNotAllowed {
                measurement_hash: mh,
            }
            .into());
        }
        let measurements = self.deployment_measurements.list(&enclave_pk).read_all()?;
        if measurements.contains(&mh) {
            return Err(EnclaveRegistryError::AlreadyKnownMeasurement {
                measurement_hash: mh,
            }
            .into());
        }
        if measurements.len() >= MAX_ENTRIES {
            return Err(EnclaveRegistryError::TooManyEntries.into());
        }

        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.deployment_measurements.list(&enclave_pk).push(mh)?;
            self.absorb(enclave_pk, d.tcb, chip, tcb)?;
            self.emit(IEnclaveRegistry::MeasurementAdded {
                enclavePk: enclave_pk,
                measurementHash: mh,
                chipIdHash: chip,
            })?;
            Ok(())
        })
    }

    /// Re-attests a live deployment under a measurement it already certifies.
    pub fn reattest(
        &mut self,
        caller: Address,
        enclave_pk: B256,
        report: &[u8],
        vcek: &[u8],
        product: u8,
    ) -> Result<()> {
        if report.len() != REPORT_LEN || vcek.len() > MAX_CERT_LEN {
            return Err(EnclaveRegistryError::InputTooLarge.into());
        }
        let d = self.live_by_attester(caller, enclave_pk)?;
        let (mh, chip, tcb) = self.verify_live(&d, report, vcek, product)?;
        let measurements = self.deployment_measurements.list(&enclave_pk).read_all()?;
        if !measurements.contains(&mh) {
            return Err(EnclaveRegistryError::UnknownMeasurement {
                measurement_hash: mh,
            }
            .into());
        }

        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            let new_tcb = self.absorb(enclave_pk, d.tcb, chip, tcb)?;
            self.emit(IEnclaveRegistry::Reattested {
                enclavePk: enclave_pk,
                measurementHash: mh,
                chipIdHash: chip,
                tcb: new_tcb,
            })?;
            Ok(())
        })
    }

    /// Starts retiring an Active deployment (stays active for `retiring_grace` blocks).
    pub fn retire(&mut self, caller: Address, enclave_pk: B256) -> Result<()> {
        let entry = self.deployments.entry(enclave_pk);
        if entry.status().read()? != STATUS_ACTIVE {
            return Err(EnclaveRegistryError::DeploymentNotLive { enclave_pk }.into());
        }
        if caller != entry.attester().read()? {
            return Err(EnclaveRegistryError::NotTheAttester.into());
        }
        let retiring_until = self
            .storage
            .block_number()?
            .saturating_add(self.retiring_grace.read()?);

        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            let entry = self.deployments.entry(enclave_pk);
            entry.status().write(STATUS_RETIRING)?;
            entry.retiring_until().write(retiring_until)?;
            self.emit(IEnclaveRegistry::DeploymentRetiring {
                enclavePk: enclave_pk,
                retiringUntil: retiring_until,
            })?;
            Ok(())
        })
    }

    /// Revokes a deployment outright (admin only), clearing its record and arrays.
    pub fn revoke(&mut self, caller: Address, enclave_pk: B256) -> Result<()> {
        self.require_admin(caller)?;
        if self.deployments.entry(enclave_pk).status().read()? == STATUS_NONE {
            return Err(EnclaveRegistryError::NotRegistered { enclave_pk }.into());
        }

        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.deployments.delete(enclave_pk)?;
            self.deployment_measurements.list(&enclave_pk).clear()?;
            self.deployment_chip_ids.list(&enclave_pk).clear()?;
            self.emit(IEnclaveRegistry::DeploymentRevoked {
                enclavePk: enclave_pk,
            })?;
            Ok(())
        })
    }

    /// Devnet-only admin registration without hardware checks.
    pub fn admin_register(
        &mut self,
        caller: Address,
        call: &IEnclaveRegistry::adminRegisterCall,
    ) -> Result<()> {
        self.require_admin(caller)?;
        if !self.devnet_admin_register.read()? {
            return Err(EnclaveRegistryError::DevnetRegistrationDisabled.into());
        }
        if call.attester == Address::ZERO {
            return Err(EnclaveRegistryError::ZeroAddress.into());
        }
        if self.deployments.entry(call.enclavePk).status().read()? != STATUS_NONE {
            return Err(EnclaveRegistryError::AlreadyRegistered {
                enclave_pk: call.enclavePk,
            }
            .into());
        }

        let block_number = self.storage.block_number()?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.create_record(
                &DeploymentRecord {
                    enclave_pk: call.enclavePk,
                    attester: call.attester,
                    rm_digest: call.rmDigest,
                    provider_id: call.providerId,
                    base_url_hash: call.baseUrlHash,
                    registered_at: block_number,
                    retiring_until: 0,
                    status: STATUS_ACTIVE,
                    tcb: 0,
                    product: 0,
                },
                call.measurementHash,
            )?;
            self.emit(IEnclaveRegistry::DeploymentRegistered {
                enclavePk: call.enclavePk,
                attester: call.attester,
                providerId: call.providerId,
                measurementHash: call.measurementHash,
                rmDigest: call.rmDigest,
            })?;
            Ok(())
        })
    }

    // -----------------------------------------------------------------------
    // Admin setters
    // -----------------------------------------------------------------------

    pub fn set_measurement(
        &mut self,
        caller: Address,
        measurement_hash: B256,
        allowed: bool,
    ) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.allowed_measurements
                .write(&measurement_hash, allowed)?;
            self.emit(IEnclaveRegistry::MeasurementSet {
                measurementHash: measurement_hash,
                allowed,
            })?;
            Ok(())
        })
    }

    pub fn set_provider(
        &mut self,
        caller: Address,
        provider_id: B256,
        policy: &IEnclaveRegistry::ProviderPolicy,
    ) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            let entry = self.providers.entry(provider_id);
            entry.allowed().write(policy.allowed)?;
            entry.require_release().write(policy.requireRelease)?;
            entry.base_url_hash().write(policy.baseUrlHash)?;
            entry.environment_hash().write(policy.environmentHash)?;
            self.emit(IEnclaveRegistry::ProviderSet {
                providerId: provider_id,
                policy: policy.clone(),
            })?;
            Ok(())
        })
    }

    pub fn set_tcb_floor(&mut self, caller: Address, product: u8, floor: u64) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.tcb_floor.write(&product, floor)?;
            self.emit(IEnclaveRegistry::TcbFloorSet {
                product,
                tcbFloor: floor,
            })?;
            Ok(())
        })
    }

    pub fn revoke_chip(&mut self, caller: Address, chip_id_hash: B256) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.revoked_chips.write(&chip_id_hash, true)?;
            self.emit(IEnclaveRegistry::ChipIdRevoked {
                chipIdHash: chip_id_hash,
            })?;
            Ok(())
        })
    }

    pub fn set_retiring_grace(&mut self, caller: Address, blocks: u64) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.retiring_grace.write(blocks)?;
            self.emit(IEnclaveRegistry::RetiringGraceSet { blocks })?;
            Ok(())
        })
    }

    pub fn set_max_schema(&mut self, caller: Address, schema: u16) -> Result<()> {
        self.require_admin(caller)?;
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.max_schema.write(schema)?;
            self.emit(IEnclaveRegistry::MaxSchemaSet { maxSchema: schema })?;
            Ok(())
        })
    }

    pub fn set_min_registration_version(&mut self, caller: Address, version: u8) -> Result<()> {
        self.require_admin(caller)?;
        if !(REGISTRATION_VERSION..=REGISTRATION_VERSION_BOUND).contains(&version) {
            return Err(EnclaveRegistryError::UnsupportedRegistrationVersion { version }.into());
        }
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.min_registration_version.write(version)?;
            self.emit(IEnclaveRegistry::MinRegistrationVersionSet { version })?;
            Ok(())
        })
    }

    outbe_system_common::impl_two_step_admin_transfer!(
        not_admin: EnclaveRegistryError::NotAdmin,
        zero_address: EnclaveRegistryError::ZeroAddress,
        initiated_event: IEnclaveRegistry::AdminTransferInitiated,
        completed_event: IEnclaveRegistry::AdminTransferCompleted,
    );

    // -----------------------------------------------------------------------
    // Internal storage helpers
    // -----------------------------------------------------------------------

    fn create_record(&mut self, record: &DeploymentRecord, measurement_hash: B256) -> Result<()> {
        let entry = self.deployments.entry(record.enclave_pk);
        entry.attester().write(record.attester)?;
        entry.rm_digest().write(record.rm_digest)?;
        entry.provider_id().write(record.provider_id)?;
        entry.base_url_hash().write(record.base_url_hash)?;
        entry.registered_at().write(record.registered_at)?;
        entry.retiring_until().write(record.retiring_until)?;
        entry.status().write(record.status)?;
        entry.tcb().write(record.tcb)?;
        entry.product().write(record.product)?;
        self.deployment_measurements
            .list(&record.enclave_pk)
            .push(measurement_hash)?;
        self.all_enclaves.push(record.enclave_pk)?;
        Ok(())
    }

    fn live_by_attester(&self, caller: Address, enclave_pk: B256) -> Result<DeploymentRecord> {
        let d = self.read_deployment_record(enclave_pk)?;
        if d.status != STATUS_ACTIVE && d.status != STATUS_RETIRING {
            return Err(EnclaveRegistryError::DeploymentNotLive { enclave_pk }.into());
        }
        if caller != d.attester {
            return Err(EnclaveRegistryError::NotTheAttester.into());
        }
        Ok(d)
    }

    fn absorb(
        &mut self,
        enclave_pk: B256,
        current_tcb: u64,
        chip: B256,
        reported_tcb: u64,
    ) -> Result<u64> {
        let chips = self.deployment_chip_ids.list(&enclave_pk).read_all()?;
        if !chips.contains(&chip) {
            if chips.len() >= MAX_ENTRIES {
                return Err(EnclaveRegistryError::TooManyEntries.into());
            }
            self.deployment_chip_ids.list(&enclave_pk).push(chip)?;
        }
        let next_tcb = if tcb_at_least(reported_tcb, current_tcb) {
            self.deployments
                .entry(enclave_pk)
                .tcb()
                .write(reported_tcb)?;
            reported_tcb
        } else {
            current_tcb
        };
        Ok(next_tcb)
    }
}
