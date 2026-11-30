// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";

/// @title IERC20Router
/// @notice Client surface of the ERC-7786 fungible token router.
interface IERC20Router {
    /// @notice The one token the router moves.
    function token() external view returns (IERC20);

    /// @notice The native fee a `sendAndCall` with the same arguments requires.
    function quoteSend(uint32 dstChainId, address to, uint256 amount, bytes calldata extraData, uint256 gasLimit)
        external
        view
        returns (uint256);

    /// @notice Deliver `amount` to `to` on `dstChainId`.
    function send(uint32 dstChainId, address to, uint256 amount) external payable returns (bytes32 sendId);

    /// @notice Deliver `amount` to `to` on `dstChainId` and invoke its receiver hook with `extraData`.
    function sendAndCall(uint32 dstChainId, address to, uint256 amount, bytes calldata extraData, uint256 gasLimit)
        external
        payable
        returns (bytes32 sendId);

    /// @notice Sends `amount`, which the token has just burned from 0x…dEaD, to 0x…dEaD on
    ///         `dstChainId`. Only the token can call it.
    /// @param returnTo Gets the part of `msg.value` above the fee back.
    function sendBurned(uint32 dstChainId, uint256 amount, address returnTo) external payable returns (bytes32 sendId);
}
