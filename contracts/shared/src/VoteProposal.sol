// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {DeployScript} from "@shared/DeployScript.sol";

/// @dev Builds one `upgradeContracts` payload of the Update vote from the upgrades recorded on each
///      chain. Env: `EXECUTION_DELAY_BLOCKS` (at least 50).
abstract contract VoteProposal is DeployScript {
    error DeployerOwns(address proxy);

    string[] internal entries;

    /// @dev The blocks between the approval and the first block where `applyApproved` may run.
    function _executionDelayBlocks() internal view virtual returns (uint256) {
        return vm.envUint("EXECUTION_DELAY_BLOCKS");
    }

    /// @dev Records `proxy.upgradeToAndCall(implementation, callData)` on the current chain.
    function _record(address proxy, address implementation, bytes memory callData) internal {
        entries.push(
            string.concat(
                '{"chainId":',
                vm.toString(block.chainid),
                ',"proxy":"',
                vm.toString(proxy),
                '","implementation":"',
                vm.toString(implementation),
                '","callData":"',
                vm.toString(callData),
                '"}'
            )
        );
    }

    /// @dev Records an owner call of `proxy` as an upgrade to its current implementation. A proxy that
    ///      `deployer` still owns reverts: the vote could not apply it.
    function _recordOwnerCall(address deployer, address proxy, bytes memory callData) internal {
        if (Ownable(proxy).owner() == deployer) revert DeployerOwns(proxy);
        _record(proxy, address(uint160(uint256(vm.load(proxy, ERC1967Utils.IMPLEMENTATION_SLOT)))), callData);
    }

    /// @dev The `upgradeContracts` payload of the recorded entries, empty if there are none.
    function proposal() public view returns (string memory) {
        if (entries.length == 0) return "";
        string memory list = entries[0];
        for (uint256 i = 1; i < entries.length; i++) {
            list = string.concat(list, ",", entries[i]);
        }
        return string.concat(
            '{"operation":"upgradeContracts","executionDelayBlocks":',
            vm.toString(_executionDelayBlocks()),
            ',"upgrades":[',
            list,
            "]}"
        );
    }
}
