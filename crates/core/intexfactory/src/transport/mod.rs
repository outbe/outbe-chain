//! The Intex messages Outbe sends to the target chains: their bytes, their gas and their send as
//! a remote owner call of CrosschainBridge. Desis and IntexFactory both send through it.

pub mod gas;
pub mod send;
pub mod wire;

#[cfg(test)]
mod tests;
