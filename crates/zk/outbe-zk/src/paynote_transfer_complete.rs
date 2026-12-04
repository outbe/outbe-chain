//! PayNote transfer-complete proof profile: one locked transfer note in, one ordinary note
//! out. Serves the recipient's accept and decline and the sender's return.
#[cfg(feature = "alloy")]
pub use crate::noir::paynote_transfer_complete::alloy;
pub use crate::noir::paynote_transfer_complete::{
    decode_public_inputs, encode_combined_proof, PaynoteTransferComplete, PublicInputs, Witness,
};
