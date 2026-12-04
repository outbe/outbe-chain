//! Error types for the CredisFactory precompile.

use crate::precompile::ICredisFactory;
use alloy_primitives::{Bytes, U256};
use alloy_sol_types::SolError;
use outbe_primitives::error::PrecompileError;
use thiserror::Error;

/// Errors that the CredisFactory runtime returns.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CredisFactoryError {
    #[error("settlement amount is zero")]
    InvalidAmount,
    #[error("reservation not found")]
    CredisReservationNotFound,
    #[error("reservation expired")]
    CredisReservationExpired,
    #[error("only the Credis owner of the reservation can issue it")]
    CredisReservationOwnerMismatch,
    #[error("amount must be positive")]
    ZeroIssueTerm,
    #[error("Credis owner is zero")]
    InvalidOwner,
    #[error("Credis already exists")]
    CredisAlreadyExists,
    #[error("Credis is closed")]
    CredisClosed,
    #[error("payment is below the fee accrued since the last settlement")]
    PaymentBelowFee,
    #[error("Credis is not called")]
    NotCalled,
    #[error("Credis is not Issued")]
    CredisNotIssued,
    #[error("settlement deadline has not passed")]
    SettlementDeadlineNotPassed,
    #[error("settlement deadline has passed")]
    SettlementDeadlinePassed,
    #[error("Credis has no outstanding amount")]
    NothingOutstanding,
    #[error("only the Credis owner can forfeit it")]
    NotCredisOwner,
    #[error("Credis cannot be forfeited in its issue block")]
    CannotForfeitInIssueBlock,
    #[error("Credis cannot be fully settled in its issue block")]
    CannotFullySettleInIssueBlock,
    #[error("settlement asset not allowed")]
    SettlementAssetNotAllowed,
    #[error("payoff overflow")]
    PayoffOverflow,
    #[error("asset decimals undecodable")]
    AssetDecimalsUndecodable,
    #[error("asset currency undecodable")]
    AssetCurrencyUndecodable,
    #[error("asset metadata changed")]
    AssetMetadataChanged,
    #[error("Credis changed during issuance")]
    CredisChangedDuringIssuance,
    #[error("collateral increased")]
    CollateralIncreased,
    #[error("collateral release mismatch")]
    CollateralReleaseMismatch,
    #[error("Credis changed during payment")]
    CredisChangedDuringPayment,
    #[error("forfeiture collateral mismatch")]
    ForfeitureCollateralMismatch,
    #[error("zero address")]
    ZeroAddress,
    #[error("asset has no code")]
    InvalidAsset,
    #[error("unsupported asset decimals")]
    UnsupportedAssetDecimals,
    #[error("no COEN price in the issuance currency")]
    CollateralPriceUnavailable,
    #[error("no COEN price in the reference currency")]
    ReferencePriceUnavailable,
    #[error("policy rate too old")]
    PolicyRateTooOld,
    #[error("timestamp overflow")]
    TimestampOverflow,
    #[error("reservation id overflow")]
    CredisReservationIdOverflow,
    #[error("value {sent} is below the COEN quantity {required}")]
    CollateralValueTooLow { required: U256, sent: U256 },
    #[error("value {sent} is not the collateral {required}")]
    CollateralValueMismatch { required: U256, sent: U256 },
    #[error("reservation already holds a payment")]
    CredisReservationAlreadyFunded,
    #[error("only the CCA of the reservation can cancel it until it expires")]
    NotCredisReservationCca,
    #[error("asset token call failed")]
    TokenCallFailed,
    #[error("asset transfer amount mismatch")]
    TransferAmountMismatch,
}

fn revert_with<E: SolError>(error: E) -> PrecompileError {
    PrecompileError::RevertBytes(Bytes::from(error.abi_encode()))
}

