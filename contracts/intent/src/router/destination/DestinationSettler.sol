// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {Address} from "@openzeppelin/contracts/utils/Address.sol";

import {OnchainCrossChainOrder} from "../../interfaces/OrderTypes.sol";
import {IIntentAuction, RESTART_LOW_COLLATERAL, RESTART_LOCK_FAILED} from "../../interfaces/IIntentAuction.sol";
import {ISolverEscrow} from "../../interfaces/ISolverEscrow.sol";
import {OrderData, OrderEncoder} from "../../libs/OrderEncoder.sol";
import {OrderValidator} from "../../libs/OrderValidator.sol";
import {TypeCasts} from "../../libs/TypeCasts.sol";
import {DestinationSettlerBase} from "./DestinationSettlerBase.sol";

/// @title DestinationSettler
/// @notice Destination chain settlement contract for cross-chain swaps with auction
/// @dev Uses external IntentAuction contract via composition (not inheritance)
abstract contract DestinationSettler is DestinationSettlerBase {
    using SafeERC20 for IERC20;

    /// @notice Emitted when the collateral slash on refund fails (e.g. the solver revoked the ERC-6909
    ///         operator grant). The refund itself still completes. The slash is best-effort to
    ///         preserve user-side liveness. A later refund of the same order finds no lock, so it
    ///         does not slash again and emits nothing.
    event CollateralSlashFailed(bytes32 indexed orderId);

    /// @notice Thrown when a settle/refund batch mixes orders from different origin domains.
    ///         The router dispatches the batch to a single domain (order [0]'s). Thus a mixed batch would
    ///         silently mis-route every order whose origin differs and strand its input tokens.
    error MixedOriginDomain(uint32 expected, uint32 got);

    /// @notice Thrown when the filler data is not one ABI-encoded receiver address. The origin
    ///         chain decodes it at settle, so a bad value would make the order impossible to settle
    ///         or refund.
    error InvalidFillerData();

    // ========== CLAIM ==========

    /// @notice Claim an order after quoting ends. This locks the collateral of the winning solver.
    ///         If the winner lacks sufficient collateral, this function restarts the auction
    ///         automatically.
    /// @param _orderId The unique identifier of the order
    /// @param _originData The order data encoded as bytes (OrderData)
    function claimOrder(bytes32 _orderId, bytes calldata _originData) external {
        if (!_isUnknownOrOpened(_statuses().destinationOrderStatus[_orderId])) revert InvalidOrderStatus();
        if (!_intentAuction().isAuctionEnded(_orderId)) revert IIntentAuction.RevealNotEnded();

        (address winner, uint256 outputAmount) = _intentAuction().winner(_orderId);
        OrderData memory orderData = OrderValidator.decodeAndCheck(_originData, _orderId, outputAmount);
        // An order for another chain can never be filled here, so a claim would only lock collateral.
        if (orderData.destinationDomain != _localDomain()) revert InvalidOrderDomain();

        // Check if the winner can cover the collateral. If not, restart the auction.
        ISolverEscrow escrow = _solverEscrow();
        if (address(escrow) != address(0)) {
            address outputToken = TypeCasts.bytes32ToAddress(orderData.outputToken);
            if (!escrow.hasMinCollateral(winner, outputToken, outputAmount)) {
                _intentAuction().restartAuction(_orderId, winner, RESTART_LOW_COLLATERAL);
                return;
            }
        }

        // Lock the collateral before the order is marked CLAIMED. A winner whose collateral the
        // escrow cannot take into custody forfeits the auction instead of blocking the order.
        if (!_onClaimed(_orderId, winner, _originData)) {
            _intentAuction().restartAuction(_orderId, winner, RESTART_LOCK_FAILED);
            return;
        }

        _statuses().destinationOrderStatus[_orderId] = CLAIMED;

        emit OrderClaimed(_orderId, winner, outputAmount);
    }

    // ========== FILL ==========

    /// @notice Fills an auction order (called via fill() from DestinationSettlerBase)
    /// @param _orderId The unique identifier of the order
    /// @param _originData The order data encoded as bytes (OrderData)
    function _fillOrder(bytes32 _orderId, bytes calldata _originData, bytes calldata _fillerData)
        internal
        virtual
        override
    {
        OrderData memory orderData = OrderEncoder.decode(_originData);

        if (_orderId != OrderEncoder.id(orderData)) revert InvalidOrderId();
        if (block.timestamp > orderData.fillDeadline) revert OrderFillExpired();
        if (orderData.destinationDomain != _localDomain()) revert InvalidOrderDomain();

        (address winner, uint256 outputAmount) = _intentAuction().winner(_orderId);
        if (msg.sender != winner) revert NotAWinner();

        // The origin chain settles to `abi.decode(_fillerData, (bytes32))` narrowed to an address.
        if (_fillerData.length != 32 || uint256(bytes32(_fillerData)) > type(uint160).max) {
            revert InvalidFillerData();
        }

        address outputToken = TypeCasts.bytes32ToAddress(orderData.outputToken);
        address recipient = TypeCasts.bytes32ToAddress(orderData.recipient);

        if (outputToken == address(0)) {
            if (outputAmount != msg.value) revert InvalidNativeAmount();
            Address.sendValue(payable(recipient), outputAmount);
        } else {
            IERC20(outputToken).safeTransferFrom(msg.sender, recipient, outputAmount);
        }
    }

    // ========== SETTLE ==========

    /// @dev Settles multiple orders by dispatching the settlement instructions.
    function _settleOrders(
        bytes32[] calldata _orderIds,
        bytes[] memory _ordersOriginData,
        bytes[] memory _ordersFillerData
    ) internal override {
        _dispatchSettle(_requireSameOriginDomain(_ordersOriginData), _orderIds, _ordersFillerData);
    }

    // ========== REFUND ==========

    /// @dev Refunds multiple OnchainCrossChain orders by dispatching refund instructions.
    function _refundOrders(OnchainCrossChainOrder[] calldata _orders, bytes32[] memory _orderIds) internal override {
        bytes[] memory ordersData = new bytes[](_orders.length);
        for (uint256 i = 0; i < _orders.length; i++) {
            ordersData[i] = _orders[i].orderData;
        }
        _dispatchRefund(_requireSameOriginDomain(ordersData), _orderIds);
    }

    /// @dev Returns the shared origin domain of a batch. Reverts if the origin domain of any order
    ///      differs from the first. The whole batch dispatches to this one domain. Thus a mixed batch
    ///      would silently mis-route the divergent orders and strand their input tokens.
    function _requireSameOriginDomain(bytes[] memory _ordersData) private pure returns (uint32 originDomain) {
        originDomain = OrderEncoder.decode(_ordersData[0]).originDomain;
        for (uint256 i = 1; i < _ordersData.length; i++) {
            uint32 got = OrderEncoder.decode(_ordersData[i]).originDomain;
            if (got != originDomain) revert MixedOriginDomain(originDomain, got);
        }
    }

    /// @notice Get order ID for onchain order
    function _getOrderId(OnchainCrossChainOrder calldata _order) internal pure override returns (bytes32) {
        return OrderEncoder.id(OrderEncoder.decode(_order.orderData));
    }

    // ========== COLLATERAL HOOKS ==========

    /// @dev Locks collateral when an order is claimed. The lock takes custody of the winner's
    ///      ERC-6909, which requires a live operator grant. A winner without one cannot be claimed.
    function _onClaimed(bytes32 _orderId, address _solver, bytes calldata _originData)
        internal
        override
        returns (bool)
    {
        ISolverEscrow escrow = _solverEscrow();
        if (address(escrow) == address(0)) return true;

        OrderData memory orderData = OrderEncoder.decode(_originData);
        address outputToken = TypeCasts.bytes32ToAddress(orderData.outputToken);
        (, uint256 outputAmount) = _intentAuction().winner(_orderId);
        uint256 collateralAmount = escrow.collateralAmount(outputAmount);

        try escrow.lockCollateral(_orderId, _solver, outputToken, collateralAmount) {
            return true;
        } catch {
            return false;
        }
    }

    /// @dev Unlocks collateral when an order is successfully filled
    function _onFilled(bytes32 _orderId) internal override {
        ISolverEscrow escrow = _solverEscrow();
        if (address(escrow) == address(0)) return;
        escrow.unlockCollateral(_orderId);
    }

    /// @dev Slashes collateral when a claimed order expires without being filled.
    ///      Best-effort: this hook swallows a revert, so the user's refund still proceeds. The
    ///      CollateralSlashFailed event reports the missed slash. A refund can run again for the same
    ///      order, to send its message again. The first refund consumed the lock, so a later one
    ///      does not slash again.
    function _onSlashed(bytes32 _orderId) internal override {
        ISolverEscrow escrow = _solverEscrow();
        if (address(escrow) == address(0)) return;
        (,, uint256 locked) = escrow.getCollateralLock(_orderId);
        if (locked == 0) return;
        try escrow.slashCollateral(_orderId) {}
        catch {
            emit CollateralSlashFailed(_orderId);
        }
    }

    // ========== ABSTRACT - MESSAGING LAYER ==========

    /**
     * @dev The messaging layer should implement this to dispatch a settlement instruction.
     * @param _originDomain The origin domain of the orders.
     * @param _orderIds The IDs of the orders to settle.
     * @param _ordersFillerData The filler data for the orders.
     */
    function _dispatchSettle(uint32 _originDomain, bytes32[] memory _orderIds, bytes[] memory _ordersFillerData)
        internal
        virtual;

    /**
     * @dev The messaging layer should implement this to dispatch a refunding instruction.
     * @param _originDomain The origin domain of the orders.
     * @param _orderIds The IDs of the orders to refund.
     */
    function _dispatchRefund(uint32 _originDomain, bytes32[] memory _orderIds) internal virtual;
}
