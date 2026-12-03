//! Read-only view methods for `EnclaveRegistryContract`.

use alloy_primitives::{Address, B256, U256};
use outbe_primitives::error::Result;

use crate::precompile::IEnclaveRegistry;
use crate::runtime::{tcb_at_least, STATUS_ACTIVE, STATUS_RETIRING};
use crate::schema::{
    DeploymentRecord, DeploymentRecordEntryExt, EnclaveRegistryContract, ProviderPolicyRecord,
    ProviderPolicyRecordEntryExt,
};

impl EnclaveRegistryContract<'_> {
    pub fn read_provider(&self, provider_id: B256) -> Result<ProviderPolicyRecord> {
        let entry = self.providers.entry(provider_id);
        Ok(ProviderPolicyRecord {
            provider_id,
            allowed: entry.allowed().read()?,
            require_release: entry.require_release().read()?,
            base_url_hash: entry.base_url_hash().read()?,
            environment_hash: entry.environment_hash().read()?,
        })
    }

    pub fn read_deployment_record(&self, enclave_pk: B256) -> Result<DeploymentRecord> {
        let entry = self.deployments.entry(enclave_pk);
        Ok(DeploymentRecord {
            enclave_pk,
            attester: entry.attester().read()?,
            rm_digest: entry.rm_digest().read()?,
            provider_id: entry.provider_id().read()?,
            base_url_hash: entry.base_url_hash().read()?,
            registered_at: entry.registered_at().read()?,
            retiring_until: entry.retiring_until().read()?,
            status: entry.status().read()?,
            tcb: entry.tcb().read()?,
            product: entry.product().read()?,
        })
    }

    pub fn get_deployment(&self, enclave_pk: B256) -> Result<IEnclaveRegistry::Deployment> {
        let d = self.read_deployment_record(enclave_pk)?;
        let status = match d.status {
            STATUS_ACTIVE => IEnclaveRegistry::DeploymentStatus::Active,
            STATUS_RETIRING => IEnclaveRegistry::DeploymentStatus::Retiring,
            _ => IEnclaveRegistry::DeploymentStatus::None,
        };
        Ok(IEnclaveRegistry::Deployment {
            attester: d.attester,
            rmDigest: d.rm_digest,
            providerId: d.provider_id,
            baseUrlHash: d.base_url_hash,
            registeredAt: d.registered_at,
            retiringUntil: d.retiring_until,
            status,
            tcb: d.tcb,
            product: d.product,
            measurements: self.deployment_measurements.list(&enclave_pk).read_all()?,
            chipIds: self.deployment_chip_ids.list(&enclave_pk).read_all()?,
        })
    }

    fn has_allowed_measurement(&self, enclave_pk: B256) -> Result<bool> {
        for mh in self.deployment_measurements.list(&enclave_pk).read_all()? {
            if self.allowed_measurements.read(&mh)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn has_revoked_chip(&self, enclave_pk: B256) -> Result<bool> {
        for chip in self.deployment_chip_ids.list(&enclave_pk).read_all()? {
            if self.revoked_chips.read(&chip)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn is_active(&self, enclave_pk: B256) -> Result<bool> {
        let d = self.read_deployment_record(enclave_pk)?;
        let block_number = self.storage.block_number()?;
        let live_status = d.status == STATUS_ACTIVE
            || (d.status == STATUS_RETIRING && block_number <= d.retiring_until);
        if !live_status
            || !self.attester_is_active(d.attester)?
            || !self.attester_has_submit_su(d.attester)?
            || !self.providers.entry(d.provider_id).allowed().read()?
        {
            return Ok(false);
        }
        let floor = self.tcb_floor.read(&d.product)?;
        if !tcb_at_least(d.tcb, floor) {
            return Ok(false);
        }
        Ok(self.has_allowed_measurement(enclave_pk)? && !self.has_revoked_chip(enclave_pk)?)
    }

    pub fn is_active_for(
        &self,
        enclave_pk: B256,
        attester: Address,
        provider_id: B256,
    ) -> Result<bool> {
        let entry = self.deployments.entry(enclave_pk);
        if entry.attester().read()? != attester || entry.provider_id().read()? != provider_id {
            return Ok(false);
        }
        self.is_active(enclave_pk)
    }

    pub fn measurements_of(&self, enclave_pk: B256) -> Result<Vec<B256>> {
        self.deployment_measurements.list(&enclave_pk).read_all()
    }

    pub fn chip_ids_of(&self, enclave_pk: B256) -> Result<Vec<B256>> {
        self.deployment_chip_ids.list(&enclave_pk).read_all()
    }

    pub fn all_enclaves(&self, offset: U256, limit: U256) -> Result<Vec<B256>> {
        let len = self.all_enclaves.len()?;
        let n = u64::from(len);
        let Ok(offset_u64) = u64::try_from(offset) else {
            return Ok(Vec::new());
        };
        if offset_u64 >= n {
            return Ok(Vec::new());
        }
        let remaining = n - offset_u64;
        let count = u64::try_from(limit).unwrap_or(remaining).min(remaining);
        let start = offset_u64 as u32;
        let end = (offset_u64 + count) as u32;
        let mut out = Vec::with_capacity(count as usize);
        for idx in start..end {
            if let Some(pk) = self.all_enclaves.get(idx)? {
                out.push(pk);
            }
        }
        Ok(out)
    }

    pub fn enclave_count(&self) -> Result<U256> {
        Ok(U256::from(self.all_enclaves.len()?))
    }
}
