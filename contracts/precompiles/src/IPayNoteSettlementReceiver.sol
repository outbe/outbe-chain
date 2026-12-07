// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.10;

/// @title IPayNoteSettlementReceiver
/// @notice A contract that the PayNote pool can settle with a note. The pool calls it from
/// `IPayNote.settle`. The receiver must also answer ERC-165 `supportsInterface` with true
/// for `type(IPayNoteSettlementReceiver).interfaceId`.
interface IPayNoteSettlementReceiver {
    /// @notice Settle entity `id` with `amount` of `asset`.
    /// @dev The caller has approved this contract for `amount` of `asset`. The receiver
    /// must take exactly `amount` from `msg.sender` with `transferFrom`, or revert: the
    /// pool reverts a settlement that took any other amount. The receiver decides what
    /// `amount` of `asset` buys, and must revert if it does not pay for `id`. The caller
    /// is the payer, so the receiver needs no check of `msg.sender`.
    /// @param id entity id inside that contact to perform settlement for
    /// @param asset paynote asset
    /// @param amount paynote amount
    /// @param data extra data encoded in the proof, can be empty
    function settleWithPayNote(uint256 id, address asset, uint256 amount, bytes calldata data) external;
}
