// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {IntexCreate3} from "./IntexCreate3.sol";

/// @dev What every Intex script reads: the CREATE3 factory, the salt, the five predicted proxies and
///      the accounts of Outbe on this chain.
///      Env: `CREATE3_FACTORY_ADDRESS`, `CONTRACT_SALT` (blank or unset: `SALT_VERSION`),
///      `OUTBE_CHAIN_ID`, and `OUTBE_RPC_URL` where the Interchain Account of Outbe is read.
abstract contract IntexScript is DeployScript {
    error AddressMismatch(string label, address predicted, address deployed);
    error NoOutbeAccount(uint32 domain);

    function create3Factory() public view virtual returns (address factory) {
        factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        require(factory.code.length != 0, "Create3Factory not deployed - deploy it from contracts/shared first");
    }

    function saltVersion() public view virtual returns (string memory version) {
        version = vm.envOr("CONTRACT_SALT", string(""));
        if (bytes(version).length == 0) version = SALT_VERSION;
    }

    /// @dev The five Intex proxies of `deployer` on this chain, deployed or not.
    function stack(address deployer) public view returns (IntexCreate3.Stack memory) {
        return IntexCreate3.stack(create3Factory(), deployer, saltVersion());
    }

    /// @dev The Interchain Account of Outbe on this chain, Outbe included. HyperlaneController must
    ///      know this chain and its router first.
    function outbeAccount() public returns (address account) {
        uint32 domain = _domain(block.chainid);
        account = _remoteAccount(domain);
        if (account == address(0)) revert NoOutbeAccount(domain);
    }

    /// @dev Deploys `implementation` behind the proxy at `predicted`. Requires an active broadcast
    ///      from the deployer `predicted` was derived for.
    function _deployProxy(string memory label, address predicted, address implementation, bytes memory initData)
        internal
    {
        address proxy = Create3Proxy.deploy(
            Create3Factory(create3Factory()), IntexCreate3.salt(label, saltVersion()), implementation, initData
        );
        if (proxy != predicted) revert AddressMismatch(label, predicted, proxy);
    }

    function _governanceAccount(uint32 domain) internal override returns (address) {
        return _remoteAccount(domain);
    }

    /// @dev `virtual` so a test harness can supply the Interchain Account.
    function _remoteAccount(uint32 domain) internal virtual returns (address) {
        return _readGovernanceAccount(domain);
    }
}
