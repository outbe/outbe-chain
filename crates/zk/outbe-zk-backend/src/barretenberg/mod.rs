//! This Barretenberg backend generates and verifies UltraHonkKeccak proofs for the canonical circuits.
//! It is the only proof backend. It uses the `barretenberg-rs` foreign function interface (FFI) with `libbb-external`.
//! It executes on the device without a `bb` subprocess.
//!
//! The backend uses the keccak oracle hash for on-chain EVM verification.
//! The committed bytecode and the output from `WitnessStack::serialize()` use gzip compression.
//! The native API requires uncompressed msgpack bytecode and witness data.
//!
//! [`witness::solved_witness`] solves the witness with ACVM.
//! [`prove`] sends the solved witness, committed bytecode, and verification key (VK) to `circuit_prove`.
//! [`CircuitId`] supplies the bytecode and VK.
//! [`verify_combined`] reads the public inputs from the combined proof and calls `circuit_verify`.
//! The pinned `barretenberg-rs` version is `6.0.0`.
//! This version matches the `bb` version that writes the committed VKs with `-t evm-no-zk`.

use barretenberg_rs::generated_types::{CircuitInput, ProofSystemSettings};
use base64::Engine;
use flate2::read::GzDecoder;
use std::io::Read;

use outbe_zk::error::Error;
use outbe_zk::protocol::zk::{Circuit, CircuitId};

use crate::errors::BackendProofError;
use crate::witness;

mod handler;
mod srs;

pub use handler::BarretenbergHandler;

/// Select an explicit G1 `.dat` file for the SRS loader.
/// For example, a mobile wallet can select its bundled SRS file.
/// Call once before handler initialization.
/// Builds without `with-network-srs` require this setting because they cannot download SRS data.
/// See [`srs::set_srs_path`].
pub use srs::set_srs_path;

/// The largest CRS capacity that the canonical circuits require.
/// Ownership, Demo offer, and Niflheim offer use a `2^16` proving domain.
/// Their SRS requires `2^16 + 1` G1 points.
/// Emit mint and Paynote spend use a `2^14` domain. PayNote merge uses a `2^15` domain.
pub const CANONICAL_SRS_POINTS: u32 = (1 << 16) + 1;

/// Return UltraHonk settings with the keccak oracle hash for on-chain EVM verification.
/// These settings match the committed VKs from `bb write_vk -t evm-no-zk`.
///
/// Zero-knowledge blinding stays enabled: Ownership and Demo offer witnesses contain a secret key.
fn settings_ultra_honk_keccak() -> ProofSystemSettings {
    ProofSystemSettings {
        ipa_accumulation: false,
        oracle_hash_type: "keccak".to_string(),
        disable_zk: false,
        optimized_solidity_verifier: false,
    }
}

/// Decode committed bytecode ([`CircuitId::BYTECODE_B64`]) from base64.
/// Decompress the gzip data to produce the raw ACIR buffer for the native API.
pub fn acir_bytes(bytecode_b64: &str) -> Result<Vec<u8>, Error> {
    let compressed = base64::engine::general_purpose::STANDARD
        .decode(bytecode_b64)
        .map_err(BackendProofError::AcirBytecodeBase64)?;
    let mut raw = Vec::new();
    GzDecoder::new(compressed.as_slice())
        .read_to_end(&mut raw)
        .map_err(BackendProofError::AcirDecompress)?;
    Ok(raw)
}

/// Generate an UltraHonkKeccak proof for circuit `C` in the native field encoding.
/// The result does not contain public inputs.
///
/// `witness` is the private inputs. `public` is the claim that the proof attests.
/// A witness that does not satisfy the circuit returns `Err`.
/// Call [`BarretenbergHandler::init`] before this call.
pub fn prove<C>(witness: &C::Witness, public: &C::PublicInputs) -> Result<Vec<Vec<u8>>, Error>
where
    C: Circuit + CircuitId,
{
    // Solve the witness and decode ACIR before acquiring the native API mutex.
    let solved = witness::solved_witness::<C>(witness, public)?;
    let circuit = CircuitInput {
        name: C::LABEL.to_string(),
        bytecode: acir_bytes(C::BYTECODE_B64)?,
        verification_key: C::VK_BYTES.to_vec(),
    };
    Ok(BarretenbergHandler::global().prove(circuit, solved)?)
}

