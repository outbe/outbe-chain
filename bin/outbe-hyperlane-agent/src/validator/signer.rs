//! Per-domain signing: verified leaves become signed checkpoints in the store.
//!
//! Ported from hyperlane-monorepo `agents-v3.0.0`,
//! `rust/main/agents/validator/src/submit.rs` (Apache-2.0, see
//! `LICENSE-APACHE`): the reorg halt of `verify_checkpoint` and
//! `persist_reorg_guard`, the shared halt of `unless_reorg`, and the "never
//! sign a second value" check of `sign_and_submit_checkpoint`. Changes: the
//! store replaces the checkpoint syncer, a halt stops one domain and the
//! process continues, the reorg reporter is a log line in `sync/mod.rs`.
//!
//! Order: one task for each domain. It commits all leaves of a verified
//! batch, the cursor and the signed checkpoint of the last leaf in one
//! transaction. Then it signs every earlier index that has a leaf but no
//! checkpoint, and only then reads the next batch. It also signs the stored
//! leaves before the first read, so a stop between the two steps leaves no
//! index without a checkpoint.
//!
//! Upstream signs the history in a second task (`checkpoint_history_submitter`)
//! because each checkpoint is a slow write to remote storage. Here a
//! signature is a local write of about 50 µs. The read of the leaves from
//! the RPC takes most of the time, and a second task does not make it shorter.
//!
//! Key rotation follows `sign_and_submit_checkpoint`: a stored checkpoint of
//! another key is signed again. Here only the signature may differ, the value
//! must be the same.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy_eips::BlockId;
use alloy_primitives::{Address, Signature, B256};
use alloy_provider::Provider;
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::SolCall;
use eyre::Result;
use tokio::sync::Notify;
use tracing::{error, info, warn};

use crate::abi::IHyperlaneController;
use crate::checkpoint::{Checkpoint, CheckpointWithMessageId, Signed};
use crate::client::eth_call;
use crate::config::OriginConfig;
use crate::errors::{SignerError, StoreError};
use crate::merkle::IncrementalMerkle;
use crate::store::{Leaf, Meta, SignedRoot, Store};
use crate::sync::{wait_next, DomainSync, Origin, Tick, VerifiedBatch};
use crate::validator::liveness::HYPERLANE_CONTROLLER_ADDRESS;

/// Leaves per signing transaction.
const SIGN_PAGE: usize = 1000;
/// Pause before the next try after a store error.
const RETRY_INTERVAL: Duration = Duration::from_secs(5);

/// Signing state of one origin domain.
pub struct DomainSigner {
    origin: Origin,
    store: Arc<Store>,
    key: PrivateKeySigner,
    halted: AtomicBool,
    /// The sync rewinds again and again. See [`DomainSync::stalled`].
    stalled: AtomicBool,
    /// The last final block of the origin chain and the last block that the
    /// sync read. See [`DomainSync::progress`].
    head: AtomicU64,
    scanned: AtomicU64,
    /// The store has the newest leaf of the origin chain. See
    /// [`DomainSync::caught_up`].
    synced: AtomicBool,
    /// The tree of every stored leaf before the next page of
    /// [`Self::sign_page`]. `None` until the first page.
    tree: Mutex<Option<IncrementalMerkle>>,
}

impl DomainSigner {
    /// A domain with a stored reorg flag starts halted.
    pub fn new(origin: Origin, store: Arc<Store>, key: PrivateKeySigner) -> Result<Self> {
        let halted = store.meta(origin.domain, Meta::ReorgFlag)?.is_some();
        Ok(Self {
            origin,
            store,
            key,
            halted: AtomicBool::new(halted),
            stalled: AtomicBool::new(false),
            head: AtomicU64::new(0),
            scanned: AtomicU64::new(0),
            synced: AtomicBool::new(false),
            tree: Mutex::new(None),
        })
    }

    pub fn domain(&self) -> u32 {
        self.origin.domain
    }

    pub fn latest_index(&self) -> Result<Option<u32>> {
        self.store.latest_checkpoint_index(self.domain())
    }

