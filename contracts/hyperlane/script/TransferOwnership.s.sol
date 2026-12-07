// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {ProtocolFee} from "@hyperlane-xyz/core/contracts/hooks/ProtocolFee.sol";
import {InterchainAccountRouter} from "@hyperlane-xyz/core/contracts/middleware/InterchainAccountRouter.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Ownable2Step} from "@openzeppelin/contracts/access/Ownable2Step.sol";
import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {DeployAll} from "./DeployAll.s.sol";
import {Config, Core} from "./HyperlaneCreate3.sol";

/// @dev Gives the Hyperlane contracts of one chain to governance: the CrosschainBridge precompile on
///      Outbe, its Interchain Account on each other chain. Run it on every chain after DeployAll,
///      and before InitializeController.
///
/// The ISM has an ownership of two steps: this script names governance, and the
/// HyperlaneController accepts in InitializeController.
///
/// A contract that the deployer does not own is passed, so a re-run sends only what is missing.
///
/// Env: the env of DeployAll.
contract TransferOwnership is DeployAll {
    function run() public virtual override {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        Config memory c = config(deployer);
        Core memory a = addresses(create3Factory(), saltVersion(), deployer);
        address governance = governanceAccount(a, c);
        console2.log("Governance:", governance);

        vm.startBroadcast(deployerPk);
        transferOwnership(a, c, governance);
        vm.stopBroadcast();
        console2.log("=== TransferOwnership complete ===");
    }

    /// @dev The Interchain Account router has the same address on every chain and no ISM for a chain,
    ///      so this chain derives the account that the router on Outbe sends to.
    function governanceAccount(Core memory a, Config memory c) public view returns (address) {
        if (c.outbe) return CROSSCHAIN_BRIDGE;
        return address(
            InterchainAccountRouter(payable(a.icaRouter))
                .getLocalInterchainAccount(c.domains[0], CROSSCHAIN_BRIDGE, a.icaRouter, address(0))
        );
    }

    /// @dev Requires an active broadcast from the deployer, the owner in `c`.
    function transferOwnership(Core memory a, Config memory c, address governance) public {
        if (ProtocolFee(a.protocolFee).owner() == c.owner) ProtocolFee(a.protocolFee).setBeneficiary(governance);
        address[6] memory owned = [a.mailbox, a.proxyAdmin, a.protocolFee, a.relay, a.icaRouter, a.gasOracle];
        for (uint256 i = 0; i < owned.length; i++) {
            if (owned[i].code.length == 0) continue; // No StorageGasOracle on Outbe.
            if (Ownable(owned[i]).owner() == c.owner) Ownable(owned[i]).transferOwnership(governance);
        }
        Ownable2Step ism = Ownable2Step(a.ism);
        if (ism.owner() == c.owner && ism.pendingOwner() != governance) ism.transferOwnership(governance);
    }
}
