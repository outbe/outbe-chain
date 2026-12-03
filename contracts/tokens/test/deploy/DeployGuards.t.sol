// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {CROSSCHAIN_BRIDGE} from "@precompiles/ICrosschainBridge.sol";
import {RouteSpec} from "../../script/routes/BaseRoute.sol";
import {Route} from "../../script/routes/Routes.sol";
import {DeployAll} from "../../script/DeployAll.s.sol";
import {BridgeableERC20} from "../../src/synthetic/BridgeableERC20.sol";
import {ERC20Router} from "../../src/ERC20Router.sol";
import {USDT} from "../../src/canonical/USDT.sol";
import {MockERC7786Bridge} from "../mocks/MockERC7786Bridge.sol";

contract DeployHarness is DeployAll {
    function exposedRequireDeclaredChain() external view {
        _requireDeclaredChain(vm.envUint("REMOTE_CHAIN_IDS", ","));
    }

    function exposedDeployRoute(address factory, string memory salt, RouteSpec memory spec)
        external
        returns (address, address)
    {
        return _deployRoute(factory, salt, spec);
    }

    function exposedBridgeAddress(address factory, string memory salt, RouteSpec memory spec)
        external
        view
        returns (address)
    {
        return _bridgeAddress(factory, salt, spec);
    }

    /// @dev The harness is the deployer. Under a real run `vm.startBroadcast` puts the deployer key
    ///      behind the calls. There is no broadcast in tests.
    function _deployer() internal view override returns (address) {
        return address(this);
    }

    /// @dev There is no Outbe node in tests.
    function _governanceAccount(uint32) internal pure override returns (address) {
        return address(uint160(0x1CA));
    }
}