    /// The stored signed checkpoint at `index`, in the upstream JSON type.
    pub fn signed_checkpoint(&self, index: u32) -> Result<Option<Signed<CheckpointWithMessageId>>> {
        stored_checkpoint(&self.store, self.domain(), self.origin.hook, index)
    }

    /// True after a reorg. Only `db clear-reorg` and a restart clear it.
    pub fn halted(&self) -> bool {
        self.halted.load(Ordering::Acquire)
    }

    pub fn stalled(&self) -> bool {
        self.stalled.load(Ordering::Relaxed)
    }

    /// The last final block of the origin chain and the number of blocks
    /// that the sync did not read yet. `None` before the first read.
    pub fn progress(&self) -> Option<(u64, u64)> {
        let head = self.head.load(Ordering::Relaxed);
        let scanned = self.scanned.load(Ordering::Relaxed);
        (head > 0).then(|| (head, head.saturating_sub(scanned)))
    }

    /// True when the store has the newest leaf of the origin chain. The
    /// relayer starts at that leaf.
    pub fn synced(&self) -> bool {
        self.synced.load(Ordering::Relaxed)
    }

    /// Syncs and signs the domain until a reorg halts it. A domain with a
    /// stored reorg flag does not start.
    pub async fn run(self: Arc<Self>, config: OriginConfig, ws_wake: Option<Arc<Notify>>) {
        let domain = self.domain();
        if self.halted() {
            error!(
                domain,
                "reorg flag is set: the domain stays halted. Fix the cause, stop the daemon, then run `db clear-reorg`"
            );
            return;
        }
        let interval = Duration::from_secs(config.interval_secs);
        let mut sync = None;
        while !self.halted() {
            // Before each read: every stored leaf has a checkpoint. This
            // covers a start, a key rotation and an earlier failed write.
            if !self.stored_leaves_signed().await {
                continue;
            }
            if sync.is_none() {
                sync = DomainSync::new(self.origin.clone(), &config, self.store.clone())
                    .inspect_err(|error| warn!(domain, %error, "sync start failed"))
                    .ok();
            }
            if let Some(s) = &mut sync {
                let tick = s.tick().await;
                self.stalled.store(s.stalled(), Ordering::Relaxed);
                let (head, scanned) = s.progress();
                self.head.store(head, Ordering::Relaxed);
                self.scanned.store(scanned, Ordering::Relaxed);
                if !self.apply(tick).await {
                    sync = None;
                }
            }
            // After the commit: the leaves of the batch are in the store.
            let synced = sync.as_ref().is_some_and(DomainSync::caught_up);
            self.synced.store(synced, Ordering::Relaxed);
            if !self.halted() {
                wait_next(interval, ws_wake.as_deref()).await;
            }
        }
        error!(domain, "domain halted: signing stopped");
    }

    fn value(&self, index: u32, root: B256, message_id: B256) -> CheckpointWithMessageId {
        checkpoint_value(self.domain(), self.origin.hook, index, root, message_id)
    }

    fn sign(&self, index: u32, root: B256, message_id: B256) -> Result<SignedRoot> {
        let value = self.value(index, root, message_id);
        Ok(SignedRoot {
            root,
            signature: Signed::sign(value, &self.key)?.signature_bytes(),
        })
    }

    /// True when the stored signature does not recover to the current key.
    fn other_signer(&self, index: u32, stored: &SignedRoot, message_id: B256) -> bool {
        let signer = Signature::try_from(&stored.signature[..])
            .ok()
            .and_then(|signature| {
                let value = self.value(index, stored.root, message_id);
                Signed { value, signature }.recover().ok()
            });
        signer != Some(self.key.address())
    }

    /// Commits the leaves and the cursor of `batch`, and the signed
    /// checkpoint of its last leaf, in one transaction. Then signs the other
    /// leaves. The root of the last leaf comes from the endpoint vote, so
    /// [`Self::sign_page`] compares its own root with it.
    pub async fn commit(&self, batch: &VerifiedBatch) -> Result<()> {
        if self.halted() {
            return Err(SignerError::Halted(self.domain()).into());
        }
        let leaves: Vec<(u32, Leaf)> = batch
            .leaves
            .iter()
            .map(|l| {
                let leaf = Leaf {
                    message_id: l.message_id,
                    block: l.block,
                };
                (l.index, leaf)
            })
            .collect();
        let mut signed = Vec::new();
        if let Some(last) = batch.leaves.last() {
            signed.push((
                last.index,
                self.sign(last.index, last.root, last.message_id)?,
            ));
        }
        if let Err(error) = self
            .store
            .commit_batch(self.domain(), &leaves, &signed, batch.cursor)
        {
            self.halt_on_conflict(&error).await;
            return Err(error);
        }
        self.sign_stored().await
    }

