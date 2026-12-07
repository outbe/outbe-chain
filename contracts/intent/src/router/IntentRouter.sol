// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {IERC7786GatewaySource, IERC7786Recipient} from "@openzeppelin/contracts/interfaces/draft-IERC7786.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {BaseRouter} from "./BaseRouter.sol";
import {RouterMessage} from "../libs/RouterMessage.sol";
import {TypeCasts} from "../libs/TypeCasts.sol";
import {IGatewayQuote} from "@crosschain/interfaces/IGatewayQuote.sol";
import {RETURN_ADDRESS_ATTR} from "@shared/GatewayAttributes.sol";

/**
 * @title IntentRouter
 * @notice Auction-based ERC-7683 router that speaks to a protocol-agnostic ERC-7786 bridge (the
 *         `crosschain` hub's `ERC7786Bridge`) instead of embedding a specific transport.
 * @dev Composition over inheritance. The bridge selects the messaging protocol (LayerZero,
 *      Hyperlane, ...) through its own {setGateway}. This router never changes. It inherits all
 *      settlement logic from {BaseRouter}. Only the cross-chain wiring lives here:
 *        - outbound: {_dispatchSettleCrossChain}/{_dispatchRefundCrossChain} via `bridge.sendMessage`.
 *        - inbound: {receiveMessage} (the bridge calls it) -> {_handleSettleOrder}/{_handleRefundOrder}.
 *        - `domain == chainId`, so no protocol id translation lives here. The hub's adapters map
 *          chainId<->eid/domain.
 *
 *      A {setRemoteRouter} call must set the matching IntentRouter on each destination. This is
 *      explicit per-chain wiring, like LayerZero peers / Hyperlane enrolled routers. A send to a
 *      chain with no remote router reverts.
 *
 *      UUPS upgradeable behind an ERC1967 proxy. The bridge, The Compact, the lock tag, the escrow and
 *      the auction are implementation immutables, so every upgrade must pass the same values.
 */
