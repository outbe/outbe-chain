//! Shared two-step admin transfer helpers for native precompile registries.

use alloy_primitives::Address;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_primitives::storage::Slot;

/// Verifies `caller` is the current non-zero admin and returns that address.
pub fn require_admin<E: Into<PrecompileError>>(
    admin: &Slot<'_, Address>,
    caller: Address,
    not_admin: E,
) -> Result<Address> {
    let current = admin.read()?;
    if current == Address::ZERO || caller != current {
        return Err(not_admin.into());
    }
    Ok(current)
}

/// Validates `new_admin` is non-zero and writes it to `pending_admin`.
pub fn stage_pending_admin<E: Into<PrecompileError>>(
    pending_admin: &Slot<'_, Address>,
    new_admin: Address,
    zero_address: E,
) -> Result<()> {
    if new_admin == Address::ZERO {
        return Err(zero_address.into());
    }
    pending_admin.write(new_admin)
}

/// Completes a two-step admin transfer if `caller` matches `pending_admin`, returning the new admin.
pub fn complete_admin_transfer<E: Into<PrecompileError>>(
    admin: &Slot<'_, Address>,
    pending_admin: &Slot<'_, Address>,
    caller: Address,
    not_admin: E,
) -> Result<Address> {
    let pending = pending_admin.read()?;
    if pending == Address::ZERO || caller != pending {
        return Err(not_admin.into());
    }
    admin.write(pending)?;
    pending_admin.write(Address::ZERO)?;
    Ok(pending)
}

/// Generates `initiate_admin_transfer` and `accept_admin_transfer` methods on a precompile
/// contract struct that has `storage`, `admin`, `pending_admin`, and `emit(...)`.
#[macro_export]
macro_rules! impl_two_step_admin_transfer {
    (
        not_admin: $not_admin:expr,
        zero_address: $zero_address:expr,
        initiated_event: $($initiated:ident)::+,
        completed_event: $($completed:ident)::+ $(,)?
    ) => {
        pub fn initiate_admin_transfer(
            &mut self,
            caller: ::alloy_primitives::Address,
            new_admin: ::alloy_primitives::Address,
        ) -> ::outbe_primitives::error::Result<()> {
            let from = $crate::admin_transfer::require_admin(&self.admin, caller, $not_admin)?;
            let storage = self.storage.clone();
            storage.with_checkpoint(|| {
                $crate::admin_transfer::stage_pending_admin(
                    &self.pending_admin,
                    new_admin,
                    $zero_address,
                )?;
                self.emit($($initiated)::+ { from, to: new_admin })
            })
        }

        pub fn accept_admin_transfer(
            &mut self,
            caller: ::alloy_primitives::Address,
        ) -> ::outbe_primitives::error::Result<()> {
            let storage = self.storage.clone();
            storage.with_checkpoint(|| {
                let new_admin = $crate::admin_transfer::complete_admin_transfer(
                    &self.admin,
                    &self.pending_admin,
                    caller,
                    $not_admin,
                )?;
                self.emit($($completed)::+ { newAdmin: new_admin })
            })
        }
    };
}