    /// Uses the result of one sync tick: commits a batch, halts on a reorg.
    /// False: the commit failed. The sync state may be ahead of the store, so
    /// the sync must start again from the store.
    async fn apply(&self, tick: Result<Tick>) -> bool {
        let domain = self.domain();
        match tick {
            Ok(Tick::Batch(batch)) => {
                if let Err(error) = self.commit(&batch).await {
                    warn!(domain, %error, "commit failed; the sync starts again from the store");
                    return false;
                }
            }
            Ok(Tick::Idle) => {}
            Ok(Tick::Reorg {
                index,
                local,
                observed,
            }) => {
                self.halt(format!(
                    "index {index}: the origin chain has {observed}, the local history has {local}"
                ))
                .await
            }
            Err(error) => warn!(domain, %error, "sync tick failed"),
        }
        true
    }

    /// Signs the stored leaves. False after an error: it waits, and the
    /// caller tries again.
    async fn stored_leaves_signed(&self) -> bool {
        let Err(error) = self.sign_stored().await else {
            return true;
        };
        warn!(domain = self.domain(), %error, "signing of the stored leaves failed");
        tokio::time::sleep(RETRY_INTERVAL).await;
        false
    }

    /// Signs every stored leaf without a checkpoint, in index order. A
    /// conflict halts the domain.
    async fn sign_stored(&self) -> Result<()> {
        loop {
            match self.sign_page() {
                // ponytail: a full page holds the runtime thread for about
                // 50 ms; move it to spawn_blocking if other tasks wait.
                Ok(true) => tokio::task::yield_now().await,
                Ok(false) => return Ok(()),
                Err(error) => {
                    self.halt_on_conflict(&error).await;
                    return Err(error);
                }
            }
        }
    }

    /// Signs and stores one page of unsigned leaves after the tree. Returns
    /// true when more leaves may follow. The tree holds every leaf before the
    /// page. It is built once, from the stored leaves before the first
    /// unsigned index, and moves only after a successful write.
    ///
    /// Until a key completes one pass, the pass starts at index 0 and signs
    /// again each stored checkpoint of another key (`Meta::Signer`).
    fn sign_page(&self) -> Result<bool> {
        let mut tree = self.tree.lock().expect("signing tree lock");
        let domain = self.domain();
        let me = self.key.address();
        // ponytail: a pass after a key change recovers every stored signature
        // (about 50 µs each, minutes for millions); a rotation is rare.
        let resign = self.store.meta(domain, Meta::Signer)?.as_deref() != Some(me.as_slice());
        let mut next = match &*tree {
            Some(tree) => tree.clone(),
            None => {
                let first = if resign {
                    0
                } else {
                    match self.store.first_unsigned_index(domain)? {
                        Some(first) => first,
                        None => self.store.leaf_count(domain)?,
                    }
                };
                let mut rebuilt = IncrementalMerkle::default();
                self.store
                    .for_each_leaf(domain, first, |_, leaf| rebuilt.ingest(leaf.message_id))?;
                info!(domain, first_unsigned = first, "signing starts");
                *tree = Some(rebuilt.clone());
                rebuilt
            }
        };
        let page = self
            .store
            .leaves_from(domain, next.count() as u32, SIGN_PAGE)?;
        let mut signed = Vec::new();
        let mut resigned = Vec::new();
        for (index, leaf, stored) in &page {
            next.ingest(leaf.message_id);
            let root = next.root();
            match stored {
                // Same value and another key: sign it again (key rotation).
                Some(stored)
                    if stored.root == root
                        && resign
                        && self.other_signer(*index, stored, leaf.message_id) =>
                {
                    resigned.push((*index, self.sign(*index, root, leaf.message_id)?))
                }
                // Already signed with this value (`commit` signs the last
                // leaf of each batch): keep it.
                Some(stored) if stored.root == root => {}
                // Never sign a second value for a signed index.
                Some(stored) => {
                    return Err(SignerError::RootConflict {
                        domain,
                        index: *index,
                        signed: stored.root,
                        derived: root,
                    }
                    .into())
                }
                None => signed.push((*index, self.sign(*index, root, leaf.message_id)?)),
            }
        }
        self.store.put_checkpoints(domain, &signed)?;
        if !resigned.is_empty() {
            warn!(
                domain,
                count = resigned.len(),
                "signed again the checkpoints of another key"
            );
            self.store.resign_checkpoints(domain, &resigned)?;
        }
        *tree = Some(next);
        let more = page.len() == SIGN_PAGE;
        if !more && resign {
            self.store.set_meta(domain, Meta::Signer, me.as_slice())?;
        }
        Ok(more)
    }

