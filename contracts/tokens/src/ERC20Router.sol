// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {IERC20Metadata} from "@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";
import {IERC7786GatewaySource, IERC7786Recipient} from "@openzeppelin/contracts/interfaces/draft-IERC7786.sol";
import {IERC7802} from "@openzeppelin/contracts/interfaces/draft-IERC7802.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {IStablecoin} from "@precompiles/IStablecoin.sol";

import {DEAD_ADDRESS} from "@shared/BurnAddress.sol";
import {GAS_LIMIT_ATTR, RETURN_ADDRESS_ATTR} from "@shared/GatewayAttributes.sol";
import {IGatewayQuote} from "@crosschain/interfaces/IGatewayQuote.sol";
import {IERC7786TokenReceiver} from "./interfaces/IERC7786TokenReceiver.sol";
import {IERC20Router} from "./interfaces/IERC20Router.sol";

/// @title ERC20Router
/// @notice ERC-7786 fungible token router supporting lock/unlock, ERC-7802 burn/mint, and
///         issuer-gated mint/burn sides. Composed transfers (`sendAndCall`) additionally invoke an
///         ERC-1363-style receiver hook on the destination after the tokens are credited.
/// @dev The initializer sets the remote router on each other chain. The owner is governance: the
///      CrosschainBridge precompile on Outbe, and its Interchain Account on other chains. The owner
///      sets, replaces or clears a remote router and authorizes upgrades. UUPS upgradeable behind an ERC1967 proxy: the token, the hub, the mode and the
///      decimals are implementation immutables, so every upgrade must pass the same values.
contract ERC20Router is OwnableUpgradeable, UUPSUpgradeable, ReentrancyGuardTransient, IERC7786Recipient, IERC20Router {
    using SafeERC20 for IERC20;
    using InteroperableAddress for bytes;

    enum TokenBridgeMode {
        LockUnlock,
        BurnMint,
        IssuerBurnMint
    }

    /// @notice The router on another chain that this router sends to and accepts messages from.
    ///         `interop` is its ERC-7930 EVM address.
    struct RemoteRouter {
        uint32 chainId;
        bytes interop;
    }

    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    IERC20 public immutable token;
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    IERC7786GatewaySource public immutable bridge;
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    TokenBridgeMode public immutable mode;
    /// @notice Decimals of `token`. A transfer moves raw amounts, so both sides must agree on them.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    uint8 public immutable tokenDecimals;

    /// @custom:storage-location erc7201:outbe.tokens.ERC20Router
    struct ERC20RouterStorage {
        /// @notice The ERC-7930 address of the router on each other chain. Empty means the chain is
        ///         not connected.
        mapping(uint32 chainId => bytes interop) remoteRouter;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.tokens.ERC20Router")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0x426b5da7aa5c45fcac8685cb657809501eb4f3c2120e1632c19b26e0137eb600;

    event RemoteRouterSet(uint32 indexed chainId, bytes interop);
    event CrosschainTransferSent(
        bytes32 indexed sendId, uint32 indexed dstChainId, address indexed from, address to, uint256 amountMinor
    );
    /// @dev The sender comes in CrosschainTransferSent of the source chain, with the same id.
    event CrosschainTransferReceived(
        bytes32 indexed receiveId, uint32 indexed srcChainId, address indexed to, uint256 amountMinor
    );

    error InvalidToken();
    error InvalidBridge();
    error InvalidAmount();
    error InvalidRecipient(address to);
    error EmptyExtraData();
    error InvalidTokenReceiver(address to);
    error InvalidRemoteRouter(uint32 chainId);
    error RemoteRouterNotSet(uint32 chainId);
    error RemoteRouterChainMismatch(uint32 chainId, uint256 embeddedChainId);
    error ChainIdTooLarge(uint256 chainId);
    error UnauthorizedBridge(address caller);
    error UnauthorizedToken(address caller);
    error UnauthorizedRemoteRouter(bytes sender);
    error DecimalsMismatch(uint8 sourceDecimals, uint8 localDecimals);

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address token_, address bridge_, TokenBridgeMode mode_) {
        if (token_ == address(0)) revert InvalidToken();
        if (bridge_ == address(0)) revert InvalidBridge();

        token = IERC20(token_);
        bridge = IERC7786GatewaySource(bridge_);
        mode = mode_;
        tokenDecimals = IERC20Metadata(token_).decimals();
        _disableInitializers();
    }

    function initialize(address owner_, RemoteRouter[] calldata remoteRouters_) external initializer {
        __Ownable_init(owner_);
        for (uint256 i = 0; i < remoteRouters_.length; i++) {
            _setRemoteRouter(remoteRouters_[i].chainId, remoteRouters_[i].interop);
        }
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    function _s() private pure returns (ERC20RouterStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    /// @notice The ERC-7930 address of the router on `chainId`. Empty means the chain is not connected.
    function remoteRouter(uint32 chainId) public view returns (bytes memory) {
        return _s().remoteRouter[chainId];
    }

    /// @notice Sets the router on `chainId`. A new call replaces it, and an empty `interop` clears it.
    function setRemoteRouter(uint32 chainId, bytes calldata interop) external onlyOwner {
        _setRemoteRouter(chainId, interop);
    }

    function quoteSend(uint32 dstChainId, address to, uint256 amount, bytes calldata extraData, uint256 gasLimit)
        external
        view
        returns (uint256)
    {
        _requireRecipient(to);
        return IGatewayQuote(address(bridge))
            .quote(
                _remoteRouter(dstChainId), _encodePayload(msg.sender, to, amount, extraData), _gasAttributes(gasLimit)
            );
    }

    function send(uint32 dstChainId, address to, uint256 amount) external payable returns (bytes32 sendId) {
        if (amount == 0) revert InvalidAmount();
        _requireRecipient(to);

        amount = _onSend(msg.sender, amount);

        bytes memory payload = _encodePayload(msg.sender, to, amount, "");
        sendId =
            bridge.sendMessage{value: msg.value}(_remoteRouter(dstChainId), payload, _sendAttributes(0, msg.sender));

        emit CrosschainTransferSent(sendId, dstChainId, msg.sender, to, amount);
    }

    /// @notice Composed transfer: deliver `amount` to `to` and invoke its receiver hook with `extraData`.
    /// @dev A hook revert rolls back the whole delivery, and the hub keeps the message for a retry.
    ///      The router sends nothing back to the source chain. A `to` whose hook always reverts holds the
    ///      tokens in transit forever, so `to` must not revert permanently.
    /// @param gasLimit Destination execution gas (0 = gateway default), carried as the
    ///        `executionGasLimit` ERC-7786 attribute to cover the hook.
    function sendAndCall(uint32 dstChainId, address to, uint256 amount, bytes calldata extraData, uint256 gasLimit)
        external
        payable
        returns (bytes32 sendId)
    {
        if (amount == 0) revert InvalidAmount();
        _requireRecipient(to);
        if (extraData.length == 0) revert EmptyExtraData();

        amount = _onSend(msg.sender, amount);

        bytes memory payload = _encodePayload(msg.sender, to, amount, extraData);
        sendId = bridge.sendMessage{value: msg.value}(
            _remoteRouter(dstChainId), payload, _sendAttributes(gasLimit, msg.sender)
        );

        emit CrosschainTransferSent(sendId, dstChainId, msg.sender, to, amount);
    }

    /// @notice Sends `amount`, which the token has just burned from 0x…dEaD, to 0x…dEaD on
    ///         `dstChainId`. Only the token can call it, so no backing moves without that burn.
    /// @param returnTo Gets the part of `msg.value` above the fee back. The token gives its caller.
    function sendBurned(uint32 dstChainId, uint256 amount, address returnTo) external payable returns (bytes32 sendId) {
        if (msg.sender != address(token)) revert UnauthorizedToken(msg.sender);
        if (amount == 0) revert InvalidAmount();

        bytes memory payload = _encodePayload(DEAD_ADDRESS, DEAD_ADDRESS, amount, "");
        sendId = bridge.sendMessage{value: msg.value}(_remoteRouter(dstChainId), payload, _sendAttributes(0, returnTo));

        emit CrosschainTransferSent(sendId, dstChainId, DEAD_ADDRESS, DEAD_ADDRESS, amount);
    }

    function receiveMessage(bytes32 receiveId, bytes calldata sender, bytes calldata payload)
        external
        payable
        nonReentrant
        returns (bytes4)
    {
        if (msg.sender != address(bridge)) revert UnauthorizedBridge(msg.sender);

        (uint256 chainId,) = sender.parseEvmV1Calldata();
        if (chainId > type(uint32).max) revert ChainIdTooLarge(chainId);
        // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint32
        uint32 srcChainId = uint32(chainId);
        bytes storage expected = _s().remoteRouter[srcChainId];
        if (expected.length == 0 || keccak256(expected) != keccak256(sender)) revert UnauthorizedRemoteRouter(sender);

        (bytes memory from, address to, uint256 amount, uint8 sourceDecimals, bytes memory extraData) =
            abi.decode(payload, (bytes, address, uint256, uint8, bytes));
        if (sourceDecimals != tokenDecimals) revert DecimalsMismatch(sourceDecimals, tokenDecimals);
        _requireRecipient(to);
        _onReceive(to, amount);

        if (extraData.length > 0) {
            // Composed transfer: tokens are credited before the receiver hook runs; a hook
            // revert rolls back the whole delivery, which the transport then redelivers.
            bytes4 magic = IERC7786TokenReceiver(to).onCrosschainTokensReceived(srcChainId, from, amount, extraData);
            if (magic != IERC7786TokenReceiver.onCrosschainTokensReceived.selector) revert InvalidTokenReceiver(to);
        }

        emit CrosschainTransferReceived(receiveId, srcChainId, to, amount);
        return IERC7786Recipient.receiveMessage.selector;
    }

    function _setRemoteRouter(uint32 chainId, bytes calldata interop) internal {
        if (chainId == block.chainid) revert InvalidRemoteRouter(chainId);
        // Inbound auth looks up the router by the chain id in the sender's own bytes, so the
        // interop must embed the same chain id as the key.
        if (interop.length != 0) {
            (uint256 embedded, address router) = interop.parseEvmV1Calldata();
            if (embedded != chainId) revert RemoteRouterChainMismatch(chainId, embedded);
            if (router == address(0)) revert InvalidRemoteRouter(chainId);
        }
        _s().remoteRouter[chainId] = interop;
        emit RemoteRouterSet(chainId, interop);
    }

    function _remoteRouter(uint32 chainId) internal view returns (bytes memory interop) {
        interop = _s().remoteRouter[chainId];
        if (interop.length == 0) revert RemoteRouterNotSet(chainId);
    }

    function _requireRecipient(address to) internal pure {
        if (to == address(0)) revert InvalidRecipient(to);
    }

    function _encodePayload(address from, address to, uint256 amount, bytes memory extraData)
        internal
        view
        returns (bytes memory)
    {
        return abi.encode(InteroperableAddress.formatEvmV1(block.chainid, from), to, amount, tokenDecimals, extraData);
    }

    function _gasAttributes(uint256 gasLimit) internal pure returns (bytes[] memory attrs) {
        if (gasLimit == 0) return new bytes[](0);
        attrs = new bytes[](1);
        attrs[0] = abi.encodeWithSelector(GAS_LIMIT_ATTR, gasLimit);
    }

    /// @dev The attributes of a send: the gas attribute (when `gasLimit` is not 0) and the
    ///      returnAddress attribute, so the transport sends the extra fee back to `returnTo`.
    function _sendAttributes(uint256 gasLimit, address returnTo) internal pure returns (bytes[] memory attrs) {
        attrs = new bytes[](gasLimit == 0 ? 1 : 2);
        attrs[0] = abi.encodeWithSelector(RETURN_ADDRESS_ATTR, returnTo);
        if (gasLimit != 0) attrs[1] = abi.encodeWithSelector(GAS_LIMIT_ATTR, gasLimit);
    }

    /// @return The amount to credit on the destination. For a lock, this is the amount that arrived,
    ///         so a fee-on-transfer token cannot credit more than the bridge holds.
    function _onSend(address from, uint256 amount) internal returns (uint256) {
        if (mode == TokenBridgeMode.LockUnlock) {
            uint256 before = token.balanceOf(address(this));
            token.safeTransferFrom(from, address(this), amount);
            return token.balanceOf(address(this)) - before;
        } else if (mode == TokenBridgeMode.IssuerBurnMint) {
            IStablecoin(address(token)).burnFrom(from, amount);
        } else {
            IERC7802(address(token)).crosschainBurn(from, amount);
        }
        return amount;
    }

    function _onReceive(address to, uint256 amount) internal {
        if (mode == TokenBridgeMode.LockUnlock) {
            token.safeTransfer(to, amount);
        } else if (mode == TokenBridgeMode.IssuerBurnMint) {
            IStablecoin(address(token)).mint(to, amount);
        } else {
            IERC7802(address(token)).crosschainMint(to, amount);
        }
    }
}
