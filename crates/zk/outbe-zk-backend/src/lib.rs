//! Noir proving backend for the canonical Outbe circuits.
//!
//! Layering: the circuit descriptions live in `outbe-zk`
//! ([`Circuit`](outbe_zk::protocol::zk::Circuit) with its prove-side
//! `witness_inputs` and verify-side `public_inputs`, plus
//! [`CircuitId`](outbe_zk::protocol::zk::CircuitId)), together with the
//! concrete circuit layouts and public-input decoders.
//! Noir-specific coupling stays here: ACVM witness solving ([`witness`]) and
//! the single [`barretenberg`] UltraHonkKeccak prover/verifier (FFI,
//! on-device), generic over any circuit that implements those traits.

pub mod barretenberg;
pub mod errors;
pub mod precompile;
pub mod witness;

pub use precompile::{
    dispatch_zk_verify, zk_verify_base_gas, ZkPrecompileError, ZK_VERIFY_GAS,
    ZK_VERIFY_PAYABLE_SELECTORS,
};