contract IntentRouter is BaseRouter, UUPSUpgradeable, IERC7786Recipient {
    using InteroperableAddress for bytes;

    /// @notice The ERC-7786 bridge this router sends through and accepts deliveries from. It is fixed
    ///         in the implementation. Swap the cross-chain protocol on the bridge itself (its `setGateway`), not by
    ///         repointing here.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    IERC7786GatewaySource public immutable bridge;

    /// @custom:storage-location erc7201:outbe.intent.Router
    struct IntentRouterStorage {
        /// @notice ERC-7930 interoperable address of the matching IntentRouter on a given chain.
        mapping(uint32 chainId => bytes interop) remoteRouter;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.intent.Router")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _ROUTER_SLOT = 0xfa41a63d6534bdb0ae923be340a34fc254633185028c09ba09acfcfc0cacd500;

    /// @notice Maximum orders processed per inbound message. It bounds the loop's gas, so an oversized
    ///         batch cannot make delivery un-executable.
    uint256 public constant MAX_BATCH = 100;

    event RemoteRouterSet(uint32 indexed chainId, bytes interop);

    error InvalidBridge();
    error UnauthorizedBridge(address caller);
    error RemoteRouterNotSet(uint32 chainId);
    error RemoteRouterChainMismatch(uint32 chainId, uint256 embeddedChainId);
    error BatchTooLarge(uint256 length);
    error DomainTooLarge(uint256 chainId);

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address _bridge, address _compact, bytes12 _lockTag, address _escrow, address _auction)
        BaseRouter(_compact, _lockTag, _escrow, _auction)
    {
        if (_bridge == address(0)) revert InvalidBridge();
        bridge = IERC7786GatewaySource(_bridge);
        _disableInitializers();
    }

    /// @notice The IntentRouter of another chain, as `initialize` takes it.
    struct RemoteRouter {
        uint32 chainId;
        bytes interop;
    }

    function initialize(address _owner, RemoteRouter[] calldata _remoteRouters) external initializer {
        __Ownable_init(_owner);
        for (uint256 i = 0; i < _remoteRouters.length; i++) {
            _setRemoteRouter(_remoteRouters[i].chainId, _remoteRouters[i].interop);
        }
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    function _router() private pure returns (IntentRouterStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _ROUTER_SLOT
        }
    }

    /// @notice ERC-7930 interoperable address of the matching IntentRouter on `chainId`.
    function remoteRouter(uint32 chainId) public view returns (bytes memory) {
        return _router().remoteRouter[chainId];
    }

    // ============ Configuration ============

    /// @notice Sets the matching IntentRouter on `chainId`. A new call replaces it. Pass empty bytes
    ///         to remove it.
    /// @param interop ERC-7930 interoperable address of the remote IntentRouter (encodes chainId + address).
    function setRemoteRouter(uint32 chainId, bytes calldata interop) external onlyOwner {
        _setRemoteRouter(chainId, interop);
    }

    function _setRemoteRouter(uint32 chainId, bytes calldata interop) private {
        // Inbound auth compares the sender with the order's destination settler, and the outbound
        // send uses this address. Its chain id must be the key.
        if (interop.length != 0) {
            (uint256 embedded,) = interop.parseEvmV1Calldata();
            require(embedded == chainId, RemoteRouterChainMismatch(chainId, embedded));
        }
        _router().remoteRouter[chainId] = interop;
        emit RemoteRouterSet(chainId, interop);
    }

    // ============ Messaging - outbound ============

    function _dispatchSettleCrossChain(
        uint32 _originDomain,
        bytes32[] memory _orderIds,
        bytes[] memory _ordersFillerData
    ) internal override {
        _send(_originDomain, RouterMessage.encodeSettle(_orderIds, _ordersFillerData));
    }

    function _dispatchRefundCrossChain(uint32 _originDomain, bytes32[] memory _orderIds) internal override {
        _send(_originDomain, RouterMessage.encodeRefund(_orderIds));
    }

    /// @dev Quotes the native fee the bridge needs to deliver `payload` to `_chainId`.
    function quote(uint32 _chainId, bytes calldata payload) external view returns (uint256) {
        return IGatewayQuote(address(bridge)).quote(_remoteRouter(_chainId), payload);
    }

    // ============ Messaging - inbound ============

    /// @inheritdoc IERC7786Recipient
    /// @dev {bridge} calls this with a message from the matching Router on the source chain. `sender`
    /// is the ERC-7930 interoperable address of that Router. The function uses the source chainId
    /// directly as the origin domain.
    function receiveMessage(bytes32 receiveId, bytes calldata sender, bytes calldata payload)
        external
        payable
        returns (bytes4)
    {
        require(msg.sender == address(bridge), UnauthorizedBridge(msg.sender));

        (uint256 srcChainId, address srcRouter) = sender.parseEvmV1Calldata();
        if (srcChainId > type(uint32).max) revert DomainTooLarge(srcChainId);
        uint32 originDomain = uint32(srcChainId);
        bytes32 messageSender = TypeCasts.addressToBytes32(srcRouter);

        (bool isSettle, bytes32[] memory orderIds, bytes[] memory ordersFillerData) = RouterMessage.decode(payload);
        if (orderIds.length > MAX_BATCH) revert BatchTooLarge(orderIds.length);
        for (uint256 i = 0; i < orderIds.length; i++) {
            if (isSettle) {
                _handleSettleOrder(
                    originDomain, messageSender, receiveId, orderIds[i], abi.decode(ordersFillerData[i], (bytes32))
                );
            } else {
                _handleRefundOrder(originDomain, messageSender, receiveId, orderIds[i]);
            }
        }
        return IERC7786Recipient.receiveMessage.selector;
    }

    // ============ Local domain ============

    function _localDomain() internal view virtual override returns (uint32) {
        return uint32(block.chainid);
    }

    // ============ Internal ============

    function _send(uint32 _chainId, bytes memory _payload) internal {
        // The returnAddress attribute of the hub: the transport sends the extra fee back to the caller.
        bytes[] memory attributes = new bytes[](1);
        attributes[0] = abi.encodeWithSelector(RETURN_ADDRESS_ATTR, msg.sender);
        bridge.sendMessage{value: msg.value}(_remoteRouter(_chainId), _payload, attributes);
    }

    /// @dev ERC-7930 address of the matching IntentRouter on `_chainId`. Reverts if it is not set.
    function _remoteRouter(uint32 _chainId) internal view returns (bytes memory interop) {
        interop = _router().remoteRouter[_chainId];
        require(interop.length != 0, RemoteRouterNotSet(_chainId));
    }
}
