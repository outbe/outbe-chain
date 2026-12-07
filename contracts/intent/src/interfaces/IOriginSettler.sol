// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {OnchainCrossChainOrder, ResolvedCrossChainOrder} from "./OrderTypes.sol";

/// @dev `reason` of OrderSettlementIgnored and OrderRefundIgnored: the order is not open. It is
///      already settled or refunded, or it is unknown.
uint8 constant IGNORED_NOT_OPEN = 1;
/// @dev `reason` of OrderSettlementIgnored and OrderRefundIgnored: the message did not come from
///      the destination IntentRouter of the order.
uint8 constant IGNORED_WRONG_SENDER = 2;

/// @title IOriginSettler
/// @notice Interface for settlement contracts on the origin chain
interface IOriginSettler {
    /// @notice Signals that an order has been opened
    /// @param orderId A unique order identifier within this settlement system
    /// @param resolvedOrder Resolved order that resolve would return if a caller called it instead of open
    event Open(bytes32 indexed orderId, ResolvedCrossChainOrder resolvedOrder);

    /// @notice Emitted when an order is settled
    /// @param orderId The ID of the settled order
    /// @param receiver The address of the order's input token receiver
    event Settled(bytes32 orderId, address receiver);

    /// @notice Emitted when an order is refunded
    /// @param orderId The ID of the refunded order
    /// @param receiver The address of the order's input token receiver
    event Refunded(bytes32 orderId, address receiver);

    /// @notice The IntentRouter did nothing with a settlement of `orderId`. `receiveId` is the hub
    ///         message, zero for a same-chain settlement. `reason`: IGNORED_NOT_OPEN or IGNORED_WRONG_SENDER.
    event OrderSettlementIgnored(bytes32 indexed orderId, bytes32 indexed receiveId, uint8 reason);

    /// @notice The IntentRouter did nothing with a refund of `orderId`, for the reasons of
    ///         OrderSettlementIgnored
    event OrderRefundIgnored(bytes32 indexed orderId, bytes32 indexed receiveId, uint8 reason);

    // ============ Errors ============

    /// @notice Thrown when a nonce has already been used
    error InvalidNonce();

    /// @notice Thrown when the order type doesn't match the expected type
    error InvalidOrderType(bytes32 orderType);

    /// @notice Thrown when the origin domain doesn't match the local domain
    error InvalidOriginDomain(uint32 originDomain);

    /// @notice Thrown when fillDeadline is less than MIN_ORDER_DURATION after the creation block
    error InvalidFillDeadline();

    /// @notice Thrown when the order has a zero amountIn
    error ZeroAmountIn();

    /// @notice Thrown when the order has a zero recipient
    error ZeroRecipient();

    // ============ Functions ============

    /// @notice Opens a cross-chain order
    /// @dev The user calls this method. This method must emit the Open event
    /// @param order The OnchainCrossChainOrder definition
    function open(OnchainCrossChainOrder calldata order) external payable;

    /// @notice Resolves a specific OnchainCrossChainOrder into a generic ResolvedCrossChainOrder
    /// @dev Intended to improve standardized integration of various order types and settlement contracts
    /// @param order The OnchainCrossChainOrder definition
    /// @return ResolvedCrossChainOrder hydrated order data including the inputs and outputs of the order
    function resolve(OnchainCrossChainOrder calldata order) external view returns (ResolvedCrossChainOrder memory);

    /// @notice Checks whether a given nonce is still valid (unused) for an address
    /// @param from The address whose nonce validity is being checked
    /// @param nonce The nonce to check
    /// @return True if the nonce is valid (unused), false otherwise
    function isValidNonce(address from, uint256 nonce) external view returns (bool);
}
