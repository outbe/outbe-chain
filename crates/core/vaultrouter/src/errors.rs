//! Error types for the vaultrouter precompile.
//!
//! A variant with a matching custom error in `IVaultRouter.sol` reverts with that
//! error's ABI encoding: its selector, then its fields. A variant with no declared
//! Solidity error reverts with a string message.

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolError;
use outbe_primitives::error::PrecompileError;
use thiserror::Error;

use crate::precompile::IVaultRouter;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum VaultRouterError {
    #[error("vault action not found: {0}")]
    VaultActionNotFound(U256),
    #[error("vault action index inconsistent: {0}")]
    VaultActionIndexInconsistent(U256),
    #[error("invalid vault action")]
    InvalidVaultAction,
    #[error("ERC20 operation failed or returned malformed data")]
    TokenOperationFailed,
    #[error("zero address")]
    ZeroAddress,
    #[error("invalid stablecoin source")]
    InvalidStablecoinSource,
    #[error("invalid stablecoin target")]
    InvalidStablecoinTarget,
    #[error("reserve vault not configured")]
    ReserveVaultNotConfigured,
    #[error("reserve vault already added")]
    ReserveVaultAlreadyAdded,
    #[error("reserve vault not found")]
    ReserveVaultNotFound,
    #[error("reserve vault has router shares: vault={vault}, shares={shares}")]
    ReserveVaultHasShares { vault: Address, shares: U256 },
    #[error("reserve vault owner not renounced: {0}")]
    ReserveVaultOwnerNotRenounced(Address),
    #[error("stablecoin source not found")]
    StablecoinSourceNotFound,
    #[error("stablecoin target not found")]
    StablecoinTargetNotFound,
    #[error("insufficient shares for withdraw: available={available}, required={required}")]
    InsufficientSharesForWithdraw { available: U256, required: U256 },
    #[error("token bundle receiver is not a deployed contract")]
    ReceiverNotDeployed,
    #[error("undecodable sub-call return: {0}")]
    UndecodableReturn(&'static str),
    #[error("same vault rebalance")]
    SameVaultRebalance,
    #[error("invalid rebalance amount")]
    InvalidRebalanceAmount,
    #[error("rebalance vault not registered: {0}")]
    RebalanceVaultNotRegistered(Address),
    #[error("rebalance input exceeds max: required={required}, max_amount_to={max_amount_to}")]
    RebalanceInputExceedsMax { required: U256, max_amount_to: U256 },
    #[error("unsupported asset decimals: {0}")]
    UnsupportedAssetDecimals(u8),
    #[error("{0} undecodable")]
    RouterCallUndecodable(&'static str),
    #[error("index out of bounds")]
    IndexOutOfBounds,
}

/// Reverts with the ABI encoding of a declared `IVaultRouter` error.
fn revert_with<E: SolError>(error: E) -> PrecompileError {
    PrecompileError::RevertBytes(Bytes::from(error.abi_encode()))
}

impl From<VaultRouterError> for PrecompileError {
    fn from(err: VaultRouterError) -> Self {
        use IVaultRouter as I;
        match err {
            VaultRouterError::VaultActionNotFound(proposal_id) => {
                revert_with(I::VaultActionNotFound {
                    proposalId: proposal_id,
                })
            }
            VaultRouterError::VaultActionIndexInconsistent(proposal_id) => {
                revert_with(I::VaultActionIndexInconsistent {
                    proposalId: proposal_id,
                })
            }
            VaultRouterError::InvalidVaultAction => revert_with(I::InvalidVaultAction {}),
            VaultRouterError::TokenOperationFailed => revert_with(I::TokenOperationFailed {}),
            VaultRouterError::InvalidStablecoinSource => revert_with(I::InvalidStablecoinSource {}),
            VaultRouterError::InvalidStablecoinTarget => revert_with(I::InvalidStablecoinTarget {}),
            VaultRouterError::ReserveVaultNotConfigured => {
                revert_with(I::ReserveVaultNotConfigured {})
            }
            VaultRouterError::ReserveVaultAlreadyAdded => {
                revert_with(I::ReserveVaultAlreadyAdded {})
            }
            VaultRouterError::ReserveVaultNotFound => revert_with(I::ReserveVaultNotFound {}),
            VaultRouterError::ReserveVaultHasShares { vault, shares } => {
                revert_with(I::ReserveVaultHasShares { vault, shares })
            }
            VaultRouterError::ReserveVaultOwnerNotRenounced(current_owner) => {
                revert_with(I::ReserveVaultOwnerNotRenounced {
                    currentOwner: current_owner,
                })
            }
            VaultRouterError::StablecoinSourceNotFound => {
                revert_with(I::StablecoinSourceNotFound {})
            }
            VaultRouterError::StablecoinTargetNotFound => {
                revert_with(I::StablecoinTargetNotFound {})
            }
            VaultRouterError::InsufficientSharesForWithdraw {
                available,
                required,
            } => revert_with(I::InsufficientSharesForWithdraw {
                availableShares: available,
                requiredShares: required,
            }),
            VaultRouterError::SameVaultRebalance => revert_with(I::SameVaultRebalance {}),
            VaultRouterError::InvalidRebalanceAmount => revert_with(I::InvalidRebalanceAmount {}),
            VaultRouterError::RebalanceVaultNotRegistered(vault) => {
                revert_with(I::RebalanceVaultNotRegistered { vault })
            }
            VaultRouterError::RebalanceInputExceedsMax {
                required,
                max_amount_to,
            } => revert_with(I::RebalanceInputExceedsMax {
                requiredMinor: required,
                maxAssetsToMinor: max_amount_to,
            }),
            VaultRouterError::UnsupportedAssetDecimals(decimals) => {
                revert_with(I::UnsupportedAssetDecimals { decimals })
            }
            VaultRouterError::ZeroAddress => revert_with(I::ZeroAddress {}),
            VaultRouterError::ReceiverNotDeployed => revert_with(I::ReceiverNotDeployed {}),
            VaultRouterError::UndecodableReturn(value) => revert_with(I::UndecodableReturn {
                value: value.to_string(),
            }),
            VaultRouterError::RouterCallUndecodable(value) => {
                revert_with(I::RouterCallUndecodable {
                    value: value.to_string(),
                })
            }
            VaultRouterError::IndexOutOfBounds => revert_with(I::IndexOutOfBounds {}),
        }
    }
}

/// Why a right's settlement quote or payment failed: asset acceptance, conversion,
/// or the token transfer into the reserve vault.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum SettlementError {
    #[error("assetVaultsCount undecodable")]
    AssetVaultsCount,
    #[error("settlement asset {asset} has no registered vault")]
    AssetNotRegistered { asset: Address },
    #[error("settlement asset currency {iso_code} does not match the right")]
    CurrencyMismatch { iso_code: u16 },
    #[error("settlement asset decimals undecodable")]
    AssetDecimals,
    #[error("settlement asset isoCode undecodable")]
    AssetIsoCode,
    #[error("{0}")]
    Rounding(#[source] outbe_core_common::settlement::RoundingError),
    #[error("oracle nominal unavailable")]
    OracleUnavailable,
    #[error("VWAP snapshot {authorized:#x} does not match the required {required:#x}")]
    SnapshotMismatch { authorized: U256, required: U256 },
    #[error("settlement token moved an unexpected amount")]
    AmountMismatch,
    #[error("payer allowance or balance is below the amount cap")]
    InsufficientFunds,
    #[error("settlement cost is above the amount cap")]
    CostAboveCap,
    #[error("payment of {paid} is not the settlement cost of {required}")]
    CostMismatch { paid: U256, required: U256 },
    #[error("settlement takes no extra data")]
    UnexpectedData,
}

impl From<SettlementError> for PrecompileError {
    fn from(error: SettlementError) -> Self {
        use IVaultRouter as I;
        match error {
            SettlementError::AssetVaultsCount => revert_with(I::AssetVaultsCount {}),
            SettlementError::AssetNotRegistered { asset } => {
                revert_with(I::AssetNotRegistered { asset })
            }
            SettlementError::CurrencyMismatch { iso_code } => {
                revert_with(I::CurrencyMismatch { isoCode: iso_code })
            }
            SettlementError::AssetDecimals => revert_with(I::AssetDecimals {}),
            SettlementError::AssetIsoCode => revert_with(I::AssetIsoCode {}),
            SettlementError::Rounding(reason) => revert_with(I::Rounding {
                reason: reason.to_string(),
            }),
            SettlementError::OracleUnavailable => revert_with(I::OracleUnavailable {}),
            SettlementError::SnapshotMismatch {
                authorized,
                required,
            } => revert_with(I::SnapshotMismatch {
                authorized,
                required,
            }),
            SettlementError::AmountMismatch => revert_with(I::AmountMismatch {}),
            SettlementError::InsufficientFunds => revert_with(I::InsufficientFunds {}),
            SettlementError::CostAboveCap => revert_with(I::CostAboveCap {}),
            SettlementError::CostMismatch { paid, required } => {
                revert_with(I::CostMismatch { paid, required })
            }
            SettlementError::UnexpectedData => revert_with(I::UnexpectedSettlementData {}),
        }
    }
}
