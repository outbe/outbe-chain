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
    function exposedRequireDeclaredChain(uint256[] memory remoteChainIds) external view {
        _requireDeclaredChain(remoteChainIds);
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

    function outbeChainId() public pure override returns (uint32) {
        return 54_322_345;
    }
}

/// @dev The tests build the config instead of writing the environment: `vm.setEnv` writes the
///      process environment, and Forge runs test contracts concurrently. Anything computed (a
///      deployed mock's address) sits at a fixed address through `vm.etch`.
///
///      Sepolia is the declared external chain on purpose: it proves a new network needs config only, no code change.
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
        // The hub only needs code for `_requireCode`.
        vm.etch(HUB, address(new MockERC7786Bridge(EXTERNAL_CHAIN)).code);
        vm.etch(ADOPTED_USDT, address(new USDT()).code);

        deploy = new DeployHarness();
        factory = new Create3Factory();
    }

    function _remotes() internal pure returns (uint256[] memory remotes) {
        remotes = new uint256[](2);
        remotes[0] = EXTERNAL_CHAIN;
        remotes[1] = OUTBE_CHAIN;
    }

    /// @dev What `config` reads on the current chain, with governance as the owner.
    function _config() internal returns (DeployAll.Config memory c) {
        c.owner = deploy.governanceOwner();
        c.hub = HUB;
        c.remoteChainIds = _remotes();
        c.mintRecipient = address(deploy);
        c.mintAmount = 1_000_000_000e6;
    }

    function _deploy(string memory salt, string memory label) internal returns (address, address) {
        return
            deploy.deployRoute(
                address(factory), salt, address(deploy), deploy.routeByLabel(label), address(0), _config()
            );
    }

    // === Declared-chain guard ===
    // A wrong `--rpc-url` must not deploy anything. Without this guard, an unrecognised chain
    // counts as "not Outbe", i.e. as the external end of every route. Then a full set of contracts
    // lands on it, including the mintable USDT mock. `config` runs it before anything else.

    function test_DeclaredChainGuard_AllowsExternalChain() public {
        vm.chainId(EXTERNAL_CHAIN);

        deploy.exposedRequireDeclaredChain(_remotes());
    }

    function test_DeclaredChainGuard_AllowsOutbe() public {
        vm.chainId(OUTBE_CHAIN);

        deploy.exposedRequireDeclaredChain(_remotes());
    }

    function test_DeclaredChainGuard_RevertsOnUndeclaredChain() public {
        vm.chainId(UNDECLARED_CHAIN);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, UNDECLARED_CHAIN));
        deploy.exposedRequireDeclaredChain(_remotes());
    }

    function test_DeclaredChainGuard_RevertsOnMainnet() public {
        vm.chainId(1);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.UndeclaredChain.selector, uint256(1)));
        deploy.exposedRequireDeclaredChain(_remotes());
    }

    // === Deterministic addresses ===

    /// @dev The headline invariant: the same four addresses come out on the external chain and on
    ///      Outbe. This holds even though each side deploys different contracts, with different
    ///      constructor arguments and a different bridge mode.
    ///      The bytecode assertion keeps the test from passing vacuously.
    function test_Addresses_AreIdenticalInBothRoles() public {
        uint256 snapshot = vm.snapshotState();

        vm.chainId(EXTERNAL_CHAIN);
        (address extUsdt, address extUsdtBridge) = _deploy(SALT, "USDT");
        (address extWcoen, address extWcoenBridge) = _deploy(SALT, "WCOEN");
        bytes memory extUsdtCode = extUsdt.code;
        uint8 extWcoenDecimals = BridgeableERC20(extWcoen).decimals();
        assertEq(uint8(ERC20Router(extUsdtBridge).mode()), uint8(ERC20Router.TokenBridgeMode.LockUnlock));

        vm.revertToState(snapshot);

        vm.chainId(OUTBE_CHAIN);
        (address outUsdt, address outUsdtBridge) = _deploy(SALT, "USDT");
        (address outWcoen, address outWcoenBridge) = _deploy(SALT, "WCOEN");
        assertEq(uint8(ERC20Router(outUsdtBridge).mode()), uint8(ERC20Router.TokenBridgeMode.BurnMint));

        assertEq(extUsdt, outUsdt, "USDT token address differs between chains");
        assertEq(extUsdtBridge, outUsdtBridge, "USDT bridge address differs between chains");
        assertEq(extWcoen, outWcoen, "WCOEN token address differs between chains");
        assertEq(extWcoenBridge, outWcoenBridge, "WCOEN bridge address differs between chains");
        assertEq(extWcoenDecimals, 18, "external WCOEN decimals differ");
        assertEq(BridgeableERC20(outWcoen).decimals(), 18, "Outbe WCOEN decimals differ");

        assertTrue(keccak256(extUsdtCode) != keccak256(outUsdt.code), "same bytecode: the test proves nothing");
    }

    /// @dev PredictAddresses prints what the deploy prints, an adopted token included.
    function test_Predict_MatchesTheDeploy() public {
        vm.chainId(EXTERNAL_CHAIN);
        Route memory usdt = deploy.routeByLabel("USDT");
        Route memory wcoen = deploy.routeByLabel("WCOEN");
        (address predictedUsdt, address predictedUsdtBridge) =
            deploy.routeAddresses(address(factory), SALT, address(deploy), usdt.spec, ADOPTED_USDT);
        (address predictedWcoen, address predictedWcoenBridge) =
            deploy.routeAddresses(address(factory), SALT, address(deploy), wcoen.spec, address(0));

        (address usdtToken, address usdtBridge) =
            deploy.deployRoute(address(factory), SALT, address(deploy), usdt, ADOPTED_USDT, _config());
        (address wcoenToken, address wcoenBridge) = _deploy(SALT, "WCOEN");

        assertEq(predictedUsdt, usdtToken, "USDT");
        assertEq(predictedUsdtBridge, usdtBridge, "USDT bridge");
        assertEq(predictedWcoen, wcoenToken, "WCOEN");
        assertEq(predictedWcoenBridge, wcoenBridge, "WCOEN bridge");
    }

    function test_Routes_AreDistinct() public {
        vm.chainId(EXTERNAL_CHAIN);
        (address usdt, address usdtBridge) = _deploy(SALT, "USDT");
        (address wcoen, address wcoenBridge) = _deploy(SALT, "WCOEN");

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
    ///      because of that.
    function test_CanonicalToken_AdoptsConfiguredAddress() public {
        vm.chainId(EXTERNAL_CHAIN);

        Route memory usdt = deploy.routeByLabel("USDT");
        address predictedBridge = deploy.exposedBridgeAddress(address(factory), SALT, usdt.spec);

        (address token, address tokenBridge) =
            deploy.deployRoute(address(factory), SALT, address(deploy), usdt, ADOPTED_USDT, _config());

        assertEq(token, ADOPTED_USDT, "did not adopt the configured canonical token");
        assertEq(tokenBridge, predictedBridge, "bridge address moved because of the adopted token");
        assertEq(address(ERC20Router(tokenBridge).token()), ADOPTED_USDT, "bridge points at the wrong token");
    }

    function test_Synthetic_IsWiredToBridge() public {
        vm.chainId(OUTBE_CHAIN);
        (address usdt, address usdtBridge) = _deploy(SALT, "USDT");

        assertEq(BridgeableERC20(usdt).tokenBridge(), usdtBridge, "synthetic not wired to its bridge");
    }

    /// @dev Governance owns the bridge: the CrosschainBridge precompile on Outbe, its Interchain Account elsewhere.
    ///      The peer on the other chain is the same CREATE3 address, and the local chain is skipped.
    function test_Bridge_HasGovernanceOwnerAndPeers() public {
        vm.chainId(OUTBE_CHAIN);
        (, address outbeBridge) = _deploy(SALT, "USDT");
        assertEq(ERC20Router(outbeBridge).owner(), CROSSCHAIN_BRIDGE);
        assertEq(
            ERC20Router(outbeBridge).remoteRouter(uint32(EXTERNAL_CHAIN)),
            InteroperableAddress.formatEvmV1(EXTERNAL_CHAIN, outbeBridge)
        );
        assertEq(ERC20Router(outbeBridge).remoteRouter(uint32(OUTBE_CHAIN)).length, 0);

        vm.chainId(EXTERNAL_CHAIN);
        (, address extBridge) = _deploy("TEST_V2", "USDT");
        assertEq(ERC20Router(extBridge).owner(), GOVERNANCE_ICA);
    }

    /// @dev Create3Factory reverts on a re-used salt, so a re-run is only safe because of the code-existence guards.
    function test_Rerun_IsNoop() public {
        vm.chainId(EXTERNAL_CHAIN);
        (address usdt, address usdtBridge) = _deploy(SALT, "USDT");
        (address usdtAgain, address usdtBridgeAgain) = _deploy(SALT, "USDT");

        assertEq(usdt, usdtAgain);
        assertEq(usdtBridge, usdtBridgeAgain);
    }

    function test_Rerun_RevertsWhenTheBridgeHasAnotherOwner() public {
        vm.chainId(EXTERNAL_CHAIN);
        (, address usdtBridge) = _deploy(SALT, "USDT");
        vm.prank(GOVERNANCE_ICA);
        ERC20Router(usdtBridge).transferOwnership(address(0xBEEF));

        Route memory usdt = deploy.routeByLabel("USDT");
        DeployAll.Config memory c = _config();
        vm.expectRevert(abi.encodeWithSelector(DeployScript.LinkMismatch.selector, usdtBridge, "owner"));
        deploy.deployRoute(address(factory), SALT, address(deploy), usdt, address(0), c);
    }
}
