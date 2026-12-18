// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {Mailbox} from "@hyperlane-xyz/core/contracts/Mailbox.sol";
import {StorageMessageIdMultisigIsm} from "@hyperlane-xyz/core/contracts/isms/multisig/StorageMultisigIsm.sol";
import {ValidatorAnnounce} from "@hyperlane-xyz/core/contracts/isms/multisig/ValidatorAnnounce.sol";
import {MerkleTreeHook} from "@hyperlane-xyz/core/contracts/hooks/MerkleTreeHook.sol";
import {IGasOracle} from "@hyperlane-xyz/core/contracts/interfaces/IGasOracle.sol";
import {InterchainAccountRouter} from "@hyperlane-xyz/core/contracts/middleware/InterchainAccountRouter.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {ZeroFeeIcaHook} from "../src/ZeroFeeIcaHook.sol";
import {HyperlaneRelay} from "../src/HyperlaneRelay.sol";
import {DeployMailbox} from "./1_DeployMailbox.s.sol";
import {DeployHooks} from "./2_DeployHooks.s.sol";
import {DeployRouter} from "./3_DeployRouter.s.sol";
import {Config, Core} from "./HyperlaneCreate3.sol";

/// @dev Deploys the Hyperlane contracts on one chain, each at its CREATE3 address, then reads every
///      link and owner back. A contract that already exists is kept, and a re-run only checks.
///   1. ProxyAdmin, multisig ISM, Mailbox
///   2. MerkleTreeHook, HyperlaneRelay (the IGP), gas oracle, the required hook and the default hook
///   3. ValidatorAnnounce, Interchain Account router
///
/// The owner is the deployer: governance has no account before the HyperlaneController is
/// initialized. TransferOwnership gives the contracts to governance.
///
/// Env: `DEPLOYER_PK`, `CREATE3_FACTORY_ADDRESS`, `OUTBE_CHAIN_ID`, `REMOTE_CHAIN_IDS`, `VALIDATORS`,
///   `VALIDATOR_THRESHOLD`; optional `CONTRACT_SALT` (blank or unset: `SALT_VERSION`).
contract DeployAll is DeployScript, DeployMailbox, DeployHooks, DeployRouter {
    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        Config memory c = config(deployer);
        string memory salt = saltVersion();
        address factory = create3Factory();
        console2.log("Salt:", salt);

        vm.startBroadcast(deployerPk);
        deployAll(factory, salt, deployer, c);
        vm.stopBroadcast();

        Core memory a = addresses(factory, salt, deployer);
        checkCore(a, c);
        logAddresses(a);
        console2.log("=== DeployAll complete ===");
    }

    /// @dev The chains of the deployment are Outbe and `REMOTE_CHAIN_IDS`.
    function config(address deployer) public view returns (Config memory c) {
        uint256[] memory remoteChainIds = vm.envOr("REMOTE_CHAIN_IDS", ",", new uint256[](0));
        _requireDeclaredChain(remoteChainIds);
        c.owner = deployer;
        c.outbe = onOutbe();
        c.validators = vm.envAddress("VALIDATORS", ",");
        // forge-lint: disable-next-line(unsafe-typecast) -- the ISM refuses a threshold above the validator count
        c.threshold = uint8(vm.envUint("VALIDATOR_THRESHOLD"));
        c.domains = new uint32[](remoteChainIds.length + 1);
        c.domains[0] = outbeChainId();
        uint256 count = 1;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            uint32 domain = _domain(remoteChainIds[i]);
            if (domain != c.domains[0]) c.domains[count++] = domain;
        }
        uint32[] memory domains = c.domains;
        assembly ("memory-safe") {
            mstore(domains, count)
        }
    }

    /// @dev Requires an active broadcast from `deployer`.
    function deployAll(address factory, string memory salt, address deployer, Config memory c) public {
        _domain(block.chainid);
        Core memory a = addresses(factory, salt, deployer);
        deployMailbox(factory, salt, a, c);
        deployHooks(factory, salt, a, c);
        deployRouter(factory, salt, a, c);
    }

    function logAddresses(Core memory a) public pure {
        _logAddress("HYPERLANE_PROXY_ADMIN_ADDRESS", a.proxyAdmin);
        _logAddress("HYPERLANE_MAILBOX", a.mailbox);
        _logAddress("HYPERLANE_ISM_ADDRESS", a.ism);
        _logAddress("HYPERLANE_MERKLE_TREE_HOOK_ADDRESS", a.merkleTreeHook);
        _logAddress("HYPERLANE_RELAY_ADDRESS", a.relay);
        _logAddress("HYPERLANE_GAS_ORACLE_ADDRESS", a.gasOracle);
        _logAddress("HYPERLANE_PROTOCOL_FEE_ADDRESS", a.protocolFee);
        _logAddress("HYPERLANE_VALIDATOR_ANNOUNCE_ADDRESS", a.validatorAnnounce);
        _logAddress("HYPERLANE_ICA_ROUTER_ADDRESS", a.icaRouter);
        _logAddress("HYPERLANE_ZERO_FEE_ICA_HOOK_ADDRESS", a.zeroFeeIcaHook);
    }

    /// @dev Reverts unless every contract of `a` holds the links and the owner that `c` asks for.
    function checkCore(Core memory a, Config memory c) public view {
        address[6] memory owned = [a.proxyAdmin, a.mailbox, a.ism, a.relay, a.protocolFee, a.icaRouter];
        for (uint256 i = 0; i < owned.length; i++) {
            _check(owned[i], owned[i].code.length != 0, "code");
            _check(owned[i], Ownable(owned[i]).owner() == c.owner, "owner");
        }
        _check(a.gasOracle, Ownable(a.gasOracle).owner() == c.owner, "owner");

        Mailbox mailbox = Mailbox(a.mailbox);
        _check(a.mailbox, mailbox.localDomain() == block.chainid, "localDomain");
        _check(a.mailbox, address(mailbox.defaultIsm()) == a.ism, "defaultIsm");
        _check(a.mailbox, address(mailbox.defaultHook()) == a.protocolFee, "defaultHook");
        _check(a.mailbox, address(mailbox.requiredHook()) == requiredHook(a), "requiredHook");

        (address[] memory validators, uint8 threshold) = StorageMessageIdMultisigIsm(a.ism).validatorsAndThreshold("");
        _check(a.ism, keccak256(abi.encode(validators)) == keccak256(abi.encode(c.validators)), "validators");
        _check(a.ism, threshold == c.threshold, "threshold");

        HyperlaneRelay relay = HyperlaneRelay(payable(a.relay));
        _check(a.relay, address(relay.MAILBOX()) == a.mailbox, "MAILBOX");
        _check(a.relay, address(relay.ISM()) == a.ism, "ISM");
        _check(a.relay, relay.beneficiary() == a.relay, "beneficiary");
        _check(a.relay, relay.FREE_SENDER() == a.icaRouter, "FREE_SENDER");
        ZeroFeeIcaHook guard = ZeroFeeIcaHook(a.zeroFeeIcaHook);
        _check(a.zeroFeeIcaHook, guard.ICA_ROUTER() == a.icaRouter, "ICA_ROUTER");
        _check(a.zeroFeeIcaHook, guard.ALLOWED_OWNER() == icaOwner(a, c), "ALLOWED_OWNER");
        _check(a.merkleTreeHook, address(MerkleTreeHook(a.merkleTreeHook).mailbox()) == a.mailbox, "mailbox");
        _check(a.validatorAnnounce, address(ValidatorAnnounce(a.validatorAnnounce).mailbox()) == a.mailbox, "mailbox");

        InterchainAccountRouter router = InterchainAccountRouter(payable(a.icaRouter));
        _check(a.icaRouter, address(router.mailbox()) == a.mailbox, "mailbox");
        _check(a.icaRouter, address(router.hook()) == address(0), "hook");
        for (uint256 i = 0; i < c.domains.length; i++) {
            uint32 domain = c.domains[i];
            _check(a.icaRouter, router.routers(domain) == bytes32(uint256(uint160(a.icaRouter))), "router");
            if (domain == block.chainid && !c.outbe) continue;
            (IGasOracle current,) = relay.destinationGasConfigs(domain);
            _check(a.relay, address(current) == gasOracle(a, c, domain), "gasOracle");
        }
    }
}
