// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {CROSSCHAIN_BRIDGE} from "@precompiles/ICrosschainBridge.sol";
import {DeployScript} from "../src/DeployScript.sol";
import {SALT_VERSION} from "../src/SaltVersion.sol";

contract DeployScriptHarness is DeployScript {
    uint32 internal constant OUTBE = 54_322_345;
    address public account = address(0x1CA);

    function setAccount(address next) external {
        account = next;
    }

    function outbeChainId() public pure override returns (uint32) {
        return OUTBE;
    }

    function _governanceAccount(uint32) internal view override returns (address) {
        return account;
    }

    function requireDeclaredChain(uint256[] memory remoteChainIds) external view {
        _requireDeclaredChain(remoteChainIds);
    }
}

contract DeployScriptTest is Test {
    DeployScriptHarness internal script;

    function setUp() public {
        script = new DeployScriptHarness();
    }

    function test_GovernanceIsCrosschainBridgeOnOutbe() public {
        vm.chainId(script.outbeChainId());
        assertTrue(script.onOutbe());
        assertEq(script.governanceOwner(), CROSSCHAIN_BRIDGE);
    }

    function test_GovernanceIsTheInterchainAccountElsewhere() public {
        vm.chainId(97);
        assertFalse(script.onOutbe());
        assertEq(script.governanceOwner(), address(0x1CA));
    }

    function test_NoInterchainAccountReverts() public {
        vm.chainId(97);
        script.setAccount(address(0));
        vm.expectRevert(abi.encodeWithSelector(DeployScript.NoGovernanceAccount.selector, uint32(97)));
        script.governanceOwner();
    }

    /// @dev The only test here that writes these variables: `vm.setEnv` is process-wide.
    function test_BlankSaltIsTheSaltVersion() public {
        vm.setEnv("CONTRACT_SALT", "");
        assertEq(script.saltVersion(), SALT_VERSION, "blank");
        vm.setEnv("CONTRACT_SALT", "v-test");
        assertEq(script.saltVersion(), "v-test", "set");
    }

    function test_AFactoryWithoutCodeReverts() public {
        vm.setEnv("CREATE3_FACTORY_ADDRESS", "0x0000000000000000000000000000000000000F00");
        vm.expectRevert(abi.encodeWithSelector(DeployScript.NoCreate3Factory.selector, address(0xF00)));
        script.create3Factory();
    }

    function test_DeclaredChainIsOutbeOrARemote() public {
        uint256[] memory remotes = new uint256[](1);
        remotes[0] = 97;
        vm.chainId(script.outbeChainId());
        script.requireDeclaredChain(remotes);
        vm.chainId(97);
        script.requireDeclaredChain(remotes);

        vm.chainId(1);
        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, uint256(1)));
        script.requireDeclaredChain(remotes);
    }

    function test_AChainIdAboveUint32Reverts() public {
        uint256 chainId = uint256(type(uint32).max) + 1;
        vm.chainId(chainId);
        vm.expectRevert(abi.encodeWithSelector(DeployScript.DomainTooLarge.selector, chainId));
        script.governanceOwner();
    }
}