    /// Halts on a conflict of the store (`CheckpointConflict`) or of the
    /// signing pass (`RootConflict`). Other errors do not halt.
    async fn halt_on_conflict(&self, error: &eyre::Report) {
        let conflict = match (
            error.downcast_ref::<StoreError>(),
            error.downcast_ref::<SignerError>(),
        ) {
            (Some(conflict @ StoreError::CheckpointConflict { .. }), _) => conflict.to_string(),
            (_, Some(conflict @ SignerError::RootConflict { .. })) => conflict.to_string(),
            _ => return,
        };
        self.halt(conflict).await;
    }

    /// Stops signing of this domain, then writes the reorg flag.
    /// It retries until the flag is durable, so a restart cannot sign again.
    async fn halt(&self, reason: String) {
        self.halted.store(true, Ordering::Release);
        let domain = self.domain();
        error!(
            domain,
            reason,
            "conflicting signed checkpoint, most likely a reorg. Signing of this domain is halted. Do NOT clear the reorg flag until the cause is known"
        );
        while let Err(error) = self
            .store
            .set_meta(domain, Meta::ReorgFlag, reason.as_bytes())
        {
            error!(domain, %error, "reorg flag write failed; retrying. Do NOT restart: the flag is not durable yet");
            tokio::time::sleep(RETRY_INTERVAL).await;
        }
    }

    /// Reads `submittedIndex(validator, domain)` from the controller and
    /// compares it with the local store. See [`history_lost`].
    pub async fn check_history(&self, outbe: &impl Provider, validator: Address) -> Result<bool> {
        let call = IHyperlaneController::submittedIndexCall {
            validator,
            domain: self.domain(),
        };
        let out = eth_call(
            outbe,
            HYPERLANE_CONTROLLER_ADDRESS,
            call.abi_encode(),
            BlockId::latest(),
        )
        .await?;
        let submitted = IHyperlaneController::submittedIndexCall::abi_decode_returns(&out)?;
        let local = self.store.latest_checkpoint_index(self.domain())?;
        Ok(history_lost(self.domain(), submitted, local))
    }
}

fn checkpoint_value(
    domain: u32,
    hook: Address,
    index: u32,
    root: B256,
    message_id: B256,
) -> CheckpointWithMessageId {
    CheckpointWithMessageId {
        checkpoint: Checkpoint {
            merkle_tree_hook_address: hook.into_word(),
            mailbox_domain: domain,
            root,
            index,
        },
        message_id,
    }
}

/// The stored signed checkpoint of `domain` at `index`, signed for `hook`.
/// `None` when the leaf or the signed root is not stored.
pub fn stored_checkpoint(
    store: &Store,
    domain: u32,
    hook: Address,
    index: u32,
) -> Result<Option<Signed<CheckpointWithMessageId>>> {
    let (Some(leaf), Some(stored)) = (store.leaf(domain, index)?, store.checkpoint(domain, index)?)
    else {
        return Ok(None);
    };
    Ok(Some(Signed {
        value: checkpoint_value(domain, hook, index, stored.root, leaf.message_id),
        signature: Signature::try_from(&stored.signature[..])?,
    }))
}

