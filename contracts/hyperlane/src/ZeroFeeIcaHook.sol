// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {IPostDispatchHook} from "@hyperlane-xyz/core/contracts/interfaces/hooks/IPostDispatchHook.sol";
import {Message} from "@hyperlane-xyz/core/contracts/libs/Message.sol";

import {InterchainAccountMessage} from "@hyperlane-xyz/core/contracts/middleware/libs/InterchainAccountMessage.sol";

/// @dev Required Mailbox hook. The relay exempts the ICA router from IGP, so authorize the
///      original caller on every ICA dispatch, independently of any sender-selected hook.
contract ZeroFeeIcaHook is IPostDispatchHook {
    using Message for bytes;
    using InterchainAccountMessage for bytes;

    address public immutable ICA_ROUTER;
    address public immutable ALLOWED_OWNER;

    error UnauthorizedIcaCall();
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

    /// @inheritdoc IPostDispatchHook
    function postDispatch(bytes calldata, bytes calldata message) external payable {
        require(msg.value == 0, ValueNotZero());
        if (message.senderAddress() != ICA_ROUTER) return;
        bytes calldata body = message.body();
        require(
            body.length >= 33 && body[0] == bytes1(uint8(InterchainAccountMessage.MessageType.CALLS))
                && body.owner() == bytes32(uint256(uint160(ALLOWED_OWNER))),
            UnauthorizedIcaCall()
        );
    }

    /// @dev The router gives an empty body for a quote, so the hook does not read it.
    function quoteDispatch(bytes calldata, bytes calldata) external pure returns (uint256) {
        return 0;
    }
}
