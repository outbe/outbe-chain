// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {
    OAppUpgradeable,
    Origin,
    MessagingFee,
    MessagingReceipt
} from "@layerzerolabs/oapp-evm-upgradeable/contracts/oapp/OAppUpgradeable.sol";
import {OptionsBuilder} from "@layerzerolabs/oapp-evm/contracts/oapp/libs/OptionsBuilder.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IERC7786GatewaySource, IERC7786Recipient} from "../interfaces/IERC7786.sol";
import {IGatewayQuote} from "../interfaces/IGatewayQuote.sol";
import {GasLimitAttribute} from "../libs/GasLimitAttribute.sol";

/**
 * @dev ERC-7786 gateway adapter for LayerZero V2.
 *
 * Wraps a LayerZero `OApp` behind the ERC-7786 `IERC7786GatewaySource` interface. A
 * protocol-agnostic facade (e.g. {ERC7786Bridge}) can then route messages through LayerZero without
 * knowing anything about endpoint ids or peers. All LayerZero-specific concerns live here:
 *
 * * chainId <-> LayerZero endpoint id (eid) equivalence,
 * * peer registration (the matching adapter on the remote chain) and the inbound peer check
 *   (inherited from OApp),
 * * native fee payment via `msg.value` and destination gas options.
 *
 * Outbound: {sendMessage} resolves the recipient's chainId to an eid and `_lzSend`s the wrapped
 * package. Inbound: {_lzReceive} unwraps the package and forwards it to the ERC-7786 recipient
 * encoded in the message.
 *
 * NOTE: EVM chains only. This adapter parses the ERC-7930 recipient as an EVM v1 interoperable
 * address.
 *
 * UUPS upgradeable behind an ERC1967 proxy. The endpoint is an implementation immutable, so every
 * upgrade must pass the same endpoint to the constructor.
 */