/// Verify a decoded combined proof against its compile-time circuit identity.
///
/// The protocol decoder must validate the public words before this backend call.
pub fn verify_circuit<C: CircuitId>(combined_proof: &[u8]) -> Result<bool, Error> {
    verify_combined(C::VK_BYTES, combined_proof)
}

/// Verify the self-describing EVM "combined" proof against a raw verification key.
///
/// The chain's `zk_verify` precompile obtains `vk_bytes` from the canonical registry at runtime.
/// It does not need each circuit's public-input layout.
/// `combined_proof` is the byte layout the on-chain verifier consumes:
///
/// ```text
/// [4B BE num_public_inputs][32B × num_public_inputs][proof fields …]
/// ```
///
/// The buffer contains these sections in order:
/// - A big-endian `u32` count of public inputs.
/// - That number of 32-byte public-input words.
/// - The proof as consecutive 32-byte field elements.
///
/// The header identifies the section boundaries. The parser does not inspect the VK.
///
/// Call [`BarretenbergHandler::init`] during launch before this call.
/// This function never initializes or downloads CRS data.
/// It returns `Ok(false)` for a correctly formatted but invalid proof.
/// It returns `Err` for malformed data or a backend failure.
pub fn verify_combined(vk_bytes: &[u8], combined_proof: &[u8]) -> Result<bool, Error> {
    // Header: big-endian u32 public-input count.
    let header = combined_proof
        .get(..4)
        .ok_or(BackendProofError::CombinedProofHeaderTooShort)?;
    let num_public = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;

    // [4 .. 4 + 32·N] public-input words.
    let pub_end = num_public
        .checked_mul(32)
        .and_then(|n| n.checked_add(4))
        .ok_or(BackendProofError::CombinedProofTruncatedPublicInputs)?;
    let pub_bytes = combined_proof
        .get(4..pub_end)
        .ok_or(BackendProofError::CombinedProofTruncatedPublicInputs)?;

    // Remainder is the proof, as 32-byte field words.
    let proof_bytes = &combined_proof[pub_end..];
    if !proof_bytes.len().is_multiple_of(32) {
        return Err(BackendProofError::CombinedProofMisalignedProofSection.into());
    }

    Ok(BarretenbergHandler::global().verify(
        vk_bytes.to_vec(),
        words(pub_bytes),
        words(proof_bytes),
    )?)
}

/// Split a buffer into 32-byte field words.
fn words(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes
        .as_chunks::<32>()
        .0
        .iter()
        .map(|c| c.to_vec())
        .collect()
}

#[cfg(test)]
mod raw_verifier_tests {
    use super::*;

    // These tests check the parsing guards in `verify_combined`.
    // Each guard returns before the native `circuit_verify` call.
    // These tests require neither CRS data nor a real proof.
    // Integration tests initialize the SRS and check correctly formatted data.

    #[test]
    fn rejects_header_shorter_than_4_bytes() {
        assert!(verify_combined(b"vk", &[0u8; 3]).is_err());
    }

    #[test]
    fn rejects_public_inputs_truncated() {
        // Header claims 2 public inputs (needs 64 bytes) but only 10 follow.
        let mut blob = 2u32.to_be_bytes().to_vec();
        blob.extend_from_slice(&[0u8; 10]);
        assert!(verify_combined(b"vk", &blob).is_err());
    }

    #[test]
    fn rejects_proof_not_multiple_of_32() {
        // Zero public inputs, then a 33-byte proof section.
        let mut blob = 0u32.to_be_bytes().to_vec();
        blob.extend_from_slice(&[0u8; 33]);
        assert!(verify_combined(b"vk", &blob).is_err());
    }
}
