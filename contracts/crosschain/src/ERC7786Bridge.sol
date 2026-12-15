// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {PausableUpgradeable} from "@openzeppelin/contracts-upgradeable/utils/PausableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IERC7786GatewaySource, IERC7786Recipient} from "./interfaces/IERC7786.sol";
import {OutbeLoopbackAdapter} from "./adapters/OutbeLoopbackAdapter.sol";
import {IGatewayQuote} from "./interfaces/IGatewayQuote.sol";

/**
 *
 * NOTE: switching a gateway (the default or a per-chain override) drops messages already in
 * flight from the affected chain through the previous one. The bridge rejects them on arrival
 * ({ERC7786BridgeUnauthorizedGateway}), and they never execute. To recover, send the message again
 * from the source through the new gateway. This is safe against double-execution because the
 * in-flight message never executes.
 *
 * UUPS upgradeable behind an ERC1967 proxy. The owner authorizes upgrades.
 */
contract ERC7786Bridge is
    IERC7786GatewaySource,
    IERC7786Recipient,
    IGatewayQuote,
    OwnableUpgradeable,
    PausableUpgradeable,
    UUPSUpgradeable
{
    using InteroperableAddress for bytes;

    event MessageDelivered(bytes32 indexed receiveId, address indexed recipient);
    event DefaultGatewaySet(address indexed gateway);
    event ChainGatewaySet(uint32 indexed chainId, address indexed gateway);
    /// @dev `interop` is the ERC-7930 address of the hub on `chainId`.
    event RemoteBridgeSet(uint32 indexed chainId, bytes interop);

    error ERC7786BridgeUnauthorizedGateway(address caller);
    error ERC7786BridgeInvalidCrosschainSender();
    error ERC7786BridgeAlreadyExecuted();
    error ERC7786BridgeRemoteBridgeNotSet(bytes2 chainType, bytes chainReference);
    error ERC7786BridgeChainIdTooLarge(uint256 chainId);
    error ERC7786BridgeGatewayNotSet();
    error ERC7786BridgeInvalidExecutionReturnValue();
    error ERC7786BridgeWrongDestinationChain(uint256 chainId);
    error ERC7786BridgeNonZeroValue();

    // =================================================== Storage ===================================================

    /// @custom:storage-location erc7201:outbe.crosschain.ERC7786Bridge
    struct ERC7786BridgeStorage {
        /// @dev Address of the matching router on a given chain (keyed by ERC-7930 chain type and reference).
        mapping(bytes2 chainType => mapping(bytes chainReference => bytes addr)) remotes;
        /// @dev Messages already delivered to their recipient, keyed by keccak256(sender, wrapped payload).
        mapping(bytes32 id => bool executed) executed;
        /// @dev The default gateway: used for any chain without a per-chain override.
        address activeGateway;
        /// @dev Per-chain gateway override, for outbound sends to and inbound trust from that chain.
        /// Zero means "use the default gateway".
        mapping(uint256 chainId => address gateway) gateways;
        /// @dev Nonce for message deduplication (internal)
        uint256 nonce;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.crosschain.ERC7786Bridge")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0x696df609c606d0af2f8da96c1a60528e14b893bf85578d6ced5a6e7962b88b00;

    function _s() private pure returns (ERC7786BridgeStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor() {
        _disableInitializers();
    }

    /// @param remoteBridges_ The ERC-7930 address of the hub on each remote chain, this one included.
    function initialize(address owner_, address gateway_, bytes[] calldata remoteBridges_) external initializer {
        _initialize(owner_, gateway_, remoteBridges_);
    }

    /// @notice Deploy the Outbe hub with a local override and the usual remote gateway.
    function initializeOutbe(address owner_, address gateway_, bytes[] calldata remoteBridges_) external initializer {
        _initialize(owner_, gateway_, remoteBridges_);
        _enableOutbeLoopback();
    }

    function _initialize(address owner_, address gateway_, bytes[] calldata remoteBridges_) private onlyInitializing {
        __Ownable_init(owner_);
        __Pausable_init();
        if (gateway_ != address(0)) _setGateway(gateway_);
        for (uint256 i = 0; i < remoteBridges_.length; i++) {
            _setRemoteBridge(remoteBridges_[i]);
        }
    }

    /// @notice Install the local route on an existing Outbe hub after its upgrade.
    function enableOutbeLoopback() external onlyOwner {
        _enableOutbeLoopback();
    }

    function _enableOutbeLoopback() private {
        _setRemoteBridge(InteroperableAddress.formatEvmV1(block.chainid, address(this)));
        _setChainGateway(block.chainid, address(new OutbeLoopbackAdapter()));
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    // ============================================ IERC7786GatewaySource ============================================

    /// @inheritdoc IERC7786GatewaySource
    /// @dev Delegates to the default gateway, which owns the set of supported attributes.
    function supportsAttribute(bytes4 selector) public view virtual returns (bool) {
        address gateway = getGateway();
        return gateway != address(0) && IERC7786GatewaySource(gateway).supportsAttribute(selector);
    }

    /// @inheritdoc IERC7786GatewaySource
    /// @dev Deviates from ERC-7786 on purpose: `sendId` is never zero and does not mean "further
    /// action required". It is the message id. The destination hub gives the same value to the
    /// recipient as `receiveId` and emits it in {MessageDelivered}. The id does not depend on the gateway.
    function sendMessage(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        public
        payable
        virtual
        whenNotPaused
        returns (bytes32 sendId)
    {
        (uint256 dstChainId,) = recipient.parseEvmV1Calldata();
        address gateway = getGateway(dstChainId);
        require(gateway != address(0), ERC7786BridgeGatewayNotSet());

        // address of the remote bridge, revert if not set
        bytes memory bridge = remoteBridge(recipient);
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);

        // wrapping the payload
        bytes memory wrappedPayload = abi.encode(++_s().nonce, sender, recipient, payload);

        // Post on the active gateway, forwarding any native fee (fee-bearing transports charge
        // per message).
        // The gateway's return value is its transport id (e.g. the Hyperlane messageId). It is in the
        // gateway's own MessageSent event, so the hub does not use it.
        IERC7786GatewaySource(gateway).sendMessage{value: msg.value}(bridge, wrappedPayload, attributes);
        sendId = _messageId(InteroperableAddress.formatEvmV1(block.chainid, address(this)), wrappedPayload);

        emit MessageSent(sendId, sender, recipient, payload, msg.value, attributes);
    }

    // ============================================== IGatewayQuote ==============================================

    /// @inheritdoc IGatewayQuote
    /// @dev Quotes the native fee {sendMessage} would require for the same `recipient`/`payload`.
    /// The function delegates to the recipient chain's gateway. It wraps the payload exactly as
    /// {sendMessage} does, so the quoted message size matches.
    function quote(bytes calldata recipient, bytes calldata payload) public view virtual returns (uint256 nativeFee) {
        (uint256 dstChainId,) = recipient.parseEvmV1Calldata();
        address gateway = getGateway(dstChainId);
        require(gateway != address(0), ERC7786BridgeGatewayNotSet());
        bytes memory bridge = remoteBridge(recipient);
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        bytes memory wrappedPayload = abi.encode(_s().nonce + 1, sender, recipient, payload);
        return IGatewayQuote(gateway).quote(bridge, wrappedPayload);
    }

    /// @dev As {quote}, forwarding `attributes` so the estimate honors per-message options (e.g. gas).
    function quote(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        public
        view
        virtual
        returns (uint256 nativeFee)
    {
        (uint256 dstChainId,) = recipient.parseEvmV1Calldata();
        address gateway = getGateway(dstChainId);
        require(gateway != address(0), ERC7786BridgeGatewayNotSet());
        bytes memory bridge = remoteBridge(recipient);
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        bytes memory wrappedPayload = abi.encode(_s().nonce + 1, sender, recipient, payload);
        return IGatewayQuote(gateway).quote(bridge, wrappedPayload, attributes);
    }

    // ============================================== IERC7786Recipient ==============================================

    /**
     * @inheritdoc IERC7786Recipient
     *
     * @dev Delivers a message to its final recipient. Only the source chain's gateway may call
     * this. The cross-chain `sender` must be the remote bridge set for the source chain.
     *
     * Reverts if:
     * - the caller is not the source chain's gateway,
     * - the message does not originate from the remote bridge of the source chain,
     * - the call carries native value (no gateway delivers value, and the bridge has no way to
     *   return it),
     * - the message was already executed,
     * - the message names another destination chain,
     * - or the recipient reverts / returns an invalid value.
     *
     * On a recipient revert, the whole call reverts, so the deduplication flag is rolled back.
     * The message stays retryable via the transport's own redelivery.
     */
    function receiveMessage(
        bytes32,
        /*receiveId*/
        bytes calldata sender,
        bytes calldata payload
    )
        public
        payable
        virtual
        whenNotPaused
        returns (bytes4)
    {
        require(msg.value == 0, ERC7786BridgeNonZeroValue());

        // Only the source chain's gateway may deliver, and only from the remote bridge of the
        // source chain.
        (uint256 srcChainId,) = sender.parseEvmV1Calldata();
        require(msg.sender == getGateway(srcChainId), ERC7786BridgeUnauthorizedGateway(msg.sender));
        require(keccak256(remoteBridge(sender)) == keccak256(sender), ERC7786BridgeInvalidCrosschainSender());

        // Deduplicate. The id binds the source bridge (sender) and the wrapped payload (which
        // carries the nonce).
        bytes32 id = _messageId(sender, payload);
        require(!_s().executed[id], ERC7786BridgeAlreadyExecuted());
        // Effects before interaction (CEI). If the recipient reverts, this write rolls back with
        // the tx, and the message stays retryable.
        _s().executed[id] = true;

        (, bytes memory originalSender, bytes memory recipient, bytes memory unwrappedPayload) =
            abi.decode(payload, (uint256, bytes, bytes, bytes));

        // The gateway is trusted to route, but a misrouted message must not execute here.
        (uint256 dstChainId, address target) = recipient.parseEvmV1();
        require(dstChainId == block.chainid, ERC7786BridgeWrongDestinationChain(dstChainId));
        bytes4 magic = IERC7786Recipient(target).receiveMessage(id, originalSender, unwrappedPayload);
        require(magic == IERC7786Recipient.receiveMessage.selector, ERC7786BridgeInvalidExecutionReturnValue());

        emit MessageDelivered(id, target);
        return IERC7786Recipient.receiveMessage.selector;
    }

    // =================================================== Getters ===================================================

    function getGateway() public view virtual returns (address) {
        return _s().activeGateway;
    }

    /// @dev Gateway for `chainId`: the per-chain override when set, the default gateway otherwise.
    function getGateway(uint256 chainId) public view virtual returns (address) {
        ERC7786BridgeStorage storage $ = _s();
        address gateway = $.gateways[chainId];
        return gateway == address(0) ? $.activeGateway : gateway;
    }

    function remoteBridge(bytes memory chain) public view virtual returns (bytes memory) {
        (bytes2 chainType, bytes memory chainReference,) = chain.parseV1();
        return remoteBridge(chainType, chainReference);
    }

    function remoteBridge(bytes2 chainType, bytes memory chainReference) public view virtual returns (bytes memory) {
        bytes memory addr = _s().remotes[chainType][chainReference];
        require(bytes(addr).length != 0, ERC7786BridgeRemoteBridgeNotSet(chainType, chainReference));
        return InteroperableAddress.formatV1(chainType, chainReference, addr);
    }

    // =================================================== Setters ===================================================

    function setGateway(address gateway) public virtual onlyOwner {
        _setGateway(gateway);
    }

    /// @dev Sets the gateway override for `chainId`. The zero address clears it back to the default gateway.
    function setGateway(uint256 chainId, address gateway) public virtual onlyOwner {
        _setChainGateway(chainId, gateway);
    }

    function _setChainGateway(uint256 chainId, address gateway) private {
        require(chainId <= type(uint32).max, ERC7786BridgeChainIdTooLarge(chainId));
        _s().gateways[chainId] = gateway;
        // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint32
        emit ChainGatewaySet(uint32(chainId), gateway);
    }

    /// @dev Sets the hub of another chain. `interop` is its ERC-7930 EVM address, and its chain id
    /// must fit in uint32. A new call for the same chain replaces the hub.
    function setRemoteBridge(bytes calldata interop) public virtual onlyOwner {
        _setRemoteBridge(interop);
    }

    function pause() public virtual onlyOwner {
        _pause();
    }

    function unpause() public virtual onlyOwner {
        _unpause();
    }

    // ================================================== Internal ===================================================

    /// @dev The message id: `sendId` on the source hub, `receiveId` on the destination hub.
    /// `sourceBridge` is the source hub as an ERC-7930 address. `wrappedPayload` carries the hub nonce.
    function _messageId(bytes memory sourceBridge, bytes memory wrappedPayload) internal pure returns (bytes32) {
        return keccak256(abi.encode(sourceBridge, wrappedPayload));
    }

    function _setGateway(address gateway) internal virtual {
        _s().activeGateway = gateway;
        emit DefaultGatewaySet(gateway);
    }

    function _setRemoteBridge(bytes memory interop) internal virtual {
        (uint256 chainId,) = interop.parseEvmV1();
        require(chainId <= type(uint32).max, ERC7786BridgeChainIdTooLarge(chainId));
        (bytes2 chainType, bytes memory chainReference, bytes memory addr) = interop.parseV1();
        _s().remotes[chainType][chainReference] = addr;
        // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint32
        emit RemoteBridgeSet(uint32(chainId), interop);
    }
}
