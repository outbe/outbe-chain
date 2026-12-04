//! ERC20 sub-calls for the assets of the escrow. For the token, `msg.sender` is the factory.

use alloy_primitives::{Address, U256};
use alloy_sol_types::SolCall;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;

use crate::errors::CredisFactoryError;
use crate::sol_ext::IERC20;

/// Move `amount` of `asset` from `from` to `to`. `from` must have approved the factory.
pub(crate) fn transfer_from(
    storage: &StorageHandle<'_>,
    asset: Address,
    from: Address,
    to: Address,
    amount: U256,
) -> Result<()> {
    call(
        storage,
        asset,
        IERC20::transferFromCall { from, to, amount },
    )
}

pub(crate) fn approve(
    storage: &StorageHandle<'_>,
    asset: Address,
    spender: Address,
    amount: U256,
) -> Result<()> {
    call(storage, asset, IERC20::approveCall { spender, amount })
}

/// Pay `amount` of `asset` from the escrow to `to`.
pub(crate) fn transfer(
    storage: &StorageHandle<'_>,
    asset: Address,
    to: Address,
    amount: U256,
) -> Result<()> {
    call(storage, asset, IERC20::transferCall { to, amount })
}

/// The call succeeds if it returns empty data or `true`. Some tokens return no data.
fn call<C: SolCall>(storage: &StorageHandle<'_>, asset: Address, call: C) -> Result<()> {
    let ret = storage.call(asset, U256::ZERO, call.abi_encode().into())?;
    if !ret.is_empty() && ret.as_ref() != U256::ONE.to_be_bytes::<32>() {
        return Err(CredisFactoryError::TokenCallFailed.into());
    }
    Ok(())
}
