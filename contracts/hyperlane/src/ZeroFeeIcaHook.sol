// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {IPostDispatchHook} from "@hyperlane-xyz/core/contracts/interfaces/hooks/IPostDispatchHook.sol";
import {Message} from "@hyperlane-xyz/core/contracts/libs/Message.sol";

/**
 * @dev Required Mailbox hook for the Interchain Account router.
 *
 * The HyperlaneRelay asks no fee for a message of the router: see
 * {HyperlaneRelay-FREE_SENDER}. The sender of such a message is the router, for each caller of the
 * router. Only CrosschainBridge on Outbe or IntexAuctionTargetRouter on a target may use it.
 *
 * The Mailbox runs its required hook even when the caller selects another dispatch hook.
 * Messages from other senders keep their usual fee policy.
 */
contract ZeroFeeIcaHook is IPostDispatchHook {
    using Message for bytes;

    /// @dev `MessageType.CALLS` of the InterchainAccountMessage of Hyperlane.
    bytes1 private constant CALLS = 0x00;

    /// @dev The sender exempt from IGP on this chain.
    address public immutable ICA_ROUTER;

    /// @dev The only owner of an Interchain Account that can send through the router.
    address public immutable ALLOWED_OWNER;

    /// @dev The message is not a call message of an Interchain Account of {ALLOWED_OWNER}.
    error UnauthorizedIcaCall();

    /// @dev The hook takes no payment.
    error ValueNotZero();

    constructor(address icaRouter, address allowedOwner) {
        require(icaRouter != address(0) && allowedOwner != address(0), UnauthorizedIcaCall());
        ICA_ROUTER = icaRouter;
        ALLOWED_OWNER = allowedOwner;
    }

    /// @inheritdoc IPostDispatchHook
    function hookType() external pure returns (uint8) {
        return uint8(HookTypes.UNUSED);
    }

    /// @inheritdoc IPostDispatchHook
    function supportsMetadata(bytes calldata) external pure returns (bool) {
        return true;
    }

    /**
     * @inheritdoc IPostDispatchHook
     * @dev The body of a call message: byte 0 is the message type, bytes 1 to 33 are the owner of
     * the Interchain Account. The router writes its caller there.
     */
    function postDispatch(bytes calldata, bytes calldata message) external payable {
        require(msg.value == 0, ValueNotZero());
        if (message.senderAddress() != ICA_ROUTER) return;
        bytes calldata body = message.body();
        require(
            body.length >= 33 && body[0] == CALLS && bytes32(body[1:33]) == bytes32(uint256(uint160(ALLOWED_OWNER))),
            UnauthorizedIcaCall()
        );
    }

    /// @inheritdoc IPostDispatchHook
    /// @dev The router gives an empty body for a quote, so the hook does not read it.
    function quoteDispatch(bytes calldata, bytes calldata) external pure returns (uint256) {
        return 0;
    }
}
