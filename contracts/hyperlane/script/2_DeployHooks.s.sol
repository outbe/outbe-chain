// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Mailbox} from "@hyperlane-xyz/core/contracts/Mailbox.sol";
import {MerkleTreeHook} from "@hyperlane-xyz/core/contracts/hooks/MerkleTreeHook.sol";
import {ProtocolFee} from "@hyperlane-xyz/core/contracts/hooks/ProtocolFee.sol";
import {
    StaticAggregationHookFactory
} from "@hyperlane-xyz/core/contracts/hooks/aggregation/StaticAggregationHookFactory.sol";
import {InterchainGasPaymaster} from "@hyperlane-xyz/core/contracts/hooks/igp/InterchainGasPaymaster.sol";
import {StorageGasOracle} from "@hyperlane-xyz/core/contracts/hooks/igp/StorageGasOracle.sol";
import {IGasOracle} from "@hyperlane-xyz/core/contracts/interfaces/IGasOracle.sol";
import {HYPERLANE_CONTROLLER} from "@precompiles/IHyperlaneController.sol";
import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {ZeroFeeIcaHook} from "../src/ZeroFeeIcaHook.sol";
import {HyperlaneRelay} from "../src/HyperlaneRelay.sol";
import {OwnedGasOracle} from "../src/Owned.sol";
import {IIsm, IMailbox} from "../src/interfaces/IHyperlane.sol";
import {Config, Core, HyperlaneCreate3, HyperlaneStep} from "./HyperlaneCreate3.sol";

/// @dev Deploys the hooks of the Mailbox and sets them:
///
///   * required hook: ICA authorization, MerkleTreeHook and HyperlaneRelay (IGP),
///   * default hook: a ProtocolFee with a fee of 0.
///
/// The gas oracle of each other chain is the HyperlaneController on Outbe, and a StorageGasOracle
/// on the other chains. Outbe also sends messages to itself (an Intex auction on Outbe). The
/// HyperlaneController has no gas data for Outbe, so the gas oracle of the Outbe domain on Outbe
/// is a StorageGasOracle too.
///
/// The StorageGasOracle of each chain gets the default gas data of Outbe, so the fee of a message
/// to Outbe is not 0 after the deploy. On the other chains a vote replaces the gas price
/// (`SetOutbeGasData`). DeployAll runs it.
contract DeployHooks is HyperlaneStep {
    uint256 constant MAX_PROTOCOL_FEE = 0.1 ether;
    /// @dev The default gas data of Outbe: the rate 1, as the HyperlaneController sets it.
    uint128 constant OUTBE_EXCHANGE_RATE = 1e10;
    uint128 constant OUTBE_GAS_PRICE = 8;

    function deployHooks(address factory, string memory salt, Core memory a, Config memory c) public {
        if (a.merkleTreeHook.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.MERKLE_TREE_HOOK,
                abi.encodePacked(type(MerkleTreeHook).creationCode, abi.encode(a.mailbox))
            );
        }
        if (a.zeroFeeIcaHook.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.ZERO_FEE_ICA_HOOK,
                abi.encodePacked(type(ZeroFeeIcaHook).creationCode, abi.encode(a.icaRouter, icaOwner(a, c)))
            );
        }
        if (a.relay.code.length == 0) {
            _proxy(
                factory,
                salt,
                HyperlaneCreate3.RELAY,
                address(new HyperlaneRelay(IMailbox(a.mailbox), IIsm(a.ism), a.icaRouter)),
                a.proxyAdmin,
                // The beneficiary is the HyperlaneRelay: see the contract.
                abi.encodeCall(InterchainGasPaymaster.initialize, (c.owner, a.relay))
            );
        }
        if (a.hookFactory.code.length == 0) {
            _create3(factory, salt, HyperlaneCreate3.HOOK_FACTORY, type(StaticAggregationHookFactory).creationCode);
        }
        if (a.protocolFee.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.PROTOCOL_FEE,
                abi.encodePacked(
                    type(ProtocolFee).creationCode, abi.encode(MAX_PROTOCOL_FEE, uint256(0), c.owner, c.owner)
                )
            );
        }
        if (a.gasOracle.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.GAS_ORACLE,
                abi.encodePacked(type(OwnedGasOracle).creationCode, abi.encode(c.owner))
            );
        }

        address required = requiredHook(a);
        if (required.code.length == 0) StaticAggregationHookFactory(a.hookFactory).deploy(_requiredHooks(a));
        Mailbox mailbox = Mailbox(a.mailbox);
        if (address(mailbox.requiredHook()) != required) mailbox.setRequiredHook(required);
        if (address(mailbox.defaultHook()) != a.protocolFee) mailbox.setDefaultHook(a.protocolFee);

        InterchainGasPaymaster.GasParam[] memory params = _missingGasConfigs(a, c);
        if (params.length != 0) HyperlaneRelay(payable(a.relay)).setDestinationGasConfigs(params);

        // The first domain of the config is Outbe. A rate of 0 means no gas data: a later run does
        // not replace the gas price of a vote.
        uint32 outbe = c.domains[0];
        (uint128 rate,) = StorageGasOracle(a.gasOracle).remoteGasData(outbe);
        if (rate == 0) {
            StorageGasOracle(a.gasOracle)
                .setRemoteGasData(StorageGasOracle.RemoteGasDataConfig(outbe, OUTBE_EXCHANGE_RATE, OUTBE_GAS_PRICE));
        }
    }

    /// @dev The aggregation hook of `a`. The factory must exist.
    function requiredHook(Core memory a) public view returns (address) {
        return StaticAggregationHookFactory(a.hookFactory).getAddress(_requiredHooks(a));
    }

    /// @dev The only caller authorized to dispatch through the zero-fee ICA router on this chain.
    function icaOwner(Core memory a, Config memory c) public pure returns (address) {
        return c.outbe ? CROSSCHAIN_BRIDGE : a.intexAuctionTargetRouter;
    }

    /// @dev The gas oracle of `domain` on this chain.
    function gasOracle(Core memory a, Config memory c, uint32 domain) public view returns (address) {
        return c.outbe && domain != block.chainid ? HYPERLANE_CONTROLLER : a.gasOracle;
    }

    function _requiredHooks(Core memory a) private pure returns (address[] memory hooks) {
        hooks = new address[](3);
        (hooks[0], hooks[1], hooks[2]) = (a.zeroFeeIcaHook, a.merkleTreeHook, a.relay);
    }

    /// @dev The gas configs that the HyperlaneRelay does not have: the other chains, and on Outbe
    ///      also Outbe.
    function _missingGasConfigs(Core memory a, Config memory c)
        private
        view
        returns (InterchainGasPaymaster.GasParam[] memory params)
    {
        params = new InterchainGasPaymaster.GasParam[](c.domains.length);
        uint256 count;
        for (uint256 i = 0; i < c.domains.length; i++) {
            uint32 domain = c.domains[i];
            if (domain == block.chainid && !c.outbe) continue;
            IGasOracle oracle = IGasOracle(gasOracle(a, c, domain));
            (IGasOracle current,) = HyperlaneRelay(payable(a.relay)).destinationGasConfigs(domain);
            if (current == oracle) continue;
            params[count++] = InterchainGasPaymaster.GasParam(domain, InterchainGasPaymaster.DomainGasConfig(oracle, 0));
        }
        assembly ("memory-safe") {
            mstore(params, count)
        }
    }
}
