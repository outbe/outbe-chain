//! Credis factory ABI: make, fund and cancel a reservation, issue against it, settle
//! repayments and let the owner forfeit.

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{SolCall, SolInterface};

use outbe_core_common::erc::ERC165_INTERFACE_ID;
use outbe_primitives::dispatch::{
    dispatch_call, mutate, mutate_payable, mutate_void, reject_value_unless_payable, view,
    PayableCallContext,
};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;

use crate::{credis_reservation, runtime};

#[allow(clippy::too_many_arguments)]
mod abi {
    alloy_sol_types::sol!("../../../contracts/precompiles/src/ICredisFactory.sol");
}
pub use abi::ICredisFactory;

/// Selectors on this precompile that accept native value. `createCredisReservation` takes
/// the COEN of the CCA, and `issueCredis` takes the collateral. The route table binds this
/// address to `ValuePolicy::Payable`.
pub const PAYABLE_SELECTORS: &[[u8; 4]] = &[
    ICredisFactory::createCredisReservationCall::SELECTOR,
    ICredisFactory::issueCredisCall::SELECTOR,
];

pub fn dispatch(
    storage: StorageHandle<'_>,
    data: &[u8],
    caller: Address,
    value: U256,
) -> Result<Bytes> {
    reject_value_unless_payable(data, PAYABLE_SELECTORS, &value)?;
    dispatch_call(
        data,
        ICredisFactory::ICredisFactoryCalls::abi_decode,
        |call| {
            use ICredisFactory::ICredisFactoryCalls::*;
            match call {
                createCredisReservation(c) => mutate_payable(
                    &storage,
                    c,
                    PayableCallContext {
                        selectors: PAYABLE_SELECTORS,
                        sender: caller,
                        value,
                    },
                    |sender, c, value| {
                        credis_reservation::create_credis_reservation(
                            storage.clone(),
                            sender,
                            c,
                            value,
                        )
                    },
                ),
                fundCredisReservation(c) => mutate_void(&storage, c, caller, |sender, c| {
                    credis_reservation::fund_credis_reservation(
                        storage.clone(),
                        sender,
                        c.credisReservationId,
                    )
                }),
                cancelCredisReservation(c) => mutate_void(&storage, c, caller, |sender, c| {
                    credis_reservation::cancel_credis_reservation(
                        storage.clone(),
                        sender,
                        c.credisReservationId,
                    )
                }),
                getCredisReservation(c) => view(c, |c| {
                    let record =
                        credis_reservation::credis_reservation_of(&storage, c.credisReservationId)?;
                    Ok(record.into())
                }),
                issueCredis(c) => mutate_payable(
                    &storage,
                    c,
                    PayableCallContext {
                        selectors: PAYABLE_SELECTORS,
                        sender: caller,
                        value,
                    },
                    |sender, c, value| {
                        let (credis_id, amount_minor) = runtime::issue_credis(
                            storage.clone(),
                            sender,
                            c.credisReservationId,
                            value,
                        )?;
                        Ok(ICredisFactory::issueCredisReturn {
                            credisId: credis_id,
                            amountMinor: amount_minor,
                        })
                    },
                ),
                settleCredis(c) => mutate(&storage, c, caller, |sender, c| {
                    let (amount, fee) = runtime::settle_credis(
                        storage.clone(),
                        sender,
                        c.credisId,
                        c.asset,
                        c.amountCapMinor,
                    )?;
                    Ok(ICredisFactory::settleCredisReturn {
                        settledAmountMinor: amount,
                        settledFeeMinor: fee,
                    })
                }),
                settleCredisWithPayNote(c) => mutate(&storage, c, caller, |_, c| {
                    let (amount, fee) = runtime::settle_credis_with_paynote(
                        storage.clone(),
                        c.credisId,
                        &c.payNoteProof,
                    )?;
                    Ok(ICredisFactory::settleCredisWithPayNoteReturn {
                        settledAmountMinor: amount,
                        settledFeeMinor: fee,
                    })
                }),
                quoteSettlement(c) => view(c, |c| {
                    let quote = runtime::quote_settlement(&storage, c.credisId)?;
                    Ok(ICredisFactory::quoteSettlementReturn {
                        payoffMinor: quote.payoff_minor,
                        feeMinor: quote.fee_minor,
                    })
                }),
                getCallState(c) => view(c, |c| crate::call_state::call_state(&storage, c.credisId)),
                forfeitCredis(c) => mutate(&storage, c, caller, |sender, c| {
                    let forfeit = runtime::forfeit_by_owner(storage.clone(), sender, c.credisId)?;
                    Ok(ICredisFactory::forfeitCredisReturn {
                        forfeitedCollateralMinor: forfeit.forfeited_collateral_minor,
                        forfeitedAmountMinor: forfeit.forfeited_amount_minor,
                    })
                }),
                supportsInterface(c) => view(c, |c| {
                    let id: [u8; 4] = c.interfaceId.0;
                    Ok(id == ERC165_INTERFACE_ID)
                }),
            }
        },
    )
}