/// @dev Every test here relies on the constant env values that `setUp` writes. That is
///      load-bearing. `vm.setEnv` writes the process environment. Forge runs test contracts
///      concurrently, and also the tests within a contract. Thus a test that sets its own env values
///      would race its siblings. The tests inject anything computed (a deployed mock's address)
///      with `vm.etch` at a fixed address instead of writing it into the environment.
///
///      Sepolia is the declared external chain on purpose: it proves a new network needs env only, no code change.
contract DeployGuardsTest is Test {
    uint256 internal constant EXTERNAL_CHAIN = 11_155_111; // Sepolia
    uint256 internal constant OUTBE_CHAIN = 54_322_345;
    uint256 internal constant UNDECLARED_CHAIN = 97; // BSC testnet - no longer privileged by a hardcoded chain id
    uint256 internal constant LOCAL_CHAIN = 31_337;

    address internal constant HUB = 0x0000000000000000000000000000000000B41D6E;
    /// @dev Stands in for a canonical token that already exists on chain - see the adoption test.
    address internal constant ADOPTED_USDT = address(uint160(0xADD7ED));
    string internal constant SALT = "TEST_V1";
    address internal constant GOVERNANCE_ICA = address(uint160(0x1CA));

    DeployHarness internal deploy;
    Create3Factory internal factory;

    function setUp() public {
        vm.setEnv("EXTERNAL_CHAIN_ID", "11155111");
        vm.setEnv("OUTBE_CHAIN_ID", "54322345");
        vm.setEnv("DEPLOYER_PK", "0xA11CE");
        vm.setEnv("BRIDGE_ADDRESS", "0x0000000000000000000000000000000000B41D6E");
        vm.setEnv("REMOTE_CHAIN_IDS", "11155111,54322345");

        // The hub only needs code for `_requireCode`. Deploying a mock and writing its address into
        // the environment would put a computed value into shared state. The note above forbids
        // exactly that.
        vm.setEnv("ADOPTED_USDT_TOKEN", "0x0000000000000000000000000000000000ADD7ED");

        vm.etch(HUB, address(new MockERC7786Bridge(EXTERNAL_CHAIN)).code);
        vm.etch(ADOPTED_USDT, address(new USDT()).code);

        deploy = new DeployHarness();
        factory = new Create3Factory();
    }

    // === Declared-chain guard ===
    // A wrong `--rpc-url` must not deploy anything. Without this guard, an unrecognised chain
    // counts as "not Outbe", i.e. as the external end of every route. Then a full set of contracts
    // lands on it, including the mintable USDT mock.

    function test_DeclaredChainGuard_AllowsExternalChain() public {
        vm.chainId(EXTERNAL_CHAIN);

        deploy.exposedRequireDeclaredChain();
    }

    function test_DeclaredChainGuard_AllowsOutbe() public {
        vm.chainId(OUTBE_CHAIN);

        deploy.exposedRequireDeclaredChain();
    }

    function test_DeclaredChainGuard_RevertsOnUndeclaredChain() public {
        vm.chainId(UNDECLARED_CHAIN);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, UNDECLARED_CHAIN));
        deploy.exposedRequireDeclaredChain();
    }

    function test_DeclaredChainGuard_RevertsOnMainnet() public {
        vm.chainId(1);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, uint256(1)));
        deploy.exposedRequireDeclaredChain();
    }

    /// @dev The guard has to bite through the deploy entrypoint, not only in isolation. That is
    ///      where a wrong `--rpc-url` actually arrives.
    function test_DeployRoute_RevertsOnUndeclaredChain() public {
        vm.chainId(UNDECLARED_CHAIN);
        // Resolved before `expectRevert`: as a call argument it would run first and consume the expectation.
        Route memory usdt = deploy.routeByLabel("USDT");
        Route memory wcoen = deploy.routeByLabel("WCOEN");

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, UNDECLARED_CHAIN));
        deploy.deployRoute(address(factory), SALT, usdt);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, UNDECLARED_CHAIN));
        deploy.deployRoute(address(factory), SALT, wcoen);
    }

    // === Deterministic addresses ===

    /// @dev The headline invariant: the same four addresses come out on the external chain and on
    ///      Outbe. This holds even though each side deploys different contracts, with different
    ///      constructor arguments and a different bridge mode.
    ///      The bytecode assertion keeps the test from passing vacuously.
    function test_Addresses_AreIdenticalInBothRoles() public {
        uint256 snapshot = vm.snapshotState();

        vm.chainId(EXTERNAL_CHAIN);
        (address extUsdt, address extUsdtBridge) =
            deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        (address extWcoen, address extWcoenBridge) =
            deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("WCOEN"));
        bytes memory extUsdtCode = extUsdt.code;
        uint8 extWcoenDecimals = BridgeableERC20(extWcoen).decimals();
        assertEq(uint8(ERC20Router(extUsdtBridge).mode()), uint8(ERC20Router.TokenBridgeMode.LockUnlock));

        vm.revertToState(snapshot);

        vm.chainId(OUTBE_CHAIN);
        (address outUsdt, address outUsdtBridge) =
            deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        (address outWcoen, address outWcoenBridge) =
            deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("WCOEN"));
        assertEq(uint8(ERC20Router(outUsdtBridge).mode()), uint8(ERC20Router.TokenBridgeMode.BurnMint));

        assertEq(extUsdt, outUsdt, "USDT token address differs between chains");
        assertEq(extUsdtBridge, outUsdtBridge, "USDT bridge address differs between chains");
        assertEq(extWcoen, outWcoen, "WCOEN token address differs between chains");
        assertEq(extWcoenBridge, outWcoenBridge, "WCOEN bridge address differs between chains");
        assertEq(extWcoenDecimals, 18, "external WCOEN decimals differ");
        assertEq(BridgeableERC20(outWcoen).decimals(), 18, "Outbe WCOEN decimals differ");

        assertTrue(keccak256(extUsdtCode) != keccak256(outUsdt.code), "same bytecode: the test proves nothing");
    }

    function test_Routes_AreDistinct() public {
        vm.chainId(EXTERNAL_CHAIN);
        (address usdt, address usdtBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        (address wcoen, address wcoenBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("WCOEN"));

        assertTrue(usdt != usdtBridge && usdt != wcoen && usdt != wcoenBridge, "USDT address collides");
        assertTrue(usdtBridge != wcoen && usdtBridge != wcoenBridge, "USDT bridge address collides");
        assertTrue(wcoen != wcoenBridge, "WCOEN address collides");
    }

    function test_Salt_ChangesAddresses() public {
        vm.chainId(EXTERNAL_CHAIN);

        address a = deploy.exposedBridgeAddress(address(factory), "SALT_A", deploy.routeByLabel("USDT").spec);
        address b = deploy.exposedBridgeAddress(address(factory), "SALT_B", deploy.routeByLabel("USDT").spec);

        assertTrue(a != b, "salt does not change the address");
    }

    /// @dev On a real network the canonical USDT already exists at the issuer's address. The script
    ///      must adopt it instead of deploying a mock next to it, and the bridge address must not move
    ///      because of that. The test gets the spec by value. Thus the test can point the spec at a
    ///      fixed env var rather than write a computed address into the shared environment.
    function test_CanonicalToken_AdoptsConfiguredAddress() public {
        vm.chainId(EXTERNAL_CHAIN);

        RouteSpec memory spec = deploy.routeByLabel("USDT").spec;
        address predictedBridge = deploy.exposedBridgeAddress(address(factory), SALT, spec);
        spec.canonicalTokenEnv = "ADOPTED_USDT_TOKEN";

        (address token, address tokenBridge) = deploy.exposedDeployRoute(address(factory), SALT, spec);

        assertEq(token, ADOPTED_USDT, "did not adopt the configured canonical token");
        assertEq(tokenBridge, predictedBridge, "bridge address moved because of the adopted token");
        assertEq(address(ERC20Router(tokenBridge).token()), ADOPTED_USDT, "bridge points at the wrong token");
    }

    function test_Synthetic_IsWiredToBridge() public {
        vm.chainId(OUTBE_CHAIN);
        (address usdt, address usdtBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));

        assertEq(BridgeableERC20(usdt).tokenBridge(), usdtBridge, "synthetic not wired to its bridge");
    }

    /// @dev Governance owns the bridge: the CrosschainBridge precompile on Outbe, its Interchain Account elsewhere.
    ///      The peer on the other chain is the same CREATE3 address, and the local chain is skipped.
    function test_Bridge_HasGovernanceOwnerAndPeers() public {
        vm.chainId(OUTBE_CHAIN);
        (, address outbeBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        assertEq(ERC20Router(outbeBridge).owner(), CROSSCHAIN_BRIDGE);
        assertEq(
            ERC20Router(outbeBridge).remoteRouter(uint32(EXTERNAL_CHAIN)),
            InteroperableAddress.formatEvmV1(EXTERNAL_CHAIN, outbeBridge)
        );
        assertEq(ERC20Router(outbeBridge).remoteRouter(uint32(OUTBE_CHAIN)).length, 0);

        vm.chainId(EXTERNAL_CHAIN);
        (, address extBridge) = deploy.deployRoute(address(factory), "TEST_V2", deploy.routeByLabel("USDT"));
        assertEq(ERC20Router(extBridge).owner(), GOVERNANCE_ICA);
    }

    /// @dev Create3Factory reverts on a re-used salt, so a re-run is only safe because of the code-existence guards.
    function test_Rerun_IsNoop() public {
        vm.chainId(EXTERNAL_CHAIN);
        (address usdt, address usdtBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        (address usdtAgain, address usdtBridgeAgain) =
            deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));

        assertEq(usdt, usdtAgain);
        assertEq(usdtBridge, usdtBridgeAgain);
    }

    function test_Rerun_RevertsWhenTheBridgeHasAnotherOwner() public {
        vm.chainId(EXTERNAL_CHAIN);
        (, address usdtBridge) = deploy.deployRoute(address(factory), SALT, deploy.routeByLabel("USDT"));
        vm.prank(GOVERNANCE_ICA);
        ERC20Router(usdtBridge).transferOwnership(address(0xBEEF));

        Route memory usdt = deploy.routeByLabel("USDT");
        vm.expectRevert(abi.encodeWithSelector(DeployScript.LinkMismatch.selector, usdtBridge, "owner"));
        deploy.deployRoute(address(factory), SALT, usdt);
    }
}
