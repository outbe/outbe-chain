// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {ERC20Router} from "../../src/ERC20Router.sol";
import {USDT} from "../../src/canonical/USDT.sol";
import {BridgeableERC20Stable} from "../../src/synthetic/BridgeableERC20Stable.sol";
import {WCOEN as NativeWCOEN} from "../../src/canonical/WCOEN.sol";
import {BridgeableERC20} from "../../src/synthetic/BridgeableERC20.sol";
import {SyntheticWCOEN} from "../../src/synthetic/SyntheticWCOEN.sol";
import {DEAD_ADDRESS} from "@shared/BurnAddress.sol";
import {MockERC7786Bridge} from "../mocks/MockERC7786Bridge.sol";
import {MockStablecoin} from "../mocks/MockStablecoin.sol";
import {TokenBridgeProxy} from "../utils/TokenBridgeProxy.sol";

/// @dev Burns 1% of every transfer between two holders.
contract FeeOnTransferToken is ERC20("Fee", "FEE") {
    function decimals() public pure override returns (uint8) {
        return 6;
    }

    function mint(address to, uint256 amount) external {
        _mint(to, amount);
    }

    function _update(address from, address to, uint256 value) internal override {
        if (from == address(0) || to == address(0)) return super._update(from, to, value);
        uint256 fee = value / 100;
        super._update(from, address(0), fee);
        super._update(from, to, value - fee);
    }
}