contract LayerZeroGatewayAdapter is OAppUpgradeable, UUPSUpgradeable, IERC7786GatewaySource, IGatewayQuote {
    using OptionsBuilder for bytes;
    using InteroperableAddress for bytes;

    /// @custom:storage-location erc7201:outbe.crosschain.LayerZeroGatewayAdapter
    struct LayerZeroGatewayAdapterStorage {
        /// @dev ERC-7930 EVM chainId => LayerZero endpoint id. Zero means "not registered".
        mapping(uint256 chainId => uint32 eid) chainIdToEid;
        /// @dev LayerZero endpoint id => ERC-7930 EVM chainId (reverse of {chainIdToEid}).
        mapping(uint32 eid => uint256 chainId) eidToChainId;
        /// @dev Gas granted to the recipient's execution on the destination chain.
        uint128 defaultGasLimit;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.crosschain.LayerZeroGatewayAdapter")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0xf82677abd6da6aac4bbf225d3f3184852009da66eb49ef6e427071fcce374a00;

    /// @dev The peer comes in the LayerZero `PeerSet` event of the same call.
    event ChainEidSet(uint256 indexed chainId, uint32 indexed eid);
    event DefaultGasLimitSet(uint128 gasLimit);
    event MessageReceived(uint32 indexed srcEid, bytes32 indexed sender, bytes payload);

    error UnknownDestinationChain(uint256 chainId);
    error RecipientExecutionFailed();

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address endpoint_) OAppUpgradeable(endpoint_) {
        _disableInitializers();
    }

    /// @dev The adapter on another LayerZero endpoint, as `initialize` takes it.
    struct RemotePeer {
        uint32 eid;
        bytes32 peer;
        uint256 chainId;
    }

    /// @param owner_ The owner, also the OApp delegate of the endpoint.
    function initialize(address owner_, RemotePeer[] calldata peers_) external initializer {
        __Ownable_init(owner_);
        __OApp_init(owner_);
        _s().defaultGasLimit = 200_000;
        for (uint256 i = 0; i < peers_.length; i++) {
            _setPeerWithChain(peers_[i].eid, peers_[i].peer, peers_[i].chainId);
        }
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    function _s() private pure returns (LayerZeroGatewayAdapterStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    // =================================================== Getters ===================================================

    function chainIdToEid(uint256 chainId) public view returns (uint32) {
        return _s().chainIdToEid[chainId];
    }

    function eidToChainId(uint32 eid) public view returns (uint256) {
        return _s().eidToChainId[eid];
    }

    function defaultGasLimit() public view returns (uint128) {
        return _s().defaultGasLimit;
    }

    // =================================================== Config ====================================================

    /**
     * @dev Sets the remote adapter (`peer`) for a LayerZero `eid` and binds that `eid` to an
     * EVM `chainId`. Mirrors LayerZero's peer model and adds the chainId equivalence that the
     * ERC-7786 layer needs.
     */
    function setPeerWithChain(uint32 eid, bytes32 peer, uint256 chainId) public virtual onlyOwner {
        _setPeerWithChain(eid, peer, chainId);
    }

    function _setPeerWithChain(uint32 eid, bytes32 peer, uint256 chainId) internal {
        _getOAppCoreStorage().peers[eid] = peer;
        emit PeerSet(eid, peer);
        LayerZeroGatewayAdapterStorage storage $ = _s();
        $.chainIdToEid[chainId] = eid;
        $.eidToChainId[eid] = chainId;
        emit ChainEidSet(chainId, eid);
    }

    function setDefaultGasLimit(uint128 gasLimit) public virtual onlyOwner {
        _s().defaultGasLimit = gasLimit;
        emit DefaultGasLimitSet(gasLimit);
    }

    // ============================================ IERC7786GatewaySource ============================================

    /// @inheritdoc IERC7786GatewaySource
    function supportsAttribute(bytes4 selector) public pure virtual returns (bool) {
        return selector == GasLimitAttribute.SELECTOR || selector == GasLimitAttribute.RETURN_SELECTOR;
    }

    /// @inheritdoc IERC7786GatewaySource
    function sendMessage(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        public
        payable
        virtual
        returns (bytes32)
    {
        uint32 dstEid = _eidForRecipient(recipient);

        // Carry the source sender and the final recipient so the remote adapter can deliver per
        // ERC-7786.
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        bytes memory adapterPayload = abi.encode(sender, recipient, payload);
        bytes memory options = _options(GasLimitAttribute.resolve(attributes, defaultGasLimit()));

        // msg.value funds the LayerZero native fee. The endpoint sends the extra fee to the
        // returnAddress attribute, or to the caller (the hub) when the attribute is absent.
        // The LayerZero guid is returned as sendId, to follow the delivery in LayerZero Scan.
        MessagingReceipt memory receipt = _lzSend(
            dstEid,
            adapterPayload,
            options,
            MessagingFee(msg.value, 0),
            payable(GasLimitAttribute.returnAddress(attributes, msg.sender))
        );

        emit MessageSent(receipt.guid, sender, recipient, payload, msg.value, attributes);
        return receipt.guid;
    }

    /// @inheritdoc IGatewayQuote
    /// @dev Quotes the LayerZero native fee using `defaultGasLimit` for destination execution.
    function quote(bytes calldata recipient, bytes calldata payload) public view virtual returns (uint256 nativeFee) {
        return _quoteWithGas(recipient, payload, defaultGasLimit());
    }

    /// @dev Quotes the native fee. Takes the destination gas from the executionGasLimit attribute
    /// (or `defaultGasLimit` when absent), so the estimate matches {sendMessage}.
    function quote(bytes calldata recipient, bytes calldata payload, bytes[] calldata attributes)
        public
        view
        virtual
        returns (uint256 nativeFee)
    {
        return _quoteWithGas(recipient, payload, GasLimitAttribute.resolve(attributes, defaultGasLimit()));
    }

    // ============================================== LayerZero inbound ==============================================

    function _lzReceive(
        Origin calldata origin,
        bytes32 guid,
        bytes calldata message,
        address,
        /*executor*/
        bytes calldata /*extraData*/
    )
        internal
        virtual
        override
    {
        // OApp already verified `origin.sender == peers[origin.srcEid]` (the trusted remote
        // adapter).
        emit MessageReceived(origin.srcEid, origin.sender, message);

        (bytes memory sender, bytes memory recipient, bytes memory payload) = abi.decode(message, (bytes, bytes, bytes));

        (, address target) = recipient.parseEvmV1();
        bytes4 result = IERC7786Recipient(target).receiveMessage(guid, sender, payload);
        require(result == IERC7786Recipient.receiveMessage.selector, RecipientExecutionFailed());
    }

    // ================================================== Internal ===================================================

    function _eidForRecipient(bytes calldata recipient) internal view virtual returns (uint32 dstEid) {
        (uint256 chainId,) = recipient.parseEvmV1Calldata();
        dstEid = _s().chainIdToEid[chainId];
        require(dstEid != 0, UnknownDestinationChain(chainId));
    }

    function _options(uint128 gasLimit) private pure returns (bytes memory) {
        return OptionsBuilder.newOptions().addExecutorLzReceiveOption(gasLimit, 0);
    }

    function _quoteWithGas(bytes calldata recipient, bytes calldata payload, uint128 gasLimit)
        private
        view
        returns (uint256)
    {
        uint32 dstEid = _eidForRecipient(recipient);
        bytes memory sender = InteroperableAddress.formatEvmV1(block.chainid, msg.sender);
        bytes memory adapterPayload = abi.encode(sender, recipient, payload);
        return _quote(dstEid, adapterPayload, _options(gasLimit), false).nativeFee;
    }
}
