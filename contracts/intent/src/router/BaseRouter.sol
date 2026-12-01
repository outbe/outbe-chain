// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {OriginSettler} from "./origin/OriginSettler.sol";
import {DestinationSettler} from "./destination/DestinationSettler.sol";
import {IIntentAuction} from "../interfaces/IIntentAuction.sol";
import {ISolverEscrow} from "../interfaces/ISolverEscrow.sol";
import {ITheCompact} from "the-compact/src/interfaces/ITheCompact.sol";

/**
 * @title BaseRouter
 * @notice Shared base for all messaging-layer routers (LayerZero, Hyperlane, etc.)
 * @dev Contains Compact, IntentAuction and SolverEscrow config.
 *      Messaging-specific logic (_dispatchSettleCrossChain, _dispatchRefundCrossChain, _localDomain)
 *      stays abstract. Concrete implementations supply it.
 */
abstract contract BaseRouter is OriginSettler, DestinationSettler, OwnableUpgradeable {
    // ============ Immutables ============

    /// @notice The Compact contract - canonical token custody (same address on all chains)
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    ITheCompact public immutable COMPACT;

    /// @notice Resource lock tag for origin chain deposits.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    bytes12 public immutable LOCK_TAG;

    /// @notice The SolverEscrow contract - solver collateral management (address(0) if disabled)
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    ISolverEscrow public immutable SOLVER_ESCROW;

    /// @notice The IntentAuction contract - competitive solver selection. It is immutable. Replacing it
    ///         would strand the quotes of in-flight orders in the old contract. Thus it is fixed in
    ///         the implementation, and only a router upgrade can swap it.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    IIntentAuction public immutable intentAuction;

    // ============ Errors ============

    /// @notice Thrown when The Compact address is zero
    error InvalidCompact();

    /// @notice Thrown when The Auction address is zero
    error InvalidAuction();

    /// @notice Thrown when the resource lock tag is zero
    error InvalidLockTag();

    /// @notice Thrown when the caller attaches native value to a same-chain settle or refund. That path
    ///         forwards no bridge fee, so without this check the ETH would be trapped in the router.
    error UnexpectedNativeValue();

    // ============ Constructor ============

    /**
     * @param compact_ The Compact contract address.
     * @param lockTag_ Resource lock tag from RouterAllocator.buildLockTag().
     * @param escrow_  SolverEscrow address (address(0) to disable collateral checks).
     * @param auction_ IntentAuction contract address (fixed for the router's lifetime).
     */
    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address compact_, bytes12 lockTag_, address escrow_, address auction_) {
        if (compact_ == address(0)) revert InvalidCompact();
        if (lockTag_ == bytes12(0)) revert InvalidLockTag();
        if (auction_ == address(0)) revert InvalidAuction();
        COMPACT = ITheCompact(compact_);
        LOCK_TAG = lockTag_;
        SOLVER_ESCROW = ISolverEscrow(escrow_);
        intentAuction = IIntentAuction(auction_);
    }

    // ============ RouterAccessors Overrides ============

    function _compact() internal view override returns (ITheCompact) {
        return COMPACT;
    }

    function _lockTag() internal view override returns (bytes12) {
        return LOCK_TAG;
    }

    function _intentAuction() internal view override returns (IIntentAuction) {
        return intentAuction;
    }

    function _solverEscrow() internal view override returns (ISolverEscrow) {
        return SOLVER_ESCROW;
    }

    // ============ Same-Chain Dispatch ============

    /// @dev Routes settlement. Same-chain calls _handleSettleOrder directly. Cross-chain delegates.
    function _dispatchSettle(uint32 _originDomain, bytes32[] memory _orderIds, bytes[] memory _ordersFillerData)
        internal
        override
    {
        if (_originDomain == _localDomain()) {
            if (msg.value != 0) revert UnexpectedNativeValue();
            bytes32 self = bytes32(uint256(uint160(address(this))));
            for (uint256 i = 0; i < _orderIds.length; i++) {
                bytes32 receiver = abi.decode(_ordersFillerData[i], (bytes32));
                // No message carries a same-chain settlement, so it has no receive id.
                _handleSettleOrder(_originDomain, self, bytes32(0), _orderIds[i], receiver);
            }
            return;
        }
        _dispatchSettleCrossChain(_originDomain, _orderIds, _ordersFillerData);
    }

    /// @dev Routes refund. Same-chain calls _handleRefundOrder directly. Cross-chain delegates.
    function _dispatchRefund(uint32 _originDomain, bytes32[] memory _orderIds) internal override {
        if (_originDomain == _localDomain()) {
            if (msg.value != 0) revert UnexpectedNativeValue();
            bytes32 self = bytes32(uint256(uint160(address(this))));
            for (uint256 i = 0; i < _orderIds.length; i++) {
                _handleRefundOrder(_originDomain, self, bytes32(0), _orderIds[i]);
            }
            return;
        }
        _dispatchRefundCrossChain(_originDomain, _orderIds);
    }

    // ============ Abstract - cross-chain messaging (implemented by concrete router) ============

    function _dispatchSettleCrossChain(
        uint32 _originDomain,
        bytes32[] memory _orderIds,
        bytes[] memory _ordersFillerData
    ) internal virtual;

    function _dispatchRefundCrossChain(uint32 _originDomain, bytes32[] memory _orderIds) internal virtual;
}
