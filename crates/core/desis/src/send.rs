//! The sends of Desis to the target chains and their events.

use alloy_sol_types::SolEvent;
use outbe_intexfactory::transport::send::{Label, Outcome};
use outbe_intexfactory::transport::wire::{
    MSG_INTEX_AUCTION_CANCEL, MSG_INTEX_AUCTION_CLEARING_START, MSG_INTEX_AUCTION_RESULT,
    MSG_INTEX_AUCTION_START, MSG_INTEX_AUCTION_WINNERS,
};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::DESIS_ADDRESS;

use crate::precompile::IDesis;

/// Sends one message of `label` to each of `chains` that is not Off and reports each send.
pub(crate) fn send_to(
    storage: &StorageHandle<'_>,
    chains: &[u32],
    label: Label,
    message_gas: u64,
    payload: &alloy_primitives::Bytes,
) -> Result<()> {
    outbe_intexfactory::transport::send::send_to(storage, chains, message_gas, payload, |outcome| {
        emit(storage, label, outcome)
    })
}

fn emit(storage: &StorageHandle<'_>, label: Label, outcome: Outcome) -> Result<()> {
    let log = match outcome {
        Outcome::Sent {
            chain_id,
            message_id,
        } => sent_log(label, chain_id, message_id),
        Outcome::Failed {
            chain_id,
            error_data,
        } => failed_log(label, chain_id, error_data),
    };
    match log {
        Some(log) => storage.emit_event(DESIS_ADDRESS, log),
        None => Ok(()),
    }
}

fn sent_log(
    label: Label,
    chain_id: u32,
    send_id: alloy_primitives::B256,
) -> Option<alloy_primitives::LogData> {
    let day = label.emission_day;
    let [a, b, c] = label.fields;
    Some(match label.msg_type {
        MSG_INTEX_AUCTION_START => IDesis::IntexAuctionStartSent {
            sendId: send_id,
            emissionDay: day,
            dstChainId: chain_id,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_CANCEL => IDesis::IntexAuctionCancelSent {
            sendId: send_id,
            emissionDay: day,
            dstChainId: chain_id,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_CLEARING_START => IDesis::IntexAuctionClearingStartSent {
            sendId: send_id,
            emissionDay: day,
            dstChainId: chain_id,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_RESULT => IDesis::IntexAuctionResultSent {
            sendId: send_id,
            emissionDay: day,
            dstChainId: chain_id,
            wonQuantity: a,
            wonBidsCount: b,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_WINNERS => IDesis::IntexAuctionWinnersSent {
            sendId: send_id,
            emissionDay: day,
            dstChainId: chain_id,
            pageIndex: a,
            totalPages: b,
            winnersCount: c,
        }
        .encode_log_data(),
        _ => return None,
    })
}

fn failed_log(
    label: Label,
    chain_id: u32,
    error_data: alloy_primitives::Bytes,
) -> Option<alloy_primitives::LogData> {
    let day = label.emission_day;
    Some(match label.msg_type {
        MSG_INTEX_AUCTION_START => IDesis::IntexAuctionStartSendFailed {
            emissionDay: day,
            dstChainId: chain_id,
            errorData: error_data,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_CANCEL => IDesis::IntexAuctionCancelSendFailed {
            emissionDay: day,
            dstChainId: chain_id,
            errorData: error_data,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_CLEARING_START => IDesis::IntexAuctionClearingStartSendFailed {
            emissionDay: day,
            dstChainId: chain_id,
            errorData: error_data,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_RESULT => IDesis::IntexAuctionResultSendFailed {
            emissionDay: day,
            dstChainId: chain_id,
            errorData: error_data,
        }
        .encode_log_data(),
        MSG_INTEX_AUCTION_WINNERS => IDesis::IntexAuctionWinnersSendFailed {
            emissionDay: day,
            dstChainId: chain_id,
            pageIndex: label.fields[0],
            errorData: error_data,
        }
        .encode_log_data(),
        _ => return None,
    })
}
