//! PayNote — shielded ERC20 note pool (`0x…1019`).
//!
//! A **deposit** does these steps:
//! 1. The pool pulls the ERC20 from the caller and keeps it.
//! 2. It appends an ordinary note to a depth-32 incremental Merkle tree, under
//!    the note serial the depositor supplies.
//!
//! The runtime derives the commitment from the transfer it actually performed.
//! The circuit binds the asset in the *commitment*, not in the serial, so that
//! the pool can do this. The binding also prevents a depositor from funding a
//! note in a cheap token and spending it as an expensive one.
//!
//! A **spend** consumes the frozen `outbe.paynote` UltraHonkKeccak proof.
//! The proof:
//! - proves membership under an accepted root.
//! - publishes a nullifier.
//! - for a partial spend, publishes the deterministic change commitment.
//!
//! Notes are bearer instruments: spend authority is knowledge of the note spend
//! key, not an address. The proof's `context` word binds what the spend pays.
//!
//! A **settlement** is `IPayNote.settle`. The proof binds a receiver contract, an
//! entity id and extra data through [`api::settle_context`]. The pool approves
//! the receiver for the spent amount and calls its
//! `ISettlementReceiver.settle`. The receiver pulls the amount
//! and settles the entity, or reverts the whole spend. Any contract that answers
//! the ERC-165 probe for that interface can be a receiver.
//!
//! A **withdrawal** is `IPayNote.withdraw`. The proof binds a
//! recipient through [`api::withdraw_context`]. The pool pays the spent amount
//! to that recipient, as the ERC20 of the note or as native COEN.
//!
//! A settlement or a withdrawal takes only an ordinary note. The recipient of
//! a transfer calls `IPayNote.completePayNoteTransfer` first.
//!
//! A **transfer** pays another party without sharing a key.
//! `IPayNote.transferPayNote` turns all or part of a note into a locked note
//! for the recipient's public key. That public key is the note serial of a key
//! the recipient holds. The recipient resolves the locked note with
//! `IPayNote.completePayNoteTransfer`. To accept, they resolve it into a note of
//! their own. To decline, they resolve it into the sender's return serial.
//! After the 30-day timelock the sender may resolve it too.
//!
//! The recipient needs the note details to resolve the note. The sender
//! encrypts them to the recipient's view key and `IPayNote.transferPayNote` publishes
//! them in `PayNoteTransferred`, as an ERC-5564 announcement. The recipient scans
//! these events with [`client::open_announcement`]. The details do not let
//! anyone spend. The transfer proof binds the announcement, so a relayer cannot
//! replace it.
//!
//! A sender may attach their KYC to a transfer. The announcement then ends
//! with [`hash::kyc_commitment`], a salted commitment that the proof binds
//! like the rest of the announcement. The recipient learns the salt, so they
//! can check what the sender discloses to them and show it to a third party.
//!
//! NB: the pool does not verify the commitment yet. See
//! [`context::transfer_context`] for what the KYC proof will bind.
//!
//! # Address privacy
//!
//! The pool hides who owns a note. It cannot hide who sends a transaction.
//! Thus the two parties of a payment can still learn the address of each other:
//! - The recipient knows the locked commitment. They see the sender of the
//!   `transferPayNote` that created it.
//! - The sender chose `rho`, so they know the nullifier of the locked note.
//!   They see the sender of the transaction that resolves it.
//!
//! A wallet that hides both addresses follows these rules:
//! - The recipient publishes a [`client::ReceiverBundle`], never an address.
//!   They may register it under a handle (see [`registry`]). The entry names
//!   no account and the pool ignores the caller of `setPayNoteReceiver`, but that
//!   transaction still has a sender. Thus the recipient gives the signed call
//!   to another address, or sends it from one that nothing links to them.
//! - The sender deposits for themselves, then pays with `IPayNote.transferPayNote`.
//! - The holder never sends `transferPayNote`, `completePayNoteTransfer`,
//!   `mergePayNotes` or `withdraw` from their own account. They give the proof
//!   to any funded address, which sends it. The pool ignores the caller of
//!   these calls. The proof fixes the outcome and the recipient of a
//!   withdrawal, so the relayer can change neither.
//! - The recipient resolves the locked note first and spends the ordinary note
//!   later. The sender cannot compute the nullifier of that note.
//! - The recipient withdraws to a fresh address. Deposit and withdrawal amounts
//!   are public, so equal amounts close in time link the two ends.
//!
//! TODO: the pool does not pay the relayer. Bind a relayer and a fee in the
//! proof and pay the fee from the note. `withdraw` can carry both in the unused
//! slots of [`context::withdraw_context`]. `transferPayNote` can extend
//! [`context::transfer_context`]. `completePayNoteTransfer` and `mergePayNotes`
//! need new circuit versions.
//!
//! The hash/tree formulas mirror the frozen noir library `outbe-paynote-lib`.
//! The runtime operates over persistent EVM storage.
//!
//! Layout:
//! - [`hash`]: formula mirror.
//! - [`schema`]: frozen V1 storage table.
//! - [`runtime`]: transition core.
//! - [`api`]: cross-module surface.
//! - [`precompile`]: ABI dispatch, value policy, selector-sensitive gas.
//! - [`errors`]: domain errors.
//! - [`context`]: statement bound into a proof.
//! - [`client`]: off-chain membership witnesses and transfer announcements.
//! - [`registry`]: handle format and signed message of the `IPayNoteRegistry`
//!   interface, which the pool address also serves.

pub mod api;
pub mod client;
pub mod context;
pub mod errors;
pub use outbe_zk::paynote::{hash, Field};
pub mod precompile;
pub mod registry;
pub mod runtime;
pub mod schema;
mod sol_ext;
mod token;

#[cfg(any(test, feature = "test-utils"))]
pub mod test_support;

pub use runtime::PayNoteClaim;
pub use schema::PayNoteContract;

/// In-memory commitment tree for PayNote clients.
pub use outbe_zk::paynote::Tree as PayNoteTree;

#[cfg(test)]
mod tests;