impl From<CredisFactoryError> for PrecompileError {
    fn from(err: CredisFactoryError) -> Self {
        use ICredisFactory as I;
        match err {
            CredisFactoryError::InvalidAmount => revert_with(I::InvalidAmount {}),
            CredisFactoryError::CredisReservationNotFound => {
                revert_with(I::CredisReservationNotFound {})
            }
            CredisFactoryError::CredisReservationExpired => {
                revert_with(I::CredisReservationExpired {})
            }
            CredisFactoryError::CredisReservationOwnerMismatch => {
                revert_with(I::CredisReservationOwnerMismatch {})
            }
            CredisFactoryError::ZeroIssueTerm => revert_with(I::ZeroIssueTerm {}),
            CredisFactoryError::InvalidOwner => revert_with(I::InvalidOwner {}),
            CredisFactoryError::CredisAlreadyExists => revert_with(I::CredisAlreadyExists {}),
            CredisFactoryError::CredisClosed => revert_with(I::CredisClosed {}),
            CredisFactoryError::PaymentBelowFee => revert_with(I::PaymentBelowFee {}),
            CredisFactoryError::NotCalled => revert_with(I::NotCalled {}),
            CredisFactoryError::CredisNotIssued => revert_with(I::CredisNotIssued {}),
            CredisFactoryError::SettlementDeadlineNotPassed => {
                revert_with(I::SettlementDeadlineNotPassed {})
            }
            CredisFactoryError::SettlementDeadlinePassed => {
                revert_with(I::SettlementDeadlinePassed {})
            }
            CredisFactoryError::NothingOutstanding => revert_with(I::NothingOutstanding {}),
            CredisFactoryError::NotCredisOwner => revert_with(I::NotCredisOwner {}),
            CredisFactoryError::CannotFullySettleInIssueBlock => {
                revert_with(I::CannotFullySettleInIssueBlock {})
            }
            CredisFactoryError::SettlementAssetNotAllowed => {
                revert_with(I::SettlementAssetNotAllowed {})
            }
            CredisFactoryError::CannotForfeitInIssueBlock => {
                revert_with(I::CannotForfeitInIssueBlock {})
            }
            CredisFactoryError::PayoffOverflow => revert_with(I::PayoffOverflow {}),
            CredisFactoryError::AssetDecimalsUndecodable => {
                revert_with(I::AssetDecimalsUndecodable {})
            }
            CredisFactoryError::AssetCurrencyUndecodable => {
                revert_with(I::AssetCurrencyUndecodable {})
            }
            CredisFactoryError::AssetMetadataChanged => revert_with(I::AssetMetadataChanged {}),
            CredisFactoryError::CredisChangedDuringIssuance => {
                revert_with(I::CredisChangedDuringIssuance {})
            }
            CredisFactoryError::CollateralIncreased => revert_with(I::CollateralIncreased {}),
            CredisFactoryError::CollateralReleaseMismatch => {
                revert_with(I::CollateralReleaseMismatch {})
            }
            CredisFactoryError::CredisChangedDuringPayment => {
                revert_with(I::CredisChangedDuringPayment {})
            }
            CredisFactoryError::ForfeitureCollateralMismatch => {
                revert_with(I::ForfeitureCollateralMismatch {})
            }
            CredisFactoryError::ZeroAddress => revert_with(I::ZeroAddress {}),
            CredisFactoryError::InvalidAsset => revert_with(I::InvalidAsset {}),
            CredisFactoryError::UnsupportedAssetDecimals => {
                revert_with(I::UnsupportedAssetDecimals {})
            }
            CredisFactoryError::CollateralPriceUnavailable => {
                revert_with(I::CollateralPriceUnavailable {})
            }
            CredisFactoryError::ReferencePriceUnavailable => {
                revert_with(I::ReferencePriceUnavailable {})
            }
            CredisFactoryError::PolicyRateTooOld => revert_with(I::PolicyRateTooOld {}),
            CredisFactoryError::TimestampOverflow => revert_with(I::TimestampOverflow {}),
            CredisFactoryError::CredisReservationIdOverflow => {
                revert_with(I::CredisReservationIdOverflow {})
            }
            CredisFactoryError::CollateralValueTooLow { required, sent } => {
                revert_with(I::CollateralValueTooLow { required, sent })
            }
            CredisFactoryError::CollateralValueMismatch { required, sent } => {
                revert_with(I::CollateralValueMismatch { required, sent })
            }
            CredisFactoryError::CredisReservationAlreadyFunded => {
                revert_with(I::CredisReservationAlreadyFunded {})
            }
            CredisFactoryError::NotCredisReservationCca => {
                revert_with(I::NotCredisReservationCca {})
            }
            CredisFactoryError::TokenCallFailed => revert_with(I::TokenCallFailed {}),
            CredisFactoryError::TransferAmountMismatch => revert_with(I::TransferAmountMismatch {}),
        }
    }
}
