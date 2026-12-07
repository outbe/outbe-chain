//! The sends of IntexFactory to the target chains and their events.

use crate::transport::send::{Label, Outcome};
use crate::transport::wire::{
    MSG_INTEX_SERIES, MSG_INTEX_SERIES_CALL_NOTICE, MSG_INTEX_SERIES_SYNC,
};
use alloy_primitives::{Bytes, FixedBytes, LogData, B256};
use alloy_sol_types::{SolEvent, SolValue};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::INTEX_FACTORY_ADDRESS;

use crate::precompile::IIntexFactory;

/// Sends one message to each of `chains` that is not Off and reports each send.
pub(crate) fn send_to(
    storage: &StorageHandle<'_>,
    chains: &[u32],
    label: Label,
    message_gas: u64,
    payload: &Bytes,
) -> Result<()> {
    crate::transport::send::send_to(storage, chains, message_gas, payload, |outcome| {
        for log in logs(label, payload, outcome) {
            storage.emit_event(INTEX_FACTORY_ADDRESS, log)?;
        }
        Ok(())
    })
}

/// The series ids that a call notice carries: `abi.encode(emissionDay, calledAt, seriesIds)`
/// after the two header bytes.
fn call_notice_series(payload: &Bytes) -> Vec<FixedBytes<14>> {
    payload
        .get(2..)
        .and_then(|body| <(u32, u64, Vec<FixedBytes<14>>)>::abi_decode_params(body).ok())
        .map(|(_, _, ids)| ids)
        .unwrap_or_default()
}

fn logs(label: Label, payload: &Bytes, outcome: Outcome) -> Vec<LogData> {
    match outcome {
        Outcome::Sent {
            chain_id,
            message_id,
        } => sent_logs(label, chain_id, message_id, payload),
        Outcome::Failed {
            chain_id,
            error_data,
        } => failed_logs(label, chain_id, payload, error_data),
    }
}

fn sent_logs(label: Label, chain_id: u32, send_id: B256, payload: &Bytes) -> Vec<LogData> {
    match label.msg_type {
        MSG_INTEX_SERIES => vec![IIntexFactory::IntexSeriesSent {
            sendId: send_id,
            emissionDay: label.emission_day,
            dstChainId: chain_id,
            pageIndex: label.fields[0],
            totalPages: label.fields[1],
            seriesCount: label.fields[2],
        }
        .encode_log_data()],
        MSG_INTEX_SERIES_CALL_NOTICE => call_notice_series(payload)
            .into_iter()
            .map(|series_id| {
                IIntexFactory::IntexSeriesCallNoticeSent {
                    sendId: send_id,
                    seriesId: series_id,
                    dstChainId: chain_id,
                }
                .encode_log_data()
            })
            .collect(),
        MSG_INTEX_SERIES_SYNC => vec![IIntexFactory::IntexSeriesSyncSent {
            sendId: send_id,
            dstChainId: chain_id,
            seriesCount: label.fields[0],
        }
        .encode_log_data()],
        _ => Vec::new(),
    }
}

fn failed_logs(label: Label, chain_id: u32, payload: &Bytes, error_data: Bytes) -> Vec<LogData> {
    match label.msg_type {
        MSG_INTEX_SERIES => vec![IIntexFactory::IntexSeriesSendFailed {
            emissionDay: label.emission_day,
            dstChainId: chain_id,
            pageIndex: label.fields[0],
            errorData: error_data,
        }
        .encode_log_data()],
        MSG_INTEX_SERIES_CALL_NOTICE => call_notice_series(payload)
            .into_iter()
            .map(|series_id| {
                IIntexFactory::IntexSeriesCallNoticeSendFailed {
                    seriesId: series_id,
                    dstChainId: chain_id,
                    errorData: error_data.clone(),
                }
                .encode_log_data()
            })
            .collect(),
        MSG_INTEX_SERIES_SYNC => vec![IIntexFactory::IntexSeriesSyncSendFailed {
            dstChainId: chain_id,
            errorData: error_data,
        }
        .encode_log_data()],
        _ => Vec::new(),
    }
}
