// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {TransparentUpgradeableProxy} from "@hyperlane-xyz/core/contracts/upgrade/TransparentUpgradeableProxy.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";

/// @dev CREATE3 labels of the Hyperlane contracts (see Create3Label). Each address depends only on
///      (factory, deployer, label, salt), so every chain gets the same address for each contract.
library HyperlaneCreate3 {
    string internal constant PROXY_ADMIN = "HyperlaneProxyAdmin";
    string internal constant MAILBOX = "HyperlaneMailbox";
    string internal constant ISM = "HyperlaneIsm";
    string internal constant MERKLE_TREE_HOOK = "HyperlaneMerkleTreeHook";
    string internal constant RELAY = "HyperlaneRelay";
    string internal constant GAS_ORACLE = "HyperlaneGasOracle";
    string internal constant HOOK_FACTORY = "HyperlaneAggregationHookFactory";
    string internal constant PROTOCOL_FEE = "HyperlaneProtocolFee";
    string internal constant VALIDATOR_ANNOUNCE = "HyperlaneValidatorAnnounce";
    string internal constant ICA_ROUTER = Create3Label.ICA_ROUTER;
    string internal constant ZERO_FEE_ICA_HOOK = "HyperlaneZeroFeeIcaHook";
}

/// @dev The CREATE3 addresses of the Hyperlane contracts of one deployer. They are the same on every chain.
struct Core {
    address proxyAdmin;
    address mailbox;
    address ism;
    address merkleTreeHook;
    address relay;
    address gasOracle;
    address hookFactory;
    address protocolFee;
    address validatorAnnounce;
    address icaRouter;
    address intexAuctionTargetRouter;
    /// @dev The required hook that checks the owner of Interchain Account calls.
    address zeroFeeIcaHook;
}

/// @dev What the deploy of one chain needs. `domains` are all the chains of the deployment, this one included.
struct Config {
    address owner;
    bool outbe;
    address[] validators;
    uint8 threshold;
    uint32[] domains;
}

/// @dev The base of the deploy steps. A step keeps a contract that exists, so a re-run sends nothing.
abstract contract HyperlaneStep is Script {
    function addresses(address factory, string memory salt, address deployer) public view returns (Core memory) {
        return Core({
            proxyAdmin: Create3Label.predict(factory, deployer, HyperlaneCreate3.PROXY_ADMIN, salt),
            mailbox: Create3Label.predict(factory, deployer, HyperlaneCreate3.MAILBOX, salt),
            ism: Create3Label.predict(factory, deployer, HyperlaneCreate3.ISM, salt),
            merkleTreeHook: Create3Label.predict(factory, deployer, HyperlaneCreate3.MERKLE_TREE_HOOK, salt),
            relay: Create3Label.predict(factory, deployer, HyperlaneCreate3.RELAY, salt),
            gasOracle: Create3Label.predict(factory, deployer, HyperlaneCreate3.GAS_ORACLE, salt),
            hookFactory: Create3Label.predict(factory, deployer, HyperlaneCreate3.HOOK_FACTORY, salt),
            protocolFee: Create3Label.predict(factory, deployer, HyperlaneCreate3.PROTOCOL_FEE, salt),
            validatorAnnounce: Create3Label.predict(factory, deployer, HyperlaneCreate3.VALIDATOR_ANNOUNCE, salt),
            icaRouter: Create3Label.predict(factory, deployer, HyperlaneCreate3.ICA_ROUTER, salt),
            intexAuctionTargetRouter: Create3Label.predict(
                factory, deployer, Create3Label.INTEX_AUCTION_TARGET_ROUTER, salt
            ),
            zeroFeeIcaHook: Create3Label.predict(factory, deployer, HyperlaneCreate3.ZERO_FEE_ICA_HOOK, salt)
        });
    }

    function _create3(address factory, string memory salt, string memory label, bytes memory initCode) internal {
        Create3Factory(factory).deploy(Create3Label.salt(label, salt), initCode);
    }

    /// @dev A proxy of Hyperlane, with the call of `initData` in the same transaction.
    function _proxy(
        address factory,
        string memory salt,
        string memory label,
        address implementation,
        address proxyAdmin,
        bytes memory initData
    ) internal {
        _create3(
            factory,
            salt,
            label,
            abi.encodePacked(
                type(TransparentUpgradeableProxy).creationCode, abi.encode(implementation, proxyAdmin, initData)
            )
        );
    }
}
