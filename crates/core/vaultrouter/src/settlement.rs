//! Settlement pricing that Nod, Gem and Intex share, and the payment Credis collects too.
//! The asset must have a vault and carry one of the right's two currencies. The cost is
//! floored once into the asset's minor units. The vault router takes the payment directly
//! from the payer into the reserve vault. A `settleWithPayNote` payment goes through the
//! factory instead: the payer approves the factory, not the vault router.

use alloy_primitives::{Address, U256};
use alloy_sol_types::SolCall;
use outbe_core_common::settlement::{settlement_cost_units, PaymentCurrency};
use outbe_oracle::api::{settlement_fx_rates, VwapSnapshotId};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::VAULT_ROUTER_ADDRESS;

pub use outbe_core_common::settlement::{SettlementCost, SettlementPayment};

pub use crate::errors::SettlementError;

use crate::errors::VaultRouterError;
use crate::precompile::IVaultRouter;
use crate::runtime::calls::{erc20_approve, erc20_balance_of, erc20_transfer_from};
use crate::sol_ext::{IReferenceCurrency, IERC20};

pub use crate::sol_ext::IPayNoteSettlementReceiver;

/// ERC-165 id of `IPayNoteSettlementReceiver`: the selector of its one function.
pub const PAYNOTE_SETTLEMENT_RECEIVER_INTERFACE_ID: [u8; 4] =
    IPayNoteSettlementReceiver::settleWithPayNoteCall::SELECTOR;

/// The `supportsInterface` answer of a factory that the PayNote pool can settle.
pub fn supports_settlement_interface(interface_id: [u8; 4]) -> bool {
    interface_id == outbe_core_common::erc::ERC165_INTERFACE_ID
        || interface_id == PAYNOTE_SETTLEMENT_RECEIVER_INTERFACE_ID
}

/// The two currencies of a right: what its values are stated in, and what gates it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Currencies {
    pub issuance: u16,
    pub reference: u16,
}

/// What a settlement charges in one asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    /// ISO 4217 code the payment is denominated in.
    pub settlement_currency: u16,
    pub payment_minor: U256,
    /// The VWAP snapshot an issuance-currency payment converts at.
    pub snapshot: Option<VwapSnapshotId>,
}

impl Quote {
    /// The snapshot id a payment must name; zero on the reference rail.
    pub fn snapshot_id(&self) -> U256 {
        self.snapshot.map_or(U256::ZERO, VwapSnapshotId::to_u256)
    }

    /// Rejects an issuance-rail payment authorized for any snapshot but the required one.
    pub fn require_snapshot(&self, authorized: U256) -> Result<()> {
        match self.snapshot.map(VwapSnapshotId::to_u256) {
            Some(required) if required != authorized => Err(SettlementError::SnapshotMismatch {
                authorized,
                required,
            }
            .into()),
            _ => Ok(()),
        }
    }

    pub fn require_within_cap(&self, cap: U256) -> Result<()> {
        if self.payment_minor > cap {
            return Err(SettlementError::CostAboveCap.into());
        }
        Ok(())
    }

    /// Rejects a payment that is not exactly the cost. A `settleWithPayNote` payer
    /// offers a fixed amount, and the factory takes all of it.
    pub fn require_exact(&self, paid: U256) -> Result<()> {
        require_exact(paid, self.payment_minor)
    }
}

/// Rejects a fixed payment of `paid` for a settlement that costs `required`.
pub fn require_exact(paid: U256, required: U256) -> Result<()> {
    if paid != required {
        return Err(SettlementError::CostMismatch { paid, required }.into());
    }
    Ok(())
}

/// Rejects the extra data of a `settleWithPayNote` call that takes none.
pub fn require_no_data(data: &[u8]) -> Result<()> {
    if !data.is_empty() {
        return Err(SettlementError::UnexpectedData.into());
    }
    Ok(())
}

/// Prices `cost` in `asset`. The reference currency matches first, so a
/// single-currency right takes the no-rate branch.
pub fn quote(
    storage: &StorageHandle<'_>,
    asset: Address,
    currencies: Currencies,
    cost: &SettlementCost,
) -> Result<Quote> {
    let currency = accept_payment_asset(storage, asset, currencies)?;
    let asset_decimals = decimals(storage, asset)?;
    let (rate, snapshot) = currency.conversion(|| -> Result<_> {
        let fx = settlement_fx_rates(storage.clone(), currencies.issuance, currencies.reference)?
            .ok_or(SettlementError::OracleUnavailable)?;
        let rate = (
            fx.issuance_currency_vwap_minor,
            fx.reference_currency_vwap_minor,
        );
        Ok((rate, fx.snapshot))
    })?;
    let payment_minor =
        settlement_cost_units(cost, rate, asset_decimals).map_err(SettlementError::Rounding)?;
    let settlement_currency = match currency {
        PaymentCurrency::Reference => currencies.reference,
        PaymentCurrency::Issuance => currencies.issuance,
    };
    Ok(Quote {
        settlement_currency,
        payment_minor,
        snapshot,
    })
}

