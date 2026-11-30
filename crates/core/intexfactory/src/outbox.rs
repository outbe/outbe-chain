//! The outbox of IntexFactory and its `flush()`, which the begin-block step calls after the Cycle.

use crate::transport::outbox::{Label, Message, Outcome};
use crate::transport::wire::{
    MSG_INTEX_SERIES, MSG_INTEX_SERIES_CALL_NOTICE, MSG_INTEX_SERIES_SYNC,
};
use alloy_primitives::{Bytes, FixedBytes, LogData, B256};
use alloy_sol_types::{SolCall, SolEvent, SolValue};
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::INTEX_FACTORY_ADDRESS;
use outbe_system_common::pass_budget::SWEEP_WRITES_PER_BLOCK;

use crate::precompile::IIntexFactory;
use crate::schema::IntexFactoryContract;

/// Puts one message for each of `chains` into the outbox.
pub(crate) fn push_to(
    storage: &StorageHandle<'_>,
    chains: &[u32],
    label: Label,
    message_gas: u64,
    payload: &Bytes,
) -> Result<()> {
    let outbox = IntexFactoryContract::new(storage.clone()).outbox();
    for &chain_id in chains {
        outbox.push(Message {
            chain_id,
            label,
            message_gas,
            payload: payload.clone(),
        })?;
    }
    Ok(())
}

pub(crate) fn flush(storage: &StorageHandle<'_>) -> Result<()> {
    let now = storage.timestamp()?.saturating_to::<u64>();
    let chains = crate::targets::series_target_chains(storage)?;
    let outbox = IntexFactoryContract::new(storage.clone()).outbox();
    outbox.drop_messages(
        storage,
        &crate::targets::off_target_chains(storage)?,
        SWEEP_WRITES_PER_BLOCK,
        |chain_id, label| {
            crate::runtime::emit_event(
                storage,
                IIntexFactory::IntexSeriesMessageDropped {
                    dstChainId: chain_id,
                    msgType: label.msg_type,
                    emissionDay: label.emission_day,
                },
            )
        },
    )?;
    outbox.flush(storage, &chains, now, SWEEP_WRITES_PER_BLOCK, |outcome| {
        for log in logs(outcome) {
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

fn logs(outcome: Outcome) -> Vec<LogData> {
    match outcome {
        Outcome::Sent {
            chain_id,
            label,
            message_id,
            payload,
        } => sent_logs(label, chain_id, message_id, &payload),
        Outcome::Failed {
            chain_id,
            label,
            failures,
            payload,
            error_data,
        } => failed_logs(label, chain_id, failures, &payload, error_data),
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

fn failed_logs(
    label: Label,
    chain_id: u32,
    failures: u32,
    payload: &Bytes,
    error_data: Bytes,
) -> Vec<LogData> {
    match label.msg_type {
        MSG_INTEX_SERIES => vec![IIntexFactory::IntexSeriesSendFailed {
            emissionDay: label.emission_day,
            dstChainId: chain_id,
            pageIndex: label.fields[0],
            failures,
            errorData: error_data,
        }
        .encode_log_data()],
        MSG_INTEX_SERIES_CALL_NOTICE => call_notice_series(payload)
            .into_iter()
            .map(|series_id| {
                IIntexFactory::IntexSeriesCallNoticeSendFailed {
                    seriesId: series_id,
                    dstChainId: chain_id,
                    failures,
                    errorData: error_data.clone(),
                }
                .encode_log_data()
            })
            .collect(),
        MSG_INTEX_SERIES_SYNC => vec![IIntexFactory::IntexSeriesSyncSendFailed {
            dstChainId: chain_id,
            failures,
            errorData: error_data,
        }
        .encode_log_data()],
        _ => Vec::new(),
    }
}

pub(crate) fn outbox_head(
    storage: &StorageHandle<'_>,
    chain_id: u32,
) -> Result<IIntexFactory::outboxHeadReturn> {
    let head = IntexFactoryContract::new(storage.clone())
        .outbox()
        .head_view(chain_id)?;
    Ok(<(u8, u32, u32, u32, u64)>::from(head).into())
}

/// Begin-block step after the Cycle: sub-calls `flush()`, so IntexFactory is the caller of
/// CrosschainBridge. A failed flush leaves the messages for the next block.
pub struct IntexFactoryOutboxModule;

impl outbe_primitives::block::ProtocolModule for IntexFactoryOutboxModule {
    const NAME: &'static str = "intexfactory_outbox";

    fn begin_block(ctx: &BlockRuntimeContext<'_>) -> Result<()> {
        crate::transport::outbox::run_flush_step(
            &ctx.storage,
            INTEX_FACTORY_ADDRESS,
            IIntexFactory::flushCall {}.abi_encode().into(),
        )
    }
}
