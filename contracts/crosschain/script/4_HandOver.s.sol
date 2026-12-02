// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {console2} from "forge-std/console2.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";

interface IEndpointDelegates {
    function delegates(address oapp) external view returns (address);
}

/// @dev Gives the hub and every deployed adapter to governance. DeployAll gives them to governance
///      already; this script is for a hub deployed with `KEEP_DEPLOYER_AS_OWNER`. It transfers each
///      owner role, and the LayerZero OApp delegate, then reads them back.
///      Governance is the CrosschainBridge precompile on Outbe, and its Interchain Account on
///      any other chain. After this step, a gateway switch, a new remote, a gas default or a pause
///      is a governance proposal.
///
/// Required env: `DEPLOYER_PK` (the current owner), `CONTRACT_SALT` (default `SALT_VERSION`), `CREATE3_FACTORY_ADDRESS`,
///   `OUTBE_CHAIN_ID`, and `OUTBE_RPC_URL` on a chain other than Outbe.
/// Optional env: `LZ_ENDPOINT`, `HYPERLANE_MAILBOX` (select the adapters, as in the deploy).
contract HandOver is DeployScript {
    error NotHandedOver(address target, address holder);
    error UnexpectedOwner(address target, address holder);

    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        address deployer = vm.addr(deployerPk);

        address lz = vm.envOr("LZ_ENDPOINT", address(0)) != address(0)
            ? _predict(factory, salt, deployer, "LayerZeroGatewayAdapter")
            : address(0);
        address hl = vm.envOr("HYPERLANE_MAILBOX", address(0)) != address(0)
            ? _predict(factory, salt, deployer, "HyperlaneGatewayAdapter")
            : address(0);
        address governance = governanceOwner();

        vm.startBroadcast(deployerPk);
        handOver(deployer, governance, _predict(factory, salt, deployer, "ERC7786Bridge"), lz, hl);
        vm.stopBroadcast();
    }

    /// @dev Requires an active broadcast. Each contract must still belong to the deployer or already
    ///      belong to governance. A zero adapter address means the adapter is not deployed.
    function handOver(address deployer, address governance, address bridge, address lz, address hl) public {
        if (lz != address(0)) {
            address holder = Ownable(lz).owner();
            if (holder == deployer) {
                // The endpoint accepts DVN and library changes from the delegate, so it moves first.
                if (IEndpointDelegates(address(LayerZeroGatewayAdapter(lz).endpoint())).delegates(lz) != governance) {
                    LayerZeroGatewayAdapter(lz).setDelegate(governance);
                }
                Ownable(lz).transferOwnership(governance);
            } else if (holder != governance) {
                revert UnexpectedOwner(lz, holder);
            }
            _require(lz, IEndpointDelegates(address(LayerZeroGatewayAdapter(lz).endpoint())).delegates(lz), governance);
        }
        address[2] memory owned = [bridge, hl];
        for (uint256 i = 0; i < owned.length; i++) {
            if (owned[i] == address(0)) continue;
            address holder = Ownable(owned[i]).owner();
            if (holder == deployer) {
                Ownable(owned[i]).transferOwnership(governance);
            } else if (holder != governance) {
                revert UnexpectedOwner(owned[i], holder);
            }
        }
        address[3] memory all = [bridge, lz, hl];
        for (uint256 i = 0; i < all.length; i++) {
            if (all[i] != address(0)) _require(all[i], Ownable(all[i]).owner(), governance);
        }
        console2.log("handed over to governance:", governance);
    }

    function _require(address target, address holder, address governance) private pure {
        if (holder != governance) revert NotHandedOver(target, holder);
    }

    function _predict(address factory, string memory salt, address deployer, string memory label)
        internal
        view
        returns (address)
    {
        return Create3Factory(factory).predict(deployer, keccak256(abi.encodePacked(label, salt)));
    }
}
