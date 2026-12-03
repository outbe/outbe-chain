//! Checks of the other validators for the report of the liveness call.
//!
//! The relayer role reads the signed checkpoints of the validators when it
//! delivers a message. Here it reads them one time in each epoch for the
//! report: a validator that does not serve its checkpoint goes to
//! `notServing`. It also reads the events of the HyperlaneRelay contracts: a
//! validator that did not do two thirds of its turns goes to `notDelivered`.

use std::collections::HashMap;
use std::sync::Arc;

use alloy_primitives::{Address, B256};
use alloy_provider::{DynProvider, Provider};
use alloy_rpc_types::Filter;
use alloy_sol_types::SolEvent;
use eyre::{eyre, Result};
use futures::future::join_all;

use crate::abi::IHyperlaneRelay;
use crate::relayer::deliver::{announced, turn_owner, Chains};
use crate::relayer::fetch::{Fetcher, Want};
use crate::store::Store;
use crate::sync::{finalized_block, MAX_LOG_RANGE};

/// The most addresses in the two lists of one report. A free `submitReport`
/// has 1024 bytes of calldata at most (ZeroFee): the call with empty lists
/// has 260 bytes, and each address adds 32 bytes.
pub const MAX_REPORT_ADDRESSES: usize = 23;

/// One active validator.
#[derive(Clone, Copy, Debug)]
pub struct ActiveValidator {
    /// The validator address `V`.
    pub validator: Address,
    /// The key that signs its checkpoints: `hyperlaneSigner(V)`, or `V`.
    pub signer: Address,
}

/// What the report checks need from the relayer role.
pub struct ReportChecks {
    pub chains: Chains,
    pub fetcher: Arc<Fetcher>,
    pub store: Arc<Store>,
}

impl ReportChecks {
    /// The validators of `others` that do not serve the checkpoint at `index`
    /// of `domain` with the root `root`. `others` is the active set without
    /// this validator. The result is in address order.
    ///
    /// An error means that the check did not run: the origin chain did not
    /// answer, or no other validator answers. When none answers, the cause can be
    /// the network of this agent, so the agent does not name them all.
    pub async fn not_serving(
        &self,
        others: &[ActiveValidator],
        domain: u32,
        index: u32,
        message_id: B256,
        root: B256,
    ) -> Result<Vec<Address>> {
        let chain = self
            .chains
            .get(domain)
            .ok_or_else(|| eyre!("domain {domain} is not running"))?;
        let want = Want {
            domain,
            hook: chain.origin.hook,
            index,
            message_id,
        };
        let signers: Vec<Address> = others.iter().map(|other| other.signer).collect();
        let locations =
            announced(chain.provider(), chain.origin.validator_announce, &signers).await?;
        let serves =
            join_all(others.iter().zip(&locations).map(|(other, locations)| {
                self.fetcher.serves(other.signer, locations, &want, root)
            }))
            .await;
        let mut bad: Vec<Address> = others
            .iter()
            .zip(serves)
            .filter(|(_, serves)| !serves)
            .map(|(other, _)| other.validator)
            .collect();
        if others.len() > 1 && bad.len() == others.len() {
            return Err(eyre!(
                "no validator serves the checkpoint at index {index} of domain {domain}"
            ));
        }
        bad.sort_unstable();
        Ok(bad)
    }
}

/// One `Delivered` or `Failed` event of a HyperlaneRelay.
#[derive(Clone, Copy)]
struct RelayEvent {
    /// The account that sent the transaction.
    relayer: Address,
    delivered: bool,
}

impl ReportChecks {
    /// The validators that did not do their turns for the messages of
    /// `domain`. `validators` is the active set, with this validator `me`.
    /// The result is in address order.
    ///
    /// The check reads the messages from the index `from`, the
    /// `deliveryIndex` of the controller, to `target`. The validator with
    /// the first turn of a message did its turn when a HyperlaneRelay has an
    /// event for that message from its key: see [`did_its_turn`]. A validator
    /// is in the result when it did fewer than two thirds of its turns. The
    /// time of an event does not count. This validator does not check itself.
    ///
    /// An error means that the check did not run.
    pub async fn not_delivered(
        &self,
        validators: &[ActiveValidator],
        me: Address,
        domain: u32,
        from: u32,
        target: u32,
    ) -> Result<Vec<Address>> {
        let origin = self
            .chains
            .get(domain)
            .ok_or_else(|| eyre!("domain {domain} is not running"))?;
        let Some(first) = self.store.leaf(domain, from)? else {
            return Ok(Vec::new());
        };
        // No message of the check is older than the block of the first one.
        let since = block_time(origin.provider(), first.block).await?;
        let events = self.relay_events(domain, since).await?;
        let active: Vec<Address> = validators.iter().map(|v| v.validator).collect();
        // For each validator: the turns that it did, and all its turns.
        let mut turns: HashMap<Address, (usize, usize)> = HashMap::new();
        for index in from..=target {
            let Some(leaf) = self.store.leaf(domain, index)? else {
                break;
            };
            let owner = turn_owner(&active, leaf.message_id);
            let Some(owner) = validators.iter().find(|v| Some(v.validator) == owner) else {
                break;
            };
            let events = events.get(&leaf.message_id).map_or(&[][..], Vec::as_slice);
            if let Some(did) = did_its_turn(owner.signer, events).filter(|_| owner.validator != me)
            {
                let (done, all) = turns.entry(owner.validator).or_default();
                *done += usize::from(did);
                *all += 1;
            }
        }
        let mut bad: Vec<Address> = turns
            .into_iter()
            .filter(|(_, (done, all))| !two_thirds(*done, *all))
            .map(|(validator, _)| validator)
            .collect();
        bad.sort_unstable();
        Ok(bad)
    }

