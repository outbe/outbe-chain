//! Outbe `DispatchFn` adapter for the PayNote precompile, the payable-selector
//! policy, and the selector-sensitive base gas.
//!
//! Deposits, proof-authorized merges, withdrawals and transfers, and views are
//! public.
//! Only the settlement factories may call `redeemPayNote`. They reach it through [`crate::api::redeem_pay_note`].

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{sol, SolCall, SolInterface};
use outbe_primitives::dispatch::{
    dispatch_call, mutate, mutate_void, mutate_void_payable, reject_value_unless_payable, view,
    PayableCallContext,
};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::{
    CREDIS_FACTORY_ADDRESS, GEM_FACTORY_ADDRESS, INTEX_FACTORY_ADDRESS, NOD_FACTORY_ADDRESS,
};

use crate::errors::PayNoteError;
use crate::runtime;
use crate::schema::PayNoteContract;

/// Selectors on the PayNote precompile that accept native value. `deposit`
/// takes native COEN when `asset == address(0)`. The route table binds this
/// address to `ValuePolicy::Payable`.
pub const PAYABLE_SELECTORS: &[[u8; 4]] = &[IPayNote::depositCall::SELECTOR];

/// Base gas for `deposit`: chain-ID absorption, the in-memory depth-32 zero
/// ladder, commitment derivation, one depth-32 append, and the ERC20 +
/// VaultRouter sub-calls (which meter their own execution on top).
pub const PAYNOTE_DEPOSIT_BASE_GAS: u64 = 850_000;

/// One merge verification plus the existing conservative tree-work allowance.
/// Calldata and persistent storage operations are charged separately.
pub const PAYNOTE_MERGE_BASE_GAS: u64 =
    PAYNOTE_DEPOSIT_BASE_GAS + outbe_primitives::storage::gas::ZK_VERIFY_GAS;

/// The modules that may spend a note into a reserve vault. Each one checks the
/// claim against the settlement it performs. CredisFactory also spends, but a
/// native note into the collateral of a Credis.
const SPENDERS: [Address; 3] = [
    NOD_FACTORY_ADDRESS,
    GEM_FACTORY_ADDRESS,
    INTEX_FACTORY_ADDRESS,
];

/// Base gas for the read-only views: a handful of storage reads, plus the
/// root-window scan for `isKnownRoot`.
pub const PAYNOTE_VIEW_BASE_GAS: u64 = 30_000;

sol! {
    #![sol(alloy_sol_types = alloy_sol_types, extra_derives(Debug, PartialEq))]
    "../../../contracts/precompiles/src/IPayNote.sol"
}

sol! {
    #![sol(alloy_sol_types = alloy_sol_types, extra_derives(Debug, PartialEq))]
    "../../../contracts/precompiles/src/IPayNoteRegistry.sol"
}

/// Base gas for `setPayNoteReceiver`: one secp256k1 recovery, the EIP-712 hashes and
/// one curve check. Calldata and storage are charged separately.
pub const PAYNOTE_SET_RECEIVER_BASE_GAS: u64 = 50_000;

/// Dispatches a call to the handle registry, which shares the pool address.
/// The caller is unused on purpose: an entry must not point to an account.
fn dispatch_registry(storage: StorageHandle, data: &[u8], caller: Address) -> Result<Bytes> {
    use IPayNoteRegistry::IPayNoteRegistryCalls;
    dispatch_call(data, IPayNoteRegistryCalls::abi_decode, |call| match call {
        IPayNoteRegistryCalls::setPayNoteReceiver(c) => mutate_void(&storage, c, caller, |_, c| {
            runtime::set_pay_note_receiver(
                &storage,
                &c.handle,
                [c.recipientPk, c.viewX, c.viewY],
                c.newOwner,
                &c.signature,
            )
        }),
        IPayNoteRegistryCalls::getPayNoteReceiver(c) => view(c, |c| {
            let entry = runtime::get_pay_note_receiver(&storage, &c.handle)?;
            Ok(IPayNoteRegistry::getPayNoteReceiverReturn {
                recipientPk: entry.keys[0],
                viewX: entry.keys[1],
                viewY: entry.keys[2],
                owner: entry.owner,
                nonce: entry.nonce,
            })
        }),
    })
}

