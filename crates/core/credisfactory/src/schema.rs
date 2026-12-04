//! Storage schema of the CredisFactory: the Credis reservations.

use alloy_primitives::{Address, U256};
use outbe_core_common::series_id::SeriesId;
use outbe_macros::{contract, storage_record, storage_schema};
use outbe_system_common::addresses::CREDIS_FACTORY_ADDRESS;

/// One Credis reservation of a CCA. It fixes every term of its Credis. The factory holds its
/// escrow: `amount_minor` of `asset` from the vault, `collateral_minor` of native COEN from the
/// CCA and, once `payer` is set, the payment of `amount_minor` of `asset`. A zero `asset` means
/// the slot is empty.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[storage_record(exists_field = asset)]
pub struct CredisReservation {
    #[key]
    pub id: U256,
    #[attribute(order = 0)]
    pub asset: Address,
    /// In the minor units of `asset`.
    #[attribute(order = 1)]
    pub amount_minor: U256,
    /// The main account. It becomes the owner of the Credis.
    #[attribute(order = 2)]
    pub owner: Address,
    /// The account that made the reservation.
    #[attribute(order = 3)]
    pub cca: Address,
    #[attribute(order = 4)]
    pub expires_at: u64,
    /// The COEN quantity in native units (18 decimals): the COEN of the CCA in the escrow, and
    /// the collateral of the Credis at the issue.
    #[attribute(order = 5)]
    pub collateral_minor: U256,
    #[attribute(order = 6)]
    pub snapshot_id: U256,
    /// COEN/`reference_currency` VWAP at the reservation (scale `1e6`).
    #[attribute(order = 7)]
    pub entry_price_minor: U256,
    /// The call price of the series (scale `1e6`).
    #[attribute(order = 8)]
    pub call_price_minor: U256,
    #[attribute(order = 9)]
    pub policy_rate: U256,
    #[attribute(order = 10)]
    pub issuance_currency: u16,
    #[attribute(order = 11)]
    pub asset_decimals: u8,
    #[attribute(order = 12)]
    pub reference_currency: u16,
    /// The UTC day of the reservation in its currencies.
    #[attribute(order = 13)]
    pub series_id: SeriesId,
    /// The UTC hour of the reservation, 0-23.
    #[attribute(order = 14)]
    pub sub_series: u8,
    #[attribute(order = 15)]
    pub call_start_day: u32,
    #[attribute(order = 16)]
    pub call_window_seconds: u32,
    #[attribute(order = 17)]
    pub call_threshold_seconds: u32,
    #[attribute(order = 18)]
    pub call_notice_period_seconds: u32,
    /// The account of the CCA that gets the payment.
    #[attribute(order = 19)]
    pub cca_receiver: Address,
    /// The account of the card issuer that gets the amount of the vault.
    #[attribute(order = 20)]
    pub omnibus: Address,
    /// The sender of `fundCredisReservation`. Zero while the escrow holds no payment.
    #[attribute(order = 21)]
    pub payer: Address,
}

/// EVM storage layout of the CredisFactory precompile.
#[storage_schema]
#[contract(addr = CREDIS_FACTORY_ADDRESS)]
pub struct CredisFactoryContract {
    /// The id of the last reservation. It grows by one, and no id is used again.
    #[attribute(order = 0)]
    pub reservation_nonce: outbe_primitives::storage::dsl::Value<U256>,

    #[attribute(order = 1)]
    pub reservations: outbe_primitives::storage::dsl::Map<U256, CredisReservation>,
}
