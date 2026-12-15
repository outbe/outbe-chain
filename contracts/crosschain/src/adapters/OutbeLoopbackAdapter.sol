// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IERC7786GatewaySource, IERC7786Recipient} from "../interfaces/IERC7786.sol";
import {IGatewayQuote} from "../interfaces/IGatewayQuote.sol";
import {GasLimitAttribute} from "../libs/GasLimitAttribute.sol";

/// @notice Returns local messages to the same hub in the sending transaction.
/// @dev The hub authenticates the sender and checks the destination and nonce. A failed call
///      reverts the send. The enclosing transaction pays for execution, with no relayer fee.
contract OutbeLoopbackAdapter is IERC7786GatewaySource, IGatewayQuote, OwnableUpgradeable, UUPSUpgradeable {
    address public immutable HUB;

    error OnlyHub();
    error WrongHub();
    error NonZeroValue();
    error InvalidReceipt();

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address hub) {
        HUB = hub;
        _disableInitializers();
    }

    function initialize(address owner_) external initializer {
        __Ownable_init(owner_);
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    function supportsAttribute(bytes4 selector) external pure returns (bool) {
        return selector == GasLimitAttribute.SELECTOR || selector == GasLimitAttribute.RETURN_SELECTOR;
    }

    function quote(bytes calldata recipient, bytes calldata) external view returns (uint256) {
        _checkHub(recipient);
        return 0;
    }

    function quote(bytes calldata recipient, bytes calldata, bytes[] calldata attributes)
        external
        view
        returns (uint256)
    {
        _checkHub(recipient);
        GasLimitAttribute.find(attributes);
        return 0;
    }

    function sendMessage(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        external
        payable
        returns (bytes32)
    {
        if (msg.sender != HUB) revert OnlyHub();
        if (msg.value != 0) revert NonZeroValue();
        _checkHub(recipient);
        GasLimitAttribute.find(attributes);
        // The hub includes its nonce in payload. Its local sender and recipient are identical.
        bytes32 id = keccak256(abi.encode(recipient, payload));
        bytes4 receipt = IERC7786Recipient(HUB).receiveMessage(id, recipient, payload);
        if (receipt != IERC7786Recipient.receiveMessage.selector) revert InvalidReceipt();
        emit MessageSent(bytes32(0), recipient, recipient, payload, 0, attributes);
        return bytes32(0);
    }

    function _checkHub(bytes calldata recipient) private view {
        if (keccak256(recipient) != keccak256(InteroperableAddress.formatEvmV1(block.chainid, HUB))) {
            revert WrongHub();
        }
    }
}
