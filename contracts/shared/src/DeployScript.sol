// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";
import {CROSSCHAIN_BRIDGE, ICrosschainBridge} from "@precompiles/ICrosschainBridge.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";

/// @dev The base of the deploy scripts: the CREATE3 factory and salt, the governance owner and the
///      read-back. Env: `CREATE3_FACTORY_ADDRESS`, `CONTRACT_SALT` (blank or unset: `SALT_VERSION`),
///      `OUTBE_CHAIN_ID`, and `OUTBE_RPC_URL` where the Interchain Account of governance is read.
abstract contract DeployScript is Script {
    error DomainTooLarge(uint256 chainId);
    error OutbeRpcChainMismatch(uint256 outbeChainId, uint256 rpcChainId);
    error NoGovernanceAccount(uint32 domain);
    error LinkMismatch(address proxy, string link);
    error NoCreate3Factory(address factory);
    error UndeclaredChain(uint256 chainId);

    /// @dev The factory on the current chain: a script that visits several chains reads it on each.
    function create3Factory() public view virtual returns (address factory) {
        factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        if (factory.code.length == 0) revert NoCreate3Factory(factory);
    }

    function saltVersion() public view virtual returns (string memory version) {
        version = vm.envOr("CONTRACT_SALT", string(""));
        if (bytes(version).length == 0) version = SALT_VERSION;
    }

    function outbeChainId() public view virtual returns (uint32) {
        return _domain(vm.envUint("OUTBE_CHAIN_ID"));
    }

    function onOutbe() public view virtual returns (bool) {
        return block.chainid == outbeChainId();
    }

    /// @dev Governance on this chain: CrosschainBridge on Outbe, its Interchain Account elsewhere.
    function governanceOwner() public virtual returns (address account) {
        if (onOutbe()) return CROSSCHAIN_BRIDGE;
        uint32 domain = _domain(block.chainid);
        account = _governanceAccount(domain);
        if (account == address(0)) revert NoGovernanceAccount(domain);
    }

    /// @dev Asks CrosschainBridge on the Outbe node for its Interchain Account on `domain`. A fork cannot
    ///      run the precompile, so this is a raw `eth_call`, to a node whose chain id is `OUTBE_CHAIN_ID`.
    ///      `virtual` so a test harness, which has no Outbe node, can supply the account.
    function _governanceAccount(uint32 domain) internal virtual returns (address) {
        string memory rpcUrl = vm.envString("OUTBE_RPC_URL");
        uint256 rpcChainId = vm.parseUint(vm.toString(vm.rpc(rpcUrl, "eth_chainId", "[]")));
        if (rpcChainId != outbeChainId()) revert OutbeRpcChainMismatch(outbeChainId(), rpcChainId);
        string memory params = string.concat(
            '[{"to":"',
            vm.toString(CROSSCHAIN_BRIDGE),
            '","data":"',
            vm.toString(abi.encodeCall(ICrosschainBridge.remoteAccount, (domain))),
            '"},"latest"]'
        );
        return abi.decode(vm.rpc(rpcUrl, "eth_call", params), (address));
    }

    /// @dev Refuses a chain that is neither Outbe nor one of `remoteChainIds`, so a wrong RPC deploys nothing.
    function _requireDeclaredChain(uint256[] memory remoteChainIds) internal view {
        if (onOutbe()) return;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] == block.chainid) return;
        }
        revert UndeclaredChain(block.chainid);
    }

    /// @dev The read-back after a deploy: each link, setting and owner of a proxy must hold.
    function _check(address proxy, bool holds, string memory link) internal pure {
        if (!holds) revert LinkMismatch(proxy, link);
    }

    /// @dev One `NAME=0x…` line of the deploy output; NAME is the env name another deploy reads it by,
    ///      else the contract's.
    function _logAddress(string memory name, address account) internal pure {
        console2.log(string.concat(name, "=%s"), account);
    }

    function _domain(uint256 chainId) internal pure returns (uint32) {
        if (chainId > type(uint32).max) revert DomainTooLarge(chainId);
        // forge-lint: disable-next-line(unsafe-typecast) -- checked against uint32 above
        return uint32(chainId);
    }
}