/// Dispatches an ABI-encoded call to the PayNote precompile.
pub fn dispatch(
    storage: StorageHandle,
    data: &[u8],
    caller: Address,
    value: U256,
) -> Result<Bytes> {
    reject_value_unless_payable(data, PAYABLE_SELECTORS, &value)?;
    if data
        .first_chunk::<4>()
        .is_some_and(|selector| IPayNoteRegistry::IPayNoteRegistryCalls::valid_selector(*selector))
    {
        return dispatch_registry(storage, data, caller);
    }
    dispatch_call(data, IPayNote::IPayNoteCalls::abi_decode, |call| {
        use IPayNote::IPayNoteCalls::*;
        match call {
            deposit(c) => mutate_void_payable(
                &storage,
                c,
                PayableCallContext {
                    selectors: PAYABLE_SELECTORS,
                    sender: caller,
                    value,
                },
                |caller, c, value| {
                    runtime::deposit(
                        storage.clone(),
                        caller,
                        (c.asset, c.amountMinor, value),
                        c.noteSn,
                    )
                },
            ),
            mergePayNotes(c) => mutate_void(&storage, c, caller, |_, c| {
                runtime::merge_pay_notes(&storage, &c.proof)
            }),
            redeemPayNote(c) => mutate(&storage, c, caller, |caller, c| {
                // The caller fixes where the value goes, so no input can redirect it.
                let claim = if caller == CREDIS_FACTORY_ADDRESS {
                    runtime::redeem_credis_collateral(&storage, &c.proof)?
                } else if SPENDERS.contains(&caller) {
                    runtime::redeem_pay_note(&storage, &c.proof)?
                } else {
                    return Err(PayNoteError::UnauthorizedSpender.into());
                };
                Ok(IPayNote::redeemPayNoteReturn {
                    asset: claim.asset,
                    spendAmountMinor: claim.spend_amount,
                    context: claim.context,
                    nullifier: claim.nullifier,
                })
            }),
            withdraw(c) => mutate_void(&storage, c, caller, |_, c| {
                runtime::withdraw(&storage, &c.proof, c.recipient)
            }),
            transferPayNote(c) => mutate_void(&storage, c, caller, |_, c| {
                // TODO: verify `c.kycProof`. It is ignored for now.
                runtime::transfer(&storage, &c.proof, &c.ephemeralPubKey, &c.metadata)
            }),
            completePayNoteTransfer(c) => mutate_void(&storage, c, caller, |_, c| {
                runtime::complete_pay_note_transfer(&storage, &c.proof)
            }),
            maxMergeInputs(c) => view(c, |_| runtime::max_merge_inputs()),
            currentRoot(c) => view(c, |_| {
                let paynote: PayNoteContract<'_> = storage.contract();
                paynote.current_root.read()
            }),
            leafCount(c) => view(c, |_| {
                let paynote: PayNoteContract<'_> = storage.contract();
                paynote.leaf_count.read()
            }),
            isKnownRoot(c) => view(c, |c| {
                let paynote: PayNoteContract<'_> = storage.contract();
                Ok(paynote.recent_roots.read_all()?.contains(&c.root))
            }),
            isSpent(c) => view(c, |c| {
                let paynote: PayNoteContract<'_> = storage.contract();
                paynote.spent_nullifiers.read(&c.nullifier)
            }),
            hasCommitment(c) => view(c, |c| {
                let paynote: PayNoteContract<'_> = storage.contract();
                paynote.commitments.read(&c.commitment)
            }),
        }
    })
}

/// Base gas charged by the registry before invoking [`dispatch`]:
/// selector-sensitive, mirroring the methods' fixed costs.
pub fn base_gas(input: &[u8]) -> u64 {
    match input.first_chunk::<4>() {
        Some(&IPayNote::depositCall::SELECTOR) => PAYNOTE_DEPOSIT_BASE_GAS,
        Some(&IPayNote::mergePayNotesCall::SELECTOR)
        | Some(&IPayNote::redeemPayNoteCall::SELECTOR)
        | Some(&IPayNote::withdrawCall::SELECTOR)
        | Some(&IPayNote::transferPayNoteCall::SELECTOR)
        | Some(&IPayNote::completePayNoteTransferCall::SELECTOR) => PAYNOTE_MERGE_BASE_GAS,
        Some(&IPayNote::currentRootCall::SELECTOR)
        | Some(&IPayNote::maxMergeInputsCall::SELECTOR)
        | Some(&IPayNote::leafCountCall::SELECTOR)
        | Some(&IPayNote::isKnownRootCall::SELECTOR)
        | Some(&IPayNote::isSpentCall::SELECTOR)
        | Some(&IPayNote::hasCommitmentCall::SELECTOR)
        | Some(&IPayNoteRegistry::getPayNoteReceiverCall::SELECTOR) => PAYNOTE_VIEW_BASE_GAS,
        Some(&IPayNoteRegistry::setPayNoteReceiverCall::SELECTOR) => PAYNOTE_SET_RECEIVER_BASE_GAS,
        _ => u64::MAX, // unknown selector: fail the call with out-of-gas
    }
}
