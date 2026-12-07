//! Minimal ERC-20 for the in-memory test provider: balances that follow `transferFrom`.

use std::collections::HashMap;

use alloy_primitives::{Address, Bytes, U256};

use super::SubCallInput;

const BALANCE_OF: [u8; 4] = [0x70, 0xa0, 0x82, 0x31];
const TRANSFER_FROM: [u8; 4] = [0x23, 0xb8, 0x72, 0xdd];
const TRANSFER: [u8; 4] = [0xa9, 0x05, 0x9c, 0xbb];
const APPROVE: [u8; 4] = [0x09, 0x5e, 0xa7, 0xb3];

/// Balances of the tracked tokens, by token and then by account.
#[derive(Debug, Clone, Default)]
pub(super) struct Erc20Stub {
    balances: HashMap<Address, HashMap<Address, U256>>,
}

impl Erc20Stub {
    pub(super) fn track(&mut self, token: Address) {
        self.balances.entry(token).or_default();
    }

    /// Books a `transferFrom(from, to, amount)` sent to a tracked token.
    pub(super) fn book_transfer(&mut self, input: &SubCallInput) {
        let Some(balances) = self.balances.get_mut(&input.target) else {
            return;
        };
        let data = input.calldata.as_ref();
        if data.len() != 4 + 3 * 32 || data[..4] != TRANSFER_FROM {
            return;
        }
        let from = Address::from_slice(&data[16..36]);
        let to = Address::from_slice(&data[48..68]);
        let amount = U256::from_be_slice(&data[68..100]);
        let held = balances.entry(from).or_default();
        *held = held.saturating_sub(amount);
        let held = balances.entry(to).or_default();
        *held = held.saturating_add(amount);
    }

    /// The answer of a tracked token: the balance for `balanceOf(account)`, and `true`
    /// for `transferFrom`, `transfer` and `approve`.
    pub(super) fn answer(&self, input: &SubCallInput) -> Option<Bytes> {
        let balances = self.balances.get(&input.target)?;
        let data = input.calldata.as_ref();
        let selector = data.first_chunk::<4>()?;
        let answer = if *selector == BALANCE_OF && data.len() == 4 + 32 {
            let account = Address::from_slice(&data[16..36]);
            balances.get(&account).copied().unwrap_or_default()
        } else if [TRANSFER_FROM, TRANSFER, APPROVE].contains(selector) {
            U256::ONE
        } else {
            return None;
        };
        Some(answer.to_be_bytes::<32>().into())
    }
}
