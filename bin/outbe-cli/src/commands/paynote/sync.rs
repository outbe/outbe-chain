//! Reads pool events and rebuilds the commitment tree from them.

use alloy_primitives::{Bytes, LogData, B256};
use alloy_sol_types::SolEvent;
use eyre::{bail, ensure, Result, WrapErr};
use outbe_paynote::client::new_tree;
use outbe_paynote::precompile::IPayNote;
use outbe_paynote::PayNoteTree;
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::codec::field_from_b256;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::{word, Store};
use crate::rpc::Rpc;

const LEAVES_FILE: &str = "leaves.json";
const MAX_LOG_RANGE: u64 = 100_000;

/// Every pool event `E` in blocks `from..=to`, with its block number.
///
/// NB: any failed query halves the block range and retries, because the node
/// limits `eth_getLogs`. A node that is down therefore fails only after the
/// range has shrunk to one block.
pub async fn events<E: SolEvent>(
    client: &(impl Rpc + Sync),
    from: u64,
    to: u64,
) -> Result<Vec<(u64, E)>> {
    let mut found = Vec::new();
    let mut chunk = MAX_LOG_RANGE;
    let mut start = from;
    while start <= to {
        let end = to.min(start.saturating_add(chunk - 1));
        let logs = match client
            .eth_get_logs(PAYNOTE_ADDRESS, E::SIGNATURE_HASH, start, end)
            .await
        {
            Ok(logs) => logs,
            Err(_) if chunk > 1 => {
                chunk /= 2;
                continue;
            }
            Err(error) => return Err(error),
        };
        for log in logs {
            found.push(decode(&log).wrap_err("malformed pool log")?);
        }
        let Some(next) = end.checked_add(1) else {
            break;
        };
        start = next;
    }
    Ok(found)
}

fn decode<E: SolEvent>(log: &Value) -> Result<(u64, E)> {
    let block = log["blockNumber"]
        .as_str()
        .and_then(|hex| u64::from_str_radix(hex.trim_start_matches("0x"), 16).ok())
        .ok_or_else(|| eyre::eyre!("log has no block number"))?;
    let topics: Vec<B256> = serde_json::from_value(log["topics"].clone())?;
    let data: Bytes = serde_json::from_value(log["data"].clone())?;
    let event = E::decode_log_data(&LogData::new_unchecked(topics, data))?;
    Ok((block, event))
}

#[derive(Default, Serialize, Deserialize)]
struct Leaves {
    next_block: u64,
    leaves: Vec<B256>,
}

/// The pool's commitment tree as of the latest block.
///
/// Leaves are cached in the store, so only new blocks are scanned. The result
/// is checked against the pool: every leaf index must follow the previous one,
/// and the pool must know the root.
pub async fn tree(client: &(impl Rpc + Sync), store: &Store, chain_id: u64) -> Result<PayNoteTree> {
    let mut cache: Leaves = store.read(LEAVES_FILE)?.unwrap_or_default();
    let latest = client.eth_block_number().await?;
    let mut appended = events::<IPayNote::PayNoteCreated>(client, cache.next_block, latest).await?;
    appended.sort_by_key(|(_, event)| event.leafIndex);
    for (_, event) in appended {
        let index = usize::try_from(event.leafIndex)?;
        ensure!(
            index <= cache.leaves.len(),
            "pool events skip leaf {}; the node may be missing history",
            cache.leaves.len()
        );
        if index == cache.leaves.len() {
            cache.leaves.push(event.commitment);
        }
    }

    let mut tree = new_tree(chain_id)?;
    for leaf in &cache.leaves {
        tree.append(field_from_b256(leaf)?)?;
    }
    if !cache.leaves.is_empty() {
        let call = alloy_sol_types::SolCall::abi_encode(&IPayNote::isKnownRootCall {
            root: word(&tree.root())?,
        });
        let known = client.eth_call(PAYNOTE_ADDRESS, &call).await?;
        if !<IPayNote::isKnownRootCall as alloy_sol_types::SolCall>::abi_decode_returns(&known)? {
            bail!("the local note tree does not match the pool; delete {LEAVES_FILE} and retry");
        }
    }
    cache.next_block = latest.saturating_add(1);
    store.write(LEAVES_FILE, &cache)?;
    Ok(tree)
}
