//! The send of the messages that the looks made ready: the dry run of each
//! message, and one transaction to the HyperlaneRelay for the messages to
//! one chain.

use std::ops::ControlFlow;
use std::sync::Arc;

use alloy_primitives::{Address, B256, U256};
use eyre::Result;
use tracing::info;

use super::deliver::{deliver, dry_run, Chain, Delivery};
use super::{Outcome, Relayer};
use crate::errors::RelayError;
use crate::store::RelayRow;

/// A message that one look made ready for the HyperlaneRelay of `dest`.
pub(super) struct Prepared {
    dest: Arc<Chain>,
    relay: Address,
    metadata: Vec<u8>,
    /// The dry run passed. False: the Mailbox rejects the message, and the
    /// relayer sends it alone to get the `Failed` event.
    accepted: bool,
}

/// One row and the result of its look.
pub(super) type Look = (u32, RelayRow, B256, ControlFlow<Outcome, Prepared>);

/// One row with its message ready to send.
struct Ready {
    index: u32,
    row: RelayRow,
    id: B256,
    prepared: Prepared,
}

/// The transactions for `ready`: the messages to one chain go together. A
/// message that the Mailbox rejects goes alone: it must not stop the others.
fn batches(ready: Vec<Ready>) -> Vec<Vec<Ready>> {
    let mut batches: Vec<Vec<Ready>> = Vec::new();
    for message in ready {
        let (domain, accepted) = (
            message.prepared.dest.origin.domain,
            message.prepared.accepted,
        );
        let fits = |batch: &&mut Vec<Ready>| {
            let first = &batch[0].prepared;
            accepted && first.accepted && first.dest.origin.domain == domain
        };
        match batches.iter_mut().find(fits) {
            Some(batch) => batch.push(message),
            None => batches.push(vec![message]),
        }
    }
    batches
}

impl Relayer {
    /// Records the looks that have nothing to send, and sends the messages
    /// of the other looks.
    pub(super) async fn finish(&self, looks: impl Iterator<Item = Look>) -> Result<()> {
        let mut ready = Vec::new();
        for (index, row, id, look) in looks {
            match look {
                ControlFlow::Continue(prepared) => ready.push(Ready {
                    index,
                    row,
                    id,
                    prepared,
                }),
                ControlFlow::Break(outcome) => self.record(index, row, id, outcome)?,
            }
        }
        for batch in batches(ready) {
            let outcome = self.send(&batch).await;
            for message in batch {
                self.record(message.index, message.row, message.id, outcome.clone())?;
            }
        }
        Ok(())
    }

    /// The dry run of the message of `row` with its `metadata`. `Break`: the
    /// sender paid too little.
    pub(super) async fn prepare(
        &self,
        (dest, relay): (Arc<Chain>, Address),
        row: &RelayRow,
        metadata: Vec<u8>,
        gas: (Option<U256>, bool),
    ) -> Result<ControlFlow<Outcome, Prepared>> {
        let delivery = Delivery {
            metadata: &metadata,
            message: &row.message,
        };
        let accepted = match dry_run(&dest, relay, &delivery, gas).await {
            Ok(accepted) => accepted,
            Err(error) if matches!(error.downcast_ref(), Some(RelayError::Underpaid { .. })) => {
                self.health.record_underpaid();
                return Ok(ControlFlow::Break(Outcome::Drop(format!("{error:#}"))));
            }
            // After an error the next look reads from the next endpoint.
            Err(error) => {
                dest.rotate();
                return Err(error);
            }
        };
        Ok(ControlFlow::Continue(Prepared {
            dest,
            relay,
            metadata,
            accepted,
        }))
    }

    /// Sends the messages of `batch` to the HyperlaneRelay of their chain in
    /// one transaction. The outcome is the same for each of them.
    async fn send(&self, batch: &[Ready]) -> Outcome {
        let domain = self.origin.domain;
        let Prepared { dest, relay, .. } = &batch[0].prepared;
        let destination = dest.origin.domain;
        let deliveries: Vec<_> = batch
            .iter()
            .map(|message| Delivery {
                metadata: &message.prepared.metadata,
                message: &message.row.message,
            })
            .collect();
        match deliver(dest, &self.wallet, *relay, &deliveries).await {
            Ok(Some(hash)) => {
                for Ready { index, id, .. } in batch {
                    self.health
                        .record_delivery(domain, *index, destination, hash);
                    info!(domain, index, %id, destination, %hash, "delivery sent");
                }
                Outcome::Sent
            }
            Ok(None) => Outcome::Wait,
            // After an error the next look reads from the next endpoint.
            Err(error) => {
                dest.rotate();
                Outcome::Retry {
                    fast: false,
                    reason: format!("{error:#}"),
                }
            }
        }
    }
}