contract ERC20RouterTest is Test {
    ERC20Router.TokenBridgeMode internal constant LOCK = ERC20Router.TokenBridgeMode.LockUnlock;
    ERC20Router.TokenBridgeMode internal constant BURN = ERC20Router.TokenBridgeMode.BurnMint;

    uint32 internal constant BNB = 97;
    uint32 internal constant OUTBE = 54322345;

    address internal sourceAddr = makeAddr("sourceAddr");
    address internal targetAddr = makeAddr("targetAddr");
    address internal intruder = makeAddr("intruder");

    MockERC7786Bridge internal bnbGateway;
    MockERC7786Bridge internal outbeGateway;

    USDT internal usdt;
    BridgeableERC20Stable internal usdt0;
    ERC20Router internal bnbUsdtBridge;
    ERC20Router internal outbeUsdt0Bridge;

    NativeWCOEN internal outbeWcoen;
    SyntheticWCOEN internal bnbWcoen;
    ERC20Router internal outbeWcoenBridge;
    ERC20Router internal bnbWcoenBridge;

    MockStablecoin internal stable;
    ERC20Router internal bnbStableBridge;
    ERC20Router internal outbeStableBridge;

    function setUp() public {
        bnbGateway = new MockERC7786Bridge(BNB);
        outbeGateway = new MockERC7786Bridge(OUTBE);
        bnbGateway.setRemoteBridge(OUTBE, outbeGateway);
        outbeGateway.setRemoteBridge(BNB, bnbGateway);

        _setUpUsdtRoute();
        _setUpWcoenRoute();
        _setUpStablecoinRoute();
    }

    function test_USDT_BNBToOutbe_LockAndMint() public {
        uint256 amount = 100e6;
        usdt.mint(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        usdt.approve(address(bnbUsdtBridge), amount);
        bnbUsdtBridge.send(OUTBE, targetAddr, amount);
        vm.stopPrank();

        assertEq(usdt.balanceOf(sourceAddr), 0);
        assertEq(usdt.balanceOf(address(bnbUsdtBridge)), amount);
        assertEq(usdt0.balanceOf(targetAddr), amount);
    }

    function test_USDT_OutbeToBNB_BurnAndUnlock() public {
        uint256 amount = 100e6;
        usdt.mint(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        usdt.approve(address(bnbUsdtBridge), amount);
        bnbUsdtBridge.send(OUTBE, targetAddr, amount);
        vm.stopPrank();

        assertEq(usdt.balanceOf(address(bnbUsdtBridge)), 100e6);

        vm.prank(targetAddr);
        outbeUsdt0Bridge.send(BNB, sourceAddr, 40e6);

        assertEq(usdt0.balanceOf(targetAddr), 60e6);
        assertEq(usdt.balanceOf(sourceAddr), 40e6);
        assertEq(usdt.balanceOf(address(bnbUsdtBridge)), 60e6);
    }

    function test_WCOEN_OutbeToBNB_LockAndMint() public {
        uint256 amount = 2e6;
        vm.deal(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        outbeWcoen.deposit{value: amount}();
        outbeWcoen.approve(address(outbeWcoenBridge), amount);
        outbeWcoenBridge.send(BNB, targetAddr, amount);
        vm.stopPrank();

        assertEq(outbeWcoen.balanceOf(sourceAddr), 0);
        assertEq(outbeWcoen.balanceOf(address(outbeWcoenBridge)), amount);
        assertEq(bnbWcoen.balanceOf(targetAddr), amount);
    }

    function test_WCOEN_BNBToOutbe_BurnAndUnlock() public {
        uint256 amount = 2e6;
        vm.deal(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        outbeWcoen.deposit{value: amount}();
        outbeWcoen.approve(address(outbeWcoenBridge), amount);
        outbeWcoenBridge.send(BNB, targetAddr, amount);
        vm.stopPrank();

        vm.prank(targetAddr);
        bnbWcoenBridge.send(OUTBE, sourceAddr, 1e6);

        assertEq(bnbWcoen.balanceOf(targetAddr), 1e6);
        assertEq(outbeWcoen.balanceOf(sourceAddr), 1e6);
        assertEq(outbeWcoen.balanceOf(address(outbeWcoenBridge)), 1e6);
    }

    function test_WCOEN_BurnDead_SendsTheBackingToDeadOnOutbe() public {
        uint256 amount = 4e6;
        vm.deal(sourceAddr, amount);
        vm.startPrank(sourceAddr);
        outbeWcoen.deposit{value: amount}();
        outbeWcoen.approve(address(outbeWcoenBridge), amount);
        outbeWcoenBridge.send(BNB, targetAddr, amount);
        vm.stopPrank();
        vm.prank(targetAddr);
        bnbWcoen.transfer(DEAD_ADDRESS, amount);
        uint256 deadNative = DEAD_ADDRESS.balance;

        vm.deal(intruder, 1);
        vm.expectEmit(address(bnbWcoen));
        emit IERC20.Transfer(DEAD_ADDRESS, address(0), amount);
        vm.expectEmit(address(outbeWcoen));
        emit IERC20.Transfer(address(outbeWcoenBridge), DEAD_ADDRESS, amount);
        vm.expectEmit(address(outbeWcoen));
        emit IERC20.Transfer(DEAD_ADDRESS, address(0), amount);
        vm.prank(intruder);
        bnbWcoen.burnDead{value: 1}();

        assertEq(bnbWcoen.balanceOf(DEAD_ADDRESS), 0);
        assertEq(bnbWcoen.totalSupply(), 0);
        assertEq(address(bnbGateway).balance, 1);
        // The transport sends the extra fee to the returnAddress attribute: the caller of burnDead.
        assertEq(
            bnbGateway.lastFirstAttribute(),
            abi.encodeWithSelector(bytes4(keccak256("returnAddress(address)")), intruder)
        );
        assertEq(outbeWcoen.balanceOf(address(outbeWcoenBridge)), 0);
        assertEq(outbeWcoen.balanceOf(DEAD_ADDRESS), 0);
        assertEq(outbeWcoen.totalSupply(), 0);
        assertEq(DEAD_ADDRESS.balance, deadNative + amount);
    }

    function test_RevertWhen_BurnDeadHasNothing() public {
        vm.expectRevert(SyntheticWCOEN.NothingToBurn.selector);
        bnbWcoen.burnDead();
    }

    function test_RevertWhen_SendBurnedFromNonToken() public {
        vm.prank(intruder);
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.UnauthorizedToken.selector, intruder));
        bnbWcoenBridge.sendBurned(OUTBE, 1, intruder);
    }

    function test_Quote_DelegatesToBridge() public {
        outbeGateway.setFeeQuote(123);
        vm.prank(targetAddr);
        assertEq(outbeUsdt0Bridge.quoteSend(BNB, sourceAddr, 1, "", 0), 123);
    }

    function test_RevertWhen_SendToZeroRecipient() public {
        usdt.mint(sourceAddr, 1);

        vm.startPrank(sourceAddr);
        usdt.approve(address(bnbUsdtBridge), 1);
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.InvalidRecipient.selector, address(0)));
        bnbUsdtBridge.send(OUTBE, address(0), 1);
        vm.stopPrank();

        assertEq(usdt.balanceOf(sourceAddr), 1);
        assertEq(usdt.balanceOf(address(bnbUsdtBridge)), 0);
    }

    function test_RevertWhen_ReceiveFromNonBridge() public {
        vm.prank(intruder);
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.UnauthorizedBridge.selector, intruder));
        outbeUsdt0Bridge.receiveMessage(bytes32(0), _interop(BNB, address(bnbUsdtBridge)), "");
    }

    function test_RevertWhen_ReceiveFromWrongRemoteBridge() public {
        bytes memory wrongSender = _interop(BNB, intruder);

        vm.prank(address(outbeGateway));
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.UnauthorizedRemoteRouter.selector, wrongSender));
        outbeUsdt0Bridge.receiveMessage(bytes32(0), wrongSender, "");
    }

    function test_FeeOnTransferLock_CreditsReceivedAmount() public {
        FeeOnTransferToken feeToken = new FeeOnTransferToken();
        ERC20Router feeBridge = _bridge(address(feeToken), bnbGateway, LOCK, OUTBE, _nextAddress(4));
        BridgeableERC20 feeSynthetic = new BridgeableERC20("Fee", "FEE", 6, _nextAddress(2));
        _bridge(address(feeSynthetic), outbeGateway, BURN, BNB, address(feeBridge));
        feeToken.mint(sourceAddr, 100e6);

        vm.startPrank(sourceAddr);
        feeToken.approve(address(feeBridge), 100e6);
        feeBridge.send(OUTBE, targetAddr, 100e6);
        vm.stopPrank();

        assertEq(feeToken.balanceOf(address(feeBridge)), 99e6);
        assertEq(feeSynthetic.balanceOf(targetAddr), 99e6);
    }

    /// @dev A new call replaces the router: the old one is no longer trusted. An empty interop
    ///      disconnects the chain.
    function test_SetRemoteRouter_ReplacesAndClears() public {
        bytes memory oldRouter = _interop(BNB, address(bnbUsdtBridge));
        outbeUsdt0Bridge.setRemoteRouter(BNB, _interop(BNB, intruder));
        assertEq(outbeUsdt0Bridge.remoteRouter(BNB), _interop(BNB, intruder));

        vm.prank(address(outbeGateway));
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.UnauthorizedRemoteRouter.selector, oldRouter));
        outbeUsdt0Bridge.receiveMessage(bytes32(0), oldRouter, "");

        outbeUsdt0Bridge.setRemoteRouter(BNB, "");
        assertEq(outbeUsdt0Bridge.remoteRouter(BNB).length, 0);
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.RemoteRouterNotSet.selector, BNB));
        outbeUsdt0Bridge.quoteSend(BNB, targetAddr, 1, "", 0);
    }

    function test_RevertWhen_SetRemoteRouterChainMismatch() public {
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.RemoteRouterChainMismatch.selector, 1, 2));
        bnbUsdtBridge.setRemoteRouter(1, _interop(2, intruder));
    }

    function test_RevertWhen_SetRemoteRouterByNonOwner() public {
        vm.prank(intruder);
        vm.expectRevert(abi.encodeWithSelector(Ownable.OwnableUnauthorizedAccount.selector, intruder));
        bnbUsdtBridge.setRemoteRouter(1, _interop(1, intruder));
    }

    function test_RevertWhen_LockSideHasNoAllowance() public {
        usdt.mint(sourceAddr, 1);

        vm.prank(sourceAddr);
        vm.expectRevert();
        bnbUsdtBridge.send(OUTBE, targetAddr, 1);
    }

    function test_Stablecoin_BNBToOutbe_LockAndMint() public {
        uint256 amount = 100e6;
        usdt.mint(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        usdt.approve(address(bnbStableBridge), amount);
        bnbStableBridge.send(OUTBE, targetAddr, amount);
        vm.stopPrank();

        assertEq(usdt.balanceOf(address(bnbStableBridge)), amount, "locked on the canonical side");
        assertEq(stable.balanceOf(targetAddr), amount, "minted on the issuer side");
    }

    function test_Stablecoin_OutbeToBNB_BurnAndUnlock() public {
        uint256 amount = 100e6;
        usdt.mint(address(bnbStableBridge), amount);
        stable.grantIssuer(address(this));
        stable.mint(sourceAddr, amount);

        vm.startPrank(sourceAddr);
        stable.approve(address(outbeStableBridge), amount);
        outbeStableBridge.send(BNB, targetAddr, amount);
        vm.stopPrank();

        assertEq(stable.balanceOf(sourceAddr), 0, "burned on the issuer side");
        assertEq(stable.totalSupply(), 0, "supply follows the burn");
        assertEq(usdt.balanceOf(targetAddr), amount, "unlocked on the canonical side");
    }

    /// @dev `burnFrom` spends an allowance, so an unapproved sender must not get as far as the
    ///      message: the tokens would be minted on the far side against nothing burned here.
    function test_RevertWhen_IssuerBurnHasNoAllowance() public {
        stable.grantIssuer(address(this));
        stable.mint(sourceAddr, 1);

        vm.prank(sourceAddr);
        vm.expectRevert();
        outbeStableBridge.send(BNB, targetAddr, 1);

        assertEq(stable.balanceOf(sourceAddr), 1, "nothing burned");
    }

    function test_RevertWhen_BridgeLacksIssuerRole() public {
        stable.revokeIssuer(address(outbeStableBridge));
        uint8 decimals = outbeStableBridge.tokenDecimals();

        vm.prank(address(outbeGateway));
        vm.expectRevert(abi.encodeWithSelector(MockStablecoin.NotIssuer.selector, address(outbeStableBridge)));
        outbeStableBridge.receiveMessage(
            bytes32(0),
            _interop(BNB, address(bnbStableBridge)),
            abi.encode(abi.encodePacked(sourceAddr), targetAddr, uint256(1), decimals, bytes(""))
        );
    }

    function test_RevertWhen_SourceTokenHasOtherDecimals() public {
        uint8 local = outbeStableBridge.tokenDecimals();

        vm.prank(address(outbeGateway));
        vm.expectRevert(abi.encodeWithSelector(ERC20Router.DecimalsMismatch.selector, local + 12, local));
        outbeStableBridge.receiveMessage(
            bytes32(0),
            _interop(BNB, address(bnbStableBridge)),
            abi.encode(abi.encodePacked(sourceAddr), targetAddr, uint256(1), local + 12, bytes(""))
        );
    }

    function _setUpStablecoinRoute() internal {
        stable = new MockStablecoin("USD Tether", "USDT", address(this));

        bnbStableBridge = _bridge(address(usdt), bnbGateway, LOCK, OUTBE, _nextAddress(3));
        outbeStableBridge = _bridge(
            address(stable), outbeGateway, ERC20Router.TokenBridgeMode.IssuerBurnMint, BNB, address(bnbStableBridge)
        );

        // The issuer side is authorized by role, not by a token->bridge link.
        stable.grantIssuer(address(outbeStableBridge));
    }

    function _setUpUsdtRoute() internal {
        usdt = new USDT();
        bnbUsdtBridge = _bridge(address(usdt), bnbGateway, LOCK, OUTBE, _nextAddress(4));
        usdt0 = new BridgeableERC20Stable("USDT0", "USDT0", 6, 840, _nextAddress(2));
        outbeUsdt0Bridge = _bridge(address(usdt0), outbeGateway, BURN, BNB, address(bnbUsdtBridge));
    }

    function _setUpWcoenRoute() internal {
        outbeWcoen = new NativeWCOEN();
        outbeWcoenBridge = _bridge(address(outbeWcoen), outbeGateway, LOCK, BNB, _nextAddress(4));
        bnbWcoen = new SyntheticWCOEN(_nextAddress(2), OUTBE);
        bnbWcoenBridge = _bridge(address(bnbWcoen), bnbGateway, BURN, OUTBE, address(outbeWcoenBridge));
    }

    /// @dev The address of the contract this test deploys after `skip` other deployments.
    function _nextAddress(uint256 skip) internal view returns (address) {
        return vm.computeCreateAddress(address(this), vm.getNonce(address(this)) + skip);
    }

    /// @dev A router owned by this test, with one remote router.
    function _bridge(
        address token,
        MockERC7786Bridge gateway,
        ERC20Router.TokenBridgeMode mode,
        uint32 peerDomain,
        address peer
    ) internal returns (ERC20Router) {
        ERC20Router.RemoteRouter[] memory peers = new ERC20Router.RemoteRouter[](1);
        peers[0] = TokenBridgeProxy.remote(peerDomain, peer);
        return TokenBridgeProxy.deploy(token, address(gateway), mode, address(this), peers);
    }

    function _interop(uint256 chainId, address addr) internal pure returns (bytes memory) {
        return InteroperableAddress.formatEvmV1(chainId, addr);
    }
}
