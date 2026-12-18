// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {IERC7786GatewaySource, IERC7786Recipient} from "@openzeppelin/contracts/interfaces/draft-IERC7786.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IInterchainAccountRouter} from "@hyperlane/interfaces/IHyperlaneCore.sol";
import {IDesis, DESIS} from "@precompiles/IDesis.sol";
import {IGatewayQuote} from "@crosschain/interfaces/IGatewayQuote.sol";

/// @title MockERC7786Bridge
/// @notice In-process loopback stand-in for the `crosschain` hub's ERC7786Bridge, for intex
///         protocol tests.
/// @dev {sendMessage} records the message. By default it also delivers the message to the
///      recipient's {receiveMessage} in the same call, as a stand-in for the transport. A test can:
///      - disable delivery ({setAutoDeliver}) to drive inbound timing/redelivery manually.
///      - replay delivery ({deliverLast}).
///      - spoof delivery from an arbitrary source ({deliverAs}) to exercise the recipient's peer
///        authentication.
///      {quote} returns a settable fee.
contract MockERC7786Bridge is IERC7786GatewaySource, IGatewayQuote {
    using InteroperableAddress for bytes;

    /// @dev ERC-7786 attribute selector for the per-message destination gas limit.
    bytes4 private constant _GAS_LIMIT_SELECTOR = bytes4(keccak256("executionGasLimit(uint256)"));

    /// @dev Fee that {quote} returns. {sendMessage} thus requires it as msg.value when
    ///      relay-funding is off.
    uint256 public fee;
    /// @dev When true, {sendMessage} delivers immediately. When false, delivery is manual via
    ///      {deliverLast}.
    bool public autoDeliver = true;
    /// @dev When true, auto-delivery forwards exactly the executionGasLimit attribute as the call
    ///      gas. A handler that needs more than its IntexGas budget then fails with out-of-gas
    ///      instead of borrowing test gas.
    bool public enforceGasAttribute;

    // --- last-send capture (for assertions) ---
    bytes public lastSender;
    bytes public lastRecipient;
    bytes public lastPayload;
    bytes[] private _lastAttributes;
    uint256 public lastValue;
    bytes32 public lastSendId;

    uint256 private _nonce;

    /// @dev Stands in for the hub's `_executed` set, see {_chargeHubDedup}.
    mapping(bytes32 receiveId => bool executed) private _hubExecuted;

    error DeliveryReturnedInvalidValue(bytes4 got);

    bool public icaBlocked;
    uint256 public lastIcaGas;

    function setIcaBlocked(bool blocked) external {
        icaBlocked = blocked;
    }

    function callRemote(uint32 destination, IInterchainAccountRouter.Call[] calldata calls, bytes calldata metadata)
        external
        payable
        returns (bytes32 id)
    {
        require(!icaBlocked, "ICA unavailable");
        require(msg.value == 0 && calls.length == 1);
        require(calls[0].to == bytes32(uint256(uint160(DESIS))) && calls[0].value == 0);
        require(bytes4(calls[0].data) == IDesis.receiveFromTarget.selector);
        lastIcaGas = uint256(bytes32(metadata[34:66]));
        require(keccak256(metadata) == keccak256(abi.encodePacked(uint16(1), uint256(0), lastIcaGas, msg.sender)));
        lastPayload = abi.decode(calls[0].data[4:], (bytes));
        lastSender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        lastRecipient = InteroperableAddress.formatEvmV1(destination, DESIS);
        lastValue = msg.value;
        id = keccak256(abi.encode(address(this), ++_nonce));
        lastSendId = id;
        if (autoDeliver) {
            IDesis(DESIS).receiveFromTarget{gas: enforceGasAttribute ? lastIcaGas : gasleft()}(lastPayload);
        }
    }

    function setFee(uint256 fee_) external {
        fee = fee_;
    }

    function setAutoDeliver(bool on) external {
        autoDeliver = on;
    }

    function setEnforceGasAttribute(bool on) external {
        enforceGasAttribute = on;
    }

    function getLastAttributes() external view returns (bytes[] memory) {
        return _lastAttributes;
    }

    /// @inheritdoc IERC7786GatewaySource
    function supportsAttribute(bytes4) external pure returns (bool) {
        return true;
    }

    /// @inheritdoc IGatewayQuote
    function quote(bytes calldata, bytes calldata) external view returns (uint256) {
        return fee;
    }

    /// @inheritdoc IGatewayQuote
    function quote(bytes calldata, bytes calldata, bytes[] calldata) external view returns (uint256) {
        return fee;
    }

    /// @inheritdoc IERC7786GatewaySource
    function sendMessage(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        external
        payable
        returns (bytes32 sendId)
    {
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        lastSender = sender;
        lastRecipient = recipient;
        lastPayload = payload;
        _lastAttributes = attributes;
        lastValue = msg.value;
        sendId = keccak256(abi.encode(address(this), ++_nonce));
        lastSendId = sendId;

        if (autoDeliver) {
            (, address target) = recipient.parseEvmV1Calldata();
            bytes32 receiveId = keccak256(abi.encode(sender, payload));
            uint256 gasLimit = enforceGasAttribute ? _gasAttribute(attributes) : 0;
            bytes4 result = gasLimit == 0
                ? IERC7786Recipient(target).receiveMessage(receiveId, sender, payload)
                : IERC7786Recipient(target).receiveMessage{gas: gasLimit}(receiveId, sender, payload);
            if (result != IERC7786Recipient.receiveMessage.selector) revert DeliveryReturnedInvalidValue(result);
        }
    }

    /// @dev The executionGasLimit attribute value, or 0 when absent.
    function _gasAttribute(bytes[] calldata attributes) private pure returns (uint256) {
        for (uint256 i = 0; i < attributes.length; i++) {
            if (bytes4(attributes[i]) == _GAS_LIMIT_SELECTOR) {
                return abi.decode(attributes[i][4:], (uint256));
            }
        }
        return 0;
    }

    /// @dev Re-delivers the most recent message (as the same source) to simulate a transport
    ///      redelivery.
    function deliverLast() external {
        _deliver(lastSender, lastRecipient, lastPayload);
    }

    /// @dev Delivers `payload` to `recipient` as if it came from `sender`. For peer-auth negative
    ///      tests.
    function deliverAs(bytes calldata sender, bytes calldata recipient, bytes calldata payload) external {
        _deliver(sender, recipient, payload);
    }

    function _deliver(bytes memory sender, bytes memory recipient, bytes memory payload) internal {
        (, address target) = recipient.parseEvmV1();
        // Mirror the hub's receiveId (binds source + payload). Recipients that use it as the key for
        // per-message work (e.g. the NFT router's failed-mint parking) then see a stable,
        // unique id.
        // A `deliverLast` replay reuses the same id.
        bytes32 receiveId = keccak256(abi.encode(sender, payload));
        _chargeHubDedup(receiveId);
        bytes4 result = IERC7786Recipient(target).receiveMessage(receiveId, sender, payload);
        if (result != IERC7786Recipient.receiveMessage.selector) revert DeliveryReturnedInvalidValue(result);
    }

    /// @dev The hub marks every delivery in its `_executed` set before it hands the message to the
    ///      recipient. A measurement taken through this stand-in has to carry that cold read and
    ///      cold write, or it understates every inbound message. Unlike the hub, this stand-in does
    ///      not reject a repeat. A real wrapped payload carries the sending hub's nonce, so
    ///      production ids are unique and replay protection is the client's business. The
    ///      idempotency suites exercise that client replay protection through {deliverLast}.
    function _chargeHubDedup(bytes32 receiveId) private {
        if (_hubExecuted[receiveId]) return;
        _hubExecuted[receiveId] = true;
    }
}
