// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.10;

/// @title ISettlementReceiver
/// @notice A contract whose entities a caller settles by paying an ERC20 asset. A payer
/// calls it directly, and the PayNote pool calls it from `IPayNote.settle` to pay with a
/// note. A receiver that the pool can call must also answer ERC-165 `supportsInterface`
/// with true for `type(ISettlementReceiver).interfaceId`.
interface ISettlementReceiver {
    /// @notice Settle entity `id`, paying its cost in `asset`. The caller is the payer.
    /// @dev The caller has approved this contract for `amountCapMinor` of `asset`. The
    /// receiver decides what the settlement costs, reverts if the cost is above
    /// `amountCapMinor`, and takes only the cost from `msg.sender` with `transferFrom`.
    /// The caller pays, so the receiver needs no check of `msg.sender`.
    ///
    /// The PayNote pool passes the spent amount of the note as `amountCapMinor` and
    /// reverts a settlement that took any other amount, so a note must spend exactly
    /// the cost.
    /// @param id Entity to settle inside this contract.
    /// @param asset ERC20 the caller pays in.
    /// @param amountCapMinor The most the caller pays, in `asset` units.
    /// @param data Extra arguments of the receiver. Can be empty.
    function settle(uint256 id, address asset, uint256 amountCapMinor, bytes calldata data) external;
}
