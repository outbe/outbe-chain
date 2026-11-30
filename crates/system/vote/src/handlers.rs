//! Vote target types. The node lists its vote targets in `outbe-runtime`.

pub use outbe_system_common::vote_target::{
    decode_proposal_payload, decode_stored_proposal_payload, TargetAdmission, TargetElectorate,
    TargetExecutionOutcome, VoteTarget, VoteTargetContext, VoteTargetError, VoteTargetHandlers,
    VoteTargetRegistry,
};
