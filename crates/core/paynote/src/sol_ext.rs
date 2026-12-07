//! ABI interfaces for outbound sub-calls.
//!
//! The PayNote runtime calls these interfaces through `StorageHandle::call`.
//! The inbound ABI of the precompile is not here. It is in
//! `precompile.rs::IPayNote`.

use alloy_sol_types::sol;

sol!("../../../contracts/tokens/src/interfaces/IERC20.sol");

pub(crate) use outbe_vaultrouter::settlement::IPayNoteSettlementReceiver;

sol! {
    interface IERC165 {
        function supportsInterface(bytes4 interfaceId) external view returns (bool);
    }
}