/// Rejects a payer whose allowance to the vault router or balance is below `cap`.
pub fn require_funds(
    storage: &StorageHandle<'_>,
    payer: Address,
    asset: Address,
    cap: U256,
) -> Result<()> {
    if allowance(storage, asset, payer, VAULT_ROUTER_ADDRESS)? < cap
        || balance_of(storage, asset, payer)? < cap
    {
        return Err(SettlementError::InsufficientFunds.into());
    }
    Ok(())
}

/// Asks the vault router to take exactly `amount` of `asset` directly from `payer` and to
/// deposit it into the reserve vault. The calling factory must be a registered stablecoin
/// source, and `payer` must approve the vault router. A factory names only its own caller
/// as `payer`. A zero `amount` moves nothing and emits nothing.
pub fn collect(
    storage: &StorageHandle<'_>,
    payer: Address,
    asset: Address,
    amount: U256,
) -> Result<()> {
    if amount.is_zero() {
        return Ok(());
    }
    crate::api::deposit_from(storage, payer, asset, amount).map(|_| ())
}

/// Takes exactly `amount` of `asset` from `payer` into `factory`, the calling factory, and
/// deposits it from there into the reserve vault. `payer` must approve `factory`: this is the
/// payment of `settleWithPayNote`, where the factory names only its own caller as `payer`.
/// The factory keeps nothing. It must be a registered stablecoin source. A zero `amount`
/// moves nothing and emits nothing.
pub fn collect_approved(
    storage: &StorageHandle<'_>,
    factory: Address,
    payer: Address,
    asset: Address,
    amount: U256,
) -> Result<()> {
    if amount.is_zero() {
        return Ok(());
    }
    // A factory can hold funds of its own. A token that moves less than `amount` must not
    // make the factory pay the difference out of them.
    let before = erc20_balance_of(storage, asset, factory)?;
    erc20_transfer_from(storage, asset, payer, factory, amount)?;
    if erc20_balance_of(storage, asset, factory)?.checked_sub(before) != Some(amount) {
        return Err(SettlementError::AmountMismatch.into());
    }
    // The router pulls exactly `amount` or reverts, so no allowance stays after the call.
    erc20_approve(storage, asset, VAULT_ROUTER_ADDRESS, amount)?;
    crate::api::deposit_from(storage, factory, asset, amount).map(|_| ())
}

/// Which of the right's currencies `asset` is denominated in. Registration is checked
/// first, so an unregistered asset need not implement `isoCode()` at all.
fn accept_payment_asset(
    storage: &StorageHandle<'_>,
    asset: Address,
    currencies: Currencies,
) -> Result<PaymentCurrency> {
    let ret = storage.staticcall(
        VAULT_ROUTER_ADDRESS,
        IVaultRouter::assetVaultsCountCall { asset }
            .abi_encode()
            .into(),
    )?;
    let vaults = IVaultRouter::assetVaultsCountCall::abi_decode_returns(&ret)
        .map_err(|_| SettlementError::AssetVaultsCount)?;
    if vaults.is_zero() {
        return Err(SettlementError::AssetNotRegistered { asset }.into());
    }
    let ret = storage.staticcall(
        asset,
        IReferenceCurrency::isoCodeCall {}.abi_encode().into(),
    )?;
    let iso_code = IReferenceCurrency::isoCodeCall::abi_decode_returns(&ret)
        .map_err(|_| SettlementError::AssetIsoCode)?;
    if iso_code == currencies.reference {
        return Ok(PaymentCurrency::Reference);
    }
    if iso_code == currencies.issuance {
        return Ok(PaymentCurrency::Issuance);
    }
    Err(SettlementError::CurrencyMismatch { iso_code }.into())
}

fn decimals(storage: &StorageHandle<'_>, asset: Address) -> Result<u8> {
    let ret = storage.staticcall(asset, IERC20::decimalsCall {}.abi_encode().into())?;
    IERC20::decimalsCall::abi_decode_returns(&ret)
        .map_err(|_| SettlementError::AssetDecimals.into())
}

fn allowance(
    storage: &StorageHandle<'_>,
    asset: Address,
    owner: Address,
    spender: Address,
) -> Result<U256> {
    let ret = storage.staticcall(
        asset,
        IERC20::allowanceCall { owner, spender }.abi_encode().into(),
    )?;
    IERC20::allowanceCall::abi_decode_returns(&ret)
        .map_err(|_| VaultRouterError::TokenOperationFailed.into())
}

fn balance_of(storage: &StorageHandle<'_>, asset: Address, account: Address) -> Result<U256> {
    let ret = storage.staticcall(asset, IERC20::balanceOfCall { account }.abi_encode().into())?;
    IERC20::balanceOfCall::abi_decode_returns(&ret)
        .map_err(|_| VaultRouterError::TokenOperationFailed.into())
}
