//! Block lifecycle hook for proposal tally.

use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::Result;

use crate::handlers::VoteTargetRegistry;
use crate::schema::Vote;

/// Lifecycle hooks for vote runtime processing.
pub struct VoteLifecycle;

impl VoteLifecycle {
    /// Tally expired proposals and dispatch approved ones at the current block.
    ///
    /// In production, the registry is the vote target list of `outbe-runtime`.
    pub fn begin_block_with_handlers(
        ctx: &BlockRuntimeContext,
        registry: &VoteTargetRegistry,
    ) -> Result<()> {
        let mut governance = Vote::new(ctx.storage.clone());
        governance.process_begin_block(ctx, registry)
    }
}
