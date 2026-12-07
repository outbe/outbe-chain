//! Registration, SEV-SNP report, and runtime manifest verification helpers for `EnclaveRegistry`.

use alloy_primitives::{keccak256, Address, B256, U256};
use k256::ecdsa::{RecoveryId, Signature as K256Signature, VerifyingKey as K256VerifyingKey};
use outbe_primitives::error::Result;
use sha2::{Digest as _, Sha256, Sha512};

use crate::errors::EnclaveRegistryError;
use crate::runtime::{
    tcb_at_least, verify_ed25519_strict, MIN_SCHEMA, REGISTRATION_VERSION,
    REGISTRATION_VERSION_BOUND,
};
use crate::schema::{DeploymentRecord, EnclaveRegistryContract, ProviderPolicyRecord};
use crate::snp::{verify_snp_report, VerifiedSnpReport};

const SIGNATURE_LEN: usize = 65;
const ENCLAVE_SIG_LEN: usize = 64;
const MEASUREMENT_LEN: usize = 48;
const MIN_PAYLOAD: usize = 1 + 32 + 32 + 4 + 4 + 33;

const DST: &[u8] = b"bdp-enclave-v1";
const TAG_IDENTITY: u8 = 0x01;
const TAG_ATTESTER_BINDING: u8 = 0x15;
const TAG_REGISTRATION: u8 = 0x21;

const POLICY_MIGRATE_MA: u64 = 1u64 << 18;
const POLICY_DEBUG: u64 = 1u64 << 19;

/// Half of secp256k1 curve order `n / 2` for EIP-2 low-s enforcement.
const SECP256K1_HALF_N: U256 = U256::from_be_bytes(alloy_primitives::hex!(
    "7FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF5D576E7357A4501DDFE92F46681B20A0"
));

impl EnclaveRegistryContract<'_> {
    pub(crate) fn check_attester(
        &self,
        caller: Address,
        registration: &[u8],
    ) -> Result<(Address, B256, B256, Vec<B256>)> {
        let (payload, attester) = recover_registration_attester(registration)?;
        let version = payload[0];
        let min_version = self.min_registration_version.read()?;
        if (version != REGISTRATION_VERSION && version != REGISTRATION_VERSION_BOUND)
            || version < min_version
        {
            return Err(EnclaveRegistryError::UnsupportedRegistrationVersion { version }.into());
        }

        let enclave_pk = B256::from_slice(&payload[1..33]);
        let rm_digest = B256::from_slice(&payload[33..65]);
        let (certified, next) = parse_certified_measurements(payload, 65)?;
        let tail_offset = skip_manifest_names(payload, next)?;
        verify_registration_tail(payload, tail_offset, version, attester, enclave_pk)?;
        self.verify_attester_standing(caller, attester)?;
        Ok((attester, enclave_pk, rm_digest, certified))
    }

    fn verify_attester_standing(&self, caller: Address, attester: Address) -> Result<()> {
        if caller != attester {
            return Err(EnclaveRegistryError::NotTheAttester.into());
        }
        if !self.attester_is_active(attester)? {
            return Err(EnclaveRegistryError::AttesterNotActive.into());
        }
        if !self.attester_has_submit_su(attester)? {
            return Err(EnclaveRegistryError::AttesterNotPermitted.into());
        }
        Ok(())
    }

    pub(crate) fn verify_report(
        &self,
        enclave_pk: B256,
        rm_digest: B256,
        report: &[u8],
        vcek: &[u8],
        product: u8,
    ) -> Result<(B256, B256, u64, u8)> {
        let fields = verify_snp_report(report, vcek, product)
            .map_err(|_| EnclaveRegistryError::ReportRefused)?;
        let line = fields.product.id();
        verify_identity_binding(&fields, enclave_pk, rm_digest)?;
        verify_report_policy(&fields)?;
        let chip = keccak256(fields.chip_id);
        self.verify_chip_and_tcb(chip, line, fields.reported_tcb)?;
        Ok((
            keccak256(fields.measurement),
            chip,
            fields.reported_tcb,
            line,
        ))
    }

    fn verify_chip_and_tcb(&self, chip: B256, line: u8, reported_tcb: u64) -> Result<()> {
        if self.revoked_chips.read(&chip)? {
            return Err(EnclaveRegistryError::ChipRevoked { chip_id_hash: chip }.into());
        }
        let floor = self.tcb_floor.read(&line)?;
        if !tcb_at_least(reported_tcb, floor) {
            return Err(EnclaveRegistryError::TcbBelowFloor {
                reported: reported_tcb,
                floor,
            }
            .into());
        }
        Ok(())
    }

    pub(crate) fn verify_live(
        &self,
        d: &DeploymentRecord,
        report: &[u8],
        vcek: &[u8],
        product: u8,
    ) -> Result<(B256, B256, u64)> {
        let (mh, chip, tcb, line) =
            self.verify_report(d.enclave_pk, d.rm_digest, report, vcek, product)?;
        if line != d.product {
            return Err(EnclaveRegistryError::ProductMismatch {
                reported: line,
                recorded: d.product,
            }
            .into());
        }
        Ok((mh, chip, tcb))
    }

    pub(crate) fn check_manifest(&self, manifest: &[u8], rm_digest: B256) -> Result<(B256, B256)> {
        let actual_digest: [u8; 32] = Sha256::digest(manifest).into();
        if actual_digest != *rm_digest {
            return Err(EnclaveRegistryError::ManifestMismatch.into());
        }
        if manifest.len() < 2 {
            return Err(EnclaveRegistryError::MalformedManifest.into());
        }
        let schema = u16::from_le_bytes([manifest[0], manifest[1]]);
        if schema < MIN_SCHEMA || schema > self.max_schema.read()? {
            return Err(EnclaveRegistryError::UnsupportedManifestSchema { schema }.into());
        }

        let (provider, i) = read_len_prefixed(manifest, 2)?;
        let (profile, i) = read_len_prefixed(manifest, i)?;
        let (base_url, i) = read_len_prefixed(manifest, i)?;
        let (environment, _) = read_len_prefixed(manifest, i)?;

        let provider_id = keccak256(provider);
        let policy = self.read_provider(provider_id)?;
        let base_url_hash = keccak256(base_url);
        verify_provider_policy(&policy, provider_id, base_url_hash, profile, environment)?;
        Ok((provider_id, base_url_hash))
    }
}

