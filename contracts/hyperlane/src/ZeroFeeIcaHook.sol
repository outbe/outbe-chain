// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {IPostDispatchHook} from "@hyperlane-xyz/core/contracts/interfaces/hooks/IPostDispatchHook.sol";
import {Message} from "@hyperlane-xyz/core/contracts/libs/Message.sol";

/**
 * @dev The hook of the Interchain Account router of Outbe. Only the CrosschainBridge precompile
 * can send a message through that router.
 *
 * The HyperlaneRelay of Outbe asks no fee for a message of the router: see
 * {HyperlaneRelay-FREE_SENDER}. The sender of such a message is the router, for each caller of the
 * router. This hook makes "the sender is the router" equal to "the caller is CrosschainBridge".
 *
 * The Mailbox calls this hook in the place of its default hook, for the messages of the router.
 * It calls its required hook for each message.
 */
contract ZeroFeeIcaHook is IPostDispatchHook {
    using Message for bytes;

    /// @dev `MessageType.CALLS` of the InterchainAccountMessage of Hyperlane.
    bytes1 private constant CALLS = 0x00;

    /// @dev The only owner of an Interchain Account that can send through the router.
    address public immutable CROSSCHAIN_BRIDGE;

    /// @dev The message is not a call message of an Interchain Account of {CROSSCHAIN_BRIDGE}.
    error NotCrosschainBridge();

    /// @dev The hook takes no payment.
    error ValueNotZero();

    constructor(address crosschainBridge) {
        CROSSCHAIN_BRIDGE = crosschainBridge;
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
        bytes calldata body = message.body();
        require(
            body.length >= 33 && body[0] == CALLS
                && bytes32(body[1:33]) == bytes32(uint256(uint160(CROSSCHAIN_BRIDGE))),
            NotCrosschainBridge()
        );
    }

    /// @inheritdoc IPostDispatchHook
    /// @dev The router gives an empty body for a quote, so the hook does not read it.
    function quoteDispatch(bytes calldata, bytes calldata) external pure returns (uint256) {
        return 0;
    }
}