    /// The events of the HyperlaneRelay of each running chain from the time
    /// `since` to the last final block, by message id. The chain `origin` has
    /// no deliveries of its own messages.
    async fn relay_events(
        &self,
        origin: u32,
        since: u64,
    ) -> Result<HashMap<B256, Vec<RelayEvent>>> {
        let mut events: HashMap<B256, Vec<RelayEvent>> = HashMap::new();
        for chain in self.chains.all() {
            let Some(relay) = chain.relay.filter(|_| chain.origin.domain != origin) else {
                continue;
            };
            let provider = chain.provider();
            let last = finalized_block(provider, chain.period).await?;
            let first = first_block_at(provider, since, last).await?;
            // ponytail: one log read for the round of one chain; read in
            // parts if an endpoint refuses the block range or the log count
            let filter = Filter::new()
                .address(relay)
                .event_signature(vec![
                    IHyperlaneRelay::Delivered::SIGNATURE_HASH,
                    IHyperlaneRelay::Failed::SIGNATURE_HASH,
                ])
                .from_block(first)
                .to_block(last);
            for log in provider.get_logs(&filter).await? {
                // Topics: the event, the message id, the relayer.
                let &[event, id, relayer] = log.topics() else {
                    continue;
                };
                events.entry(id).or_default().push(RelayEvent {
                    relayer: Address::from_word(relayer),
                    delivered: event == IHyperlaneRelay::Delivered::SIGNATURE_HASH,
                });
            }
        }
        Ok(events)
    }
}

/// True when `events` has an event from `signer`, the key of the validator
/// with the first turn of the message: it delivered the message, or the
/// Mailbox rejected its delivery. `None`: the message does not count. Nobody
/// delivered it and `signer` has no event: the message is not paid, its chain
/// has no HyperlaneRelay, or it is not delivered yet.
fn did_its_turn(signer: Address, events: &[RelayEvent]) -> Option<bool> {
    let did = events.iter().any(|event| event.relayer == signer);
    (did || events.iter().any(|event| event.delivered)).then_some(did)
}

/// True when `done` is two thirds of `all` or more.
fn two_thirds(done: usize, all: usize) -> bool {
    done * 3 >= all * 2
}

/// The first block with a time of `time` or later, in the last
/// [`MAX_LOG_RANGE`] blocks before `last`. `last` when there is none.
async fn first_block_at(provider: &DynProvider, time: u64, last: u64) -> Result<u64> {
    let (mut low, mut high) = (last.saturating_sub(MAX_LOG_RANGE), last);
    while low < high {
        let middle = low + (high - low) / 2;
        if block_time(provider, middle).await? < time {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    Ok(low)
}

/// The time of block `number`.
async fn block_time(provider: &DynProvider, number: u64) -> Result<u64> {
    Ok(provider
        .get_block_by_number(number.into())
        .await?
        .ok_or_else(|| eyre!("block {number} is not found"))?
        .header
        .timestamp)
}

/// Cuts the two lists of a report to [`MAX_REPORT_ADDRESSES`] together. Each
/// list is in address order, so all agents keep the same addresses.
pub fn fit_report(not_serving: &mut Vec<Address>, not_delivered: &mut Vec<Address>) {
    not_serving.truncate(MAX_REPORT_ADDRESSES);
    not_delivered.truncate(MAX_REPORT_ADDRESSES - not_serving.len());
}

#[cfg(test)]
mod tests {
    use alloy_sol_types::SolCall;

    use super::*;
    use crate::abi::IHyperlaneController;

    #[test]
    fn a_turn_is_done_with_an_event_of_the_first_validator() {
        let (first, other) = (Address::repeat_byte(1), Address::repeat_byte(2));
        let event = |relayer, delivered| RelayEvent { relayer, delivered };
        // The first validator delivered, or the Mailbox rejected its delivery.
        assert_eq!(did_its_turn(first, &[event(first, true)]), Some(true));
        assert_eq!(did_its_turn(first, &[event(first, false)]), Some(true));
        let late = [event(first, false), event(other, true)];
        assert_eq!(did_its_turn(first, &late), Some(true));
        // Another validator delivered, and the first one has no event.
        assert_eq!(did_its_turn(first, &[event(other, true)]), Some(false));
        // Nobody delivered: the message does not count.
        assert_eq!(did_its_turn(first, &[]), None);
        assert_eq!(did_its_turn(first, &[event(other, false)]), None);
    }

    #[test]
    fn two_thirds_of_the_turns_are_sufficient() {
        assert!(two_thirds(6, 9));
        assert!(!two_thirds(5, 9));
        assert!(two_thirds(1, 1));
        assert!(!two_thirds(0, 1));
        assert!(!two_thirds(1, 2));
    }

    #[test]
    fn a_report_has_the_most_addresses_that_fit() {
        let addresses = |n: u8| (0..n).map(Address::repeat_byte).collect::<Vec<_>>();
        let (mut serving, mut delivered) = (addresses(15), addresses(15));
        fit_report(&mut serving, &mut delivered);
        assert_eq!((serving.len(), delivered.len()), (15, 8));
        let (mut serving, mut delivered) = (addresses(30), addresses(3));
        fit_report(&mut serving, &mut delivered);
        assert_eq!((serving.len(), delivered.len()), (23, 0));
        // The longest call fits in the free calldata of ZeroFee.
        let call = IHyperlaneController::submitReportCall {
            domain: 1,
            index: 1,
            root: B256::ZERO,
            latestIndex: 1,
            notServing: serving,
            notDelivered: delivered,
        };
        assert!(call.abi_encode().len() <= 1024);
    }
}