/// True when the controller has a higher submitted index than the latest
/// local checkpoint: the local history was lost (for example a new disk).
/// Signing continues. The roots come again from the chain and the endpoint
/// vote, and RFC 6979 signatures are deterministic.
pub fn history_lost(domain: u32, submitted: u32, local: Option<u32>) -> bool {
    let lost = submitted > local.unwrap_or(0);
    if lost {
        warn!(
            domain,
            submitted,
            ?local,
            "the controller has a higher submitted index than the local store: local signing history was lost"
        );
    }
    lost
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::tests::{mock_rpc, MockChain};
    use crate::sync::SyncedLeaf;

    fn key() -> PrivateKeySigner {
        PrivateKeySigner::from_bytes(&B256::repeat_byte(7)).unwrap()
    }

    fn origin(domain: u32, hook: Address) -> Origin {
        Origin {
            domain,
            hook,
            validator_announce: Address::ZERO,
            mailbox: Address::ZERO,
            start_block: 1,
        }
    }

    /// The Outbe testnet vector: domain, hook and 43 leaves.
    fn testnet() -> (u32, Address, Vec<B256>, serde_json::Value) {
        let v: serde_json::Value =
            serde_json::from_str(crate::test_vectors::OUTBE_TESTNET_CHECKPOINTS).unwrap();
        let domain = v["domain"].as_u64().unwrap() as u32;
        let hook = serde_json::from_value(v["merkle_tree_hook"].clone()).unwrap();
        let leaves = serde_json::from_value(v["leaves"].clone()).unwrap();
        (domain, hook, leaves, v)
    }

    /// A verified batch of `ids` after `before` stored leaves.
    fn batch(domain: u32, before: &[B256], ids: &[B256], cursor: u64) -> VerifiedBatch {
        let mut tree = IncrementalMerkle::default();
        before.iter().for_each(|id| tree.ingest(*id));
        let leaves = ids
            .iter()
            .map(|id| {
                tree.ingest(*id);
                SyncedLeaf {
                    index: tree.index().unwrap(),
                    message_id: *id,
                    block: cursor,
                    root: tree.root(),
                }
            })
            .collect();
        VerifiedBatch {
            domain,
            leaves,
            cursor,
        }
    }

    fn sign_all(signer: &DomainSigner) {
        while signer.sign_page().unwrap() {}
    }

    /// Every stored checkpoint recovers to the key and has the root of an
    /// independent tree.
    fn assert_all_signed(store: &Store, domain: u32, hook: Address, leaves: &[B256]) {
        let mut tree = IncrementalMerkle::default();
        for (i, id) in leaves.iter().enumerate() {
            tree.ingest(*id);
            let stored = store.checkpoint(domain, i as u32).unwrap().expect("signed");
            assert_eq!(stored.root, tree.root(), "index {i}");
            let signed = Signed {
                value: CheckpointWithMessageId {
                    checkpoint: Checkpoint {
                        merkle_tree_hook_address: hook.into_word(),
                        mailbox_domain: domain,
                        root: stored.root,
                        index: i as u32,
                    },
                    message_id: *id,
                },
                signature: alloy_primitives::Signature::try_from(&stored.signature[..]).unwrap(),
            };
            assert_eq!(signed.recover().unwrap(), key().address());
        }
        assert_eq!(store.first_unsigned_index(domain).unwrap(), None);
    }

    #[tokio::test]
    async fn a_batch_signs_every_index() {
        let (domain, hook, ids, v) = testnet();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let signer = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();

        signer
            .commit(&batch(domain, &[], &ids[..30], 100))
            .await
            .unwrap();
        assert_eq!(store.leaf_count(domain).unwrap(), 30);
        assert_eq!(store.cursor(domain).unwrap(), Some(100));
        assert_eq!(store.latest_checkpoint_index(domain).unwrap(), Some(29));
        assert_all_signed(&store, domain, hook, &ids[..30]);

        // A batch after a pass that found nothing to sign: `commit` alone
        // signs every index of the batch, not only the last one.
        signer
            .commit(&batch(domain, &ids[..30], &ids[30..], 200))
            .await
            .unwrap();
        assert_all_signed(&store, domain, hook, &ids);

        // The roots at the checkpoints of the testnet validators are equal.
        for c in v["checkpoints"].as_array().unwrap() {
            let index = c["index"].as_u64().unwrap() as u32;
            let root: B256 = serde_json::from_value(c["root"].clone()).unwrap();
            assert_eq!(store.checkpoint(domain, index).unwrap().unwrap().root, root);
        }
    }

    #[test]
    fn signing_resumes_and_skips_same_values() {
        let (domain, hook, ids, _) = testnet();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let signer = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();
        let leaves: Vec<(u32, Leaf)> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let leaf = Leaf {
                    message_id: *id,
                    block: 1,
                };
                (i as u32, leaf)
            })
            .collect();
        store.commit_batch(domain, &leaves, &[], 1).unwrap();

        // A partial run before a restart: 0..20 and 25 are signed.
        let mut tree = IncrementalMerkle::default();
        let mut partial = Vec::new();
        for (i, id) in ids.iter().enumerate().take(26) {
            tree.ingest(*id);
            if i < 20 || i == 25 {
                partial.push((i as u32, signer.sign(i as u32, tree.root(), *id).unwrap()));
            }
        }
        store.put_checkpoints(domain, &partial).unwrap();
        let kept = store.checkpoint(domain, 25).unwrap();

        // A new signer resumes at index 20 and keeps index 25.
        let signer = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();
        sign_all(&signer);
        assert_all_signed(&store, domain, hook, &ids);
        assert_eq!(store.checkpoint(domain, 25).unwrap(), kept);

        // A replay over signed indexes with the same values writes nothing.
        *signer.tree.lock().unwrap() = Some(IncrementalMerkle::default());
        assert!(!signer.sign_page().unwrap());
        assert_eq!(
            signer.tree.lock().unwrap().as_ref().unwrap().count(),
            ids.len()
        );
        assert!(!signer.halted());
    }

    #[tokio::test]
    async fn a_new_key_signs_the_history_again() {
        let (domain, hook, ids, _) = testnet();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let old_key = PrivateKeySigner::from_bytes(&B256::repeat_byte(3)).unwrap();
        let old = DomainSigner::new(origin(domain, hook), store.clone(), old_key).unwrap();
        old.commit(&batch(domain, &[], &ids, 100)).await.unwrap();
        assert_eq!(store.first_unsigned_index(domain).unwrap(), None);

        // Same values, new key: every index is signed again with the new key.
        let new = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();
        sign_all(&new);
        assert_all_signed(&store, domain, hook, &ids);
        assert_eq!(
            store.meta(domain, Meta::Signer).unwrap().as_deref(),
            Some(key().address().as_slice())
        );
        let latest = new.signed_checkpoint(42).unwrap().unwrap();
        assert_eq!(latest.recover().unwrap(), key().address());
        assert_eq!(new.signed_checkpoint(43).unwrap(), None);
    }

    #[tokio::test]
    async fn different_root_at_a_signed_index_halts_the_domain() {
        let (domain, hook, ids, _) = testnet();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let leaves: Vec<(u32, Leaf)> = (0..5)
            .map(|i| {
                let leaf = Leaf {
                    message_id: ids[i],
                    block: 1,
                };
                (i as u32, leaf)
            })
            .collect();
        let wrong = SignedRoot {
            root: B256::repeat_byte(0xee),
            signature: [1; 65],
        };
        store
            .commit_batch(domain, &leaves, &[(2, wrong)], 1)
            .unwrap();
        let signer = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();

        // The signing pass halts the domain and writes nothing of the page.
        assert!(signer.sign_stored().await.is_err());
        assert!(signer.halted());
        let flag = store.meta(domain, Meta::ReorgFlag).unwrap().unwrap();
        assert!(String::from_utf8(flag)
            .unwrap()
            .contains("differs from the leaf root"));
        assert_eq!(store.checkpoint(domain, 0).unwrap(), None);
        assert_eq!(store.checkpoint(domain, 2).unwrap(), Some(wrong));

        // The live loop refuses a new batch.
        let err = signer
            .commit(&batch(domain, &ids[..5], &ids[5..6], 2))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("halted"), "{err}");
        assert_eq!(store.leaf_count(domain).unwrap(), 5);

        // A restart keeps the domain halted.
        let signer = DomainSigner::new(origin(domain, hook), store.clone(), key()).unwrap();
        assert!(signer.halted());

        // A conflict that the store returns also halts. Another store error
        // does not.
        let other = DomainSigner::new(origin(9, hook), store.clone(), key()).unwrap();
        store.commit_batch(9, &leaves, &[(2, wrong)], 1).unwrap();
        let gap = store.commit_batch(9, &leaves[..1], &[], 1).unwrap_err();
        other.halt_on_conflict(&gap).await;
        assert!(!other.halted());
        let second = SignedRoot {
            signature: [2; 65],
            ..wrong
        };
        let conflict = store.put_checkpoints(9, &[(2, second)]).unwrap_err();
        other.halt_on_conflict(&conflict).await;
        assert!(other.halted());
        let flag = store.meta(9, Meta::ReorgFlag).unwrap().unwrap();
        assert!(String::from_utf8(flag).unwrap().contains("different root"));
    }

    #[tokio::test]
    async fn reorg_tick_halts_one_domain_only() {
        let ids = [
            B256::repeat_byte(1),
            B256::repeat_byte(2),
            B256::repeat_byte(3),
        ];
        let leaves = vec![(ids[0], 10), (ids[1], 60), (ids[2], 90)];
        let chain = MockChain::new(leaves);
        let a = mock_rpc(chain.clone()).await;
        let c = mock_rpc(chain.clone()).await;
        let config: OriginConfig = toml::from_str(&format!(
            "domain = 5\nrpc_urls = [\"{a}\", \"{c}\"]\nreorg_period = 0\ninterval_secs = 1"
        ))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let signer =
            Arc::new(DomainSigner::new(origin(5, Address::ZERO), store.clone(), key()).unwrap());
        let run = tokio::spawn(signer.clone().run(config, None));

        // The first tick commits 3 leaves and signs them.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while store.first_unsigned_index(5).unwrap().is_some() || store.leaf_count(5).unwrap() < 3 {
            assert!(tokio::time::Instant::now() < deadline, "not signed in time");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_all_signed(&store, 5, Address::ZERO, &ids);

        // Both endpoints now report another root at index 2.
        chain.lock().unwrap().root = Some(B256::repeat_byte(0xee));
        tokio::time::timeout(Duration::from_secs(10), run)
            .await
            .expect("the loop stops")
            .unwrap();
        assert!(signer.halted());
        let flag = store.meta(5, Meta::ReorgFlag).unwrap().unwrap();
        assert!(String::from_utf8(flag).unwrap().contains("index 2"));

        // Another domain on the same store keeps signing.
        let other = DomainSigner::new(origin(6, Address::ZERO), store.clone(), key()).unwrap();
        other.commit(&batch(6, &[], &ids, 7)).await.unwrap();
        assert_all_signed(&store, 6, Address::ZERO, &ids);
        assert_eq!(store.meta(6, Meta::ReorgFlag).unwrap(), None);
    }

    #[tokio::test]
    async fn a_domain_with_the_flag_does_not_start() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        store
            .set_meta(5, Meta::ReorgFlag, b"earlier reorg")
            .unwrap();
        let signer =
            Arc::new(DomainSigner::new(origin(5, Address::ZERO), store.clone(), key()).unwrap());
        assert!(signer.halted());
        let config: OriginConfig =
            toml::from_str("domain = 5\nrpc_urls = [\"http://127.0.0.1:1\"]\nreorg_period = 0")
                .unwrap();
        tokio::time::timeout(Duration::from_secs(1), signer.run(config, None))
            .await
            .expect("returns at once");
        assert_eq!(store.leaf_count(5).unwrap(), 0);
        assert_eq!(store.domains().unwrap(), vec![5]);
    }

    #[test]
    fn history_lost_when_the_controller_is_ahead() {
        assert!(history_lost(1, 10, Some(4)));
        assert!(history_lost(1, 3, None));
        assert!(!history_lost(1, 4, Some(4)));
        assert!(!history_lost(1, 4, Some(9)));
        assert!(!history_lost(1, 0, None));
    }
}