fn recover_registration_attester(registration: &[u8]) -> Result<(&[u8], Address)> {
    if registration.len() < MIN_PAYLOAD + SIGNATURE_LEN {
        return Err(EnclaveRegistryError::MalformedRegistration.into());
    }
    let end = registration.len() - SIGNATURE_LEN;
    let payload = &registration[..end];
    let sig = &registration[end..];
    let r = &sig[0..32];
    let s = &sig[32..64];
    let v = sig[64];
    if (v != 27 && v != 28) || U256::from_be_slice(s) > SECP256K1_HALF_N {
        return Err(EnclaveRegistryError::InvalidRegistrationSignature.into());
    }
    let mut preimage = Vec::with_capacity(DST.len() + 1 + payload.len());
    preimage.extend_from_slice(DST);
    preimage.push(TAG_REGISTRATION);
    preimage.extend_from_slice(payload);
    let digest = keccak256(&preimage);
    let attester = recover_eth_address(digest.as_slice(), r, s, v)
        .ok_or(EnclaveRegistryError::InvalidRegistrationSignature)?;
    Ok((payload, attester))
}

fn parse_certified_measurements(payload: &[u8], start: usize) -> Result<(Vec<B256>, usize)> {
    let mut i = start;
    let n = read_u32_le(payload, i) as usize;
    i += 4;
    if n > (payload.len() - i) / (4 + MEASUREMENT_LEN) {
        return Err(EnclaveRegistryError::MalformedRegistration.into());
    }
    let mut certified = Vec::with_capacity(n);
    for _ in 0..n {
        if read_u32_le(payload, i) as usize != MEASUREMENT_LEN {
            return Err(EnclaveRegistryError::MalformedRegistration.into());
        }
        i += 4;
        certified.push(keccak256(&payload[i..i + MEASUREMENT_LEN]));
        i += MEASUREMENT_LEN;
    }
    Ok((certified, i))
}

fn skip_manifest_names(payload: &[u8], start: usize) -> Result<usize> {
    let mut i = start;
    if i + 4 > payload.len() {
        return Err(EnclaveRegistryError::MalformedRegistration.into());
    }
    let m = read_u32_le(payload, i) as usize;
    i += 4;
    for _ in 0..m {
        if i + 4 > payload.len() {
            return Err(EnclaveRegistryError::MalformedRegistration.into());
        }
        let name_len = read_u32_le(payload, i) as usize;
        i = i
            .checked_add(4)
            .and_then(|v| v.checked_add(name_len))
            .and_then(|v| v.checked_add(4))
            .ok_or(EnclaveRegistryError::MalformedRegistration)?;
        if i > payload.len() {
            return Err(EnclaveRegistryError::MalformedRegistration.into());
        }
    }
    Ok(i)
}

