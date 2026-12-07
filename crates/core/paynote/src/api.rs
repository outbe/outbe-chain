//! Cross-module API for the PayNote pool.
//!
//! Rust surface for other modules: the statements a spend proof binds and the
//! read-only state of the pool. A spend itself goes through `IPayNote.settle` or
//! `IPayNote.withdraw`.
//!
//! Callers depend on this module, not on [`crate::runtime`] or
//! [`crate::state`]-level internals.

use alloy_primitives::B256;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;

use crate::schema::PayNoteContract;

pub use crate::context::{settle_context, transfer_context, withdraw_context};

/// Whether `root` is inside the acceptance window. Useful for pre-flighting a
/// spend before committing to the gas of full verification.
pub fn is_known_root(storage: &StorageHandle<'_>, root: B256) -> Result<bool> {
    let paynote: PayNoteContract<'_> = storage.contract();
    Ok(paynote.recent_roots.read_all()?.contains(&root))
}

/// Whether `nullifier` has already been spent.
pub fn is_spent(storage: &StorageHandle<'_>, nullifier: B256) -> Result<bool> {
    let paynote: PayNoteContract<'_> = storage.contract();
    paynote.spent_nullifiers.read(&nullifier)
}
