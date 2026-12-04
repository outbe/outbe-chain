//! PayNote transfer-redeem proof profile: one locked transfer note in, a spend to
//! a public context and an optional ordinary change note out.
#[cfg(feature = "alloy")]
pub use crate::noir::paynote_transfer_redeem::alloy;
pub use crate::noir::paynote_transfer_redeem::{
    decode_public_inputs, encode_combined_proof, PaynoteTransferRedeem, PublicInputs, Witness,
};