fn verify_registration_tail(
    payload: &[u8],
    offset: usize,
    version: u8,
    attester: Address,
    enclave_pk: B256,
) -> Result<()> {
    let tail = if version == REGISTRATION_VERSION_BOUND {
        33 + ENCLAVE_SIG_LEN
    } else {
        33
    };
    if offset + tail != payload.len() {
        return Err(EnclaveRegistryError::MalformedRegistration.into());
    }
    let embedded_addr = address_of_compressed_secp256k1(&payload[offset..offset + 33])
        .ok_or(EnclaveRegistryError::AttesterKeyMismatch)?;
    if embedded_addr != attester {
        return Err(EnclaveRegistryError::AttesterKeyMismatch.into());
    }
    if version == REGISTRATION_VERSION_BOUND {
        let enclave_sig = &payload[offset + 33..];
        let mut binding_msg = Vec::with_capacity(DST.len() + 1 + 20);
        binding_msg.extend_from_slice(DST);
        binding_msg.push(TAG_ATTESTER_BINDING);
        binding_msg.extend_from_slice(attester.as_slice());
        if !verify_ed25519_strict(enclave_pk, enclave_sig, &binding_msg) {
            return Err(EnclaveRegistryError::EnclaveDidNotBindTheAttester {
                enclave_pk,
                attester,
            }
            .into());
        }
    }
    Ok(())
}

fn verify_identity_binding(
    fields: &VerifiedSnpReport,
    enclave_pk: B256,
    rm_digest: B256,
) -> Result<()> {
    let mut hasher = Sha512::new();
    hasher.update(DST);
    hasher.update([TAG_IDENTITY]);
    hasher.update(enclave_pk.as_slice());
    hasher.update(rm_digest.as_slice());
    if fields.report_data.as_slice() != hasher.finalize().as_slice() {
        return Err(EnclaveRegistryError::IdentityBindingMismatch.into());
    }
    Ok(())
}

fn verify_report_policy(fields: &VerifiedSnpReport) -> Result<()> {
    if (fields.policy & POLICY_DEBUG) != 0 {
        return Err(EnclaveRegistryError::DebugPolicy.into());
    }
    if (fields.policy & POLICY_MIGRATE_MA) != 0 {
        return Err(EnclaveRegistryError::MigrationPolicy.into());
    }
    if fields.vmpl != 0 {
        return Err(EnclaveRegistryError::NotVmpl0.into());
    }
    Ok(())
}

fn verify_provider_policy(
    policy: &ProviderPolicyRecord,
    provider_id: B256,
    base_url_hash: B256,
    profile: &[u8],
    environment: &[u8],
) -> Result<()> {
    if !policy.allowed {
        return Err(EnclaveRegistryError::ProviderNotAllowed { provider_id }.into());
    }
    if base_url_hash != policy.base_url_hash {
        return Err(EnclaveRegistryError::BaseUrlMismatch.into());
    }
    if policy.environment_hash != B256::ZERO && keccak256(environment) != policy.environment_hash {
        return Err(EnclaveRegistryError::EnvironmentNotAllowed.into());
    }
    if policy.require_release && profile != b"release" {
        return Err(EnclaveRegistryError::NotReleaseBuild.into());
    }
    Ok(())
}

fn read_u32_le(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_len_prefixed(data: &[u8], offset: usize) -> Result<(&[u8], usize)> {
    if offset + 4 > data.len() {
        return Err(EnclaveRegistryError::MalformedManifest.into());
    }
    let len = read_u32_le(data, offset) as usize;
    let start = offset + 4;
    let next = start
        .checked_add(len)
        .ok_or(EnclaveRegistryError::MalformedManifest)?;
    if next > data.len() {
        return Err(EnclaveRegistryError::MalformedManifest.into());
    }
    Ok((&data[start..next], next))
}

fn address_of_compressed_secp256k1(pk: &[u8]) -> Option<Address> {
    if pk.len() != 33 || (pk[0] != 0x02 && pk[0] != 0x03) {
        return None;
    }
    let verifying_key = K256VerifyingKey::from_sec1_bytes(pk).ok()?;
    let uncompressed = verifying_key.to_encoded_point(false);
    let uncompressed_bytes = uncompressed.as_bytes();
    if uncompressed_bytes.len() != 65 || uncompressed_bytes[0] != 0x04 {
        return None;
    }
    let hash = keccak256(&uncompressed_bytes[1..]);
    Some(Address::from_slice(&hash[12..]))
}

fn recover_eth_address(prehash: &[u8], r: &[u8], s: &[u8], v: u8) -> Option<Address> {
    let mut rs = [0u8; 64];
    rs[..32].copy_from_slice(r);
    rs[32..].copy_from_slice(s);
    let sig = K256Signature::from_slice(&rs).ok()?;
    let recid = RecoveryId::from_byte(v.checked_sub(27)?)?;
    let verifying_key = K256VerifyingKey::recover_from_prehash(prehash, &sig, recid).ok()?;
    let uncompressed = verifying_key.to_encoded_point(false);
    let hash = keccak256(&uncompressed.as_bytes()[1..]);
    Some(Address::from_slice(&hash[12..]))
}
