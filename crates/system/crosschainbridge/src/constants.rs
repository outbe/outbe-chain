use alloy_primitives::Address;
use outbe_primitives::addresses::OUTBE_SYSTEM_TX_ADDRESS;
use outbe_system_common::addresses::{DESIS_ADDRESS, HYPERLANE_CONTROLLER_ADDRESS, UPDATE_ADDRESS};

/// Frames that may make an owner call. A sub-call has its frame as `msg.sender`:
/// - the system transaction, for the Cycle tasks and the end-block steps (the Intex messages of
///   Desis and IntexFactory);
/// - Desis, for the messages it sends in a delivery through the hub;
/// - Update, for an approved `upgradeContracts` proposal;
/// - HyperlaneController, for its bootstrap, its ISM rotation and its chain votes.
pub const ALLOWED_CALLERS: &[Address] = &[
    OUTBE_SYSTEM_TX_ADDRESS,
    DESIS_ADDRESS,
    UPDATE_ADDRESS,
    HYPERLANE_CONTROLLER_ADDRESS,
];
