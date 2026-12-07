// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {IntentRouter} from "../src/router/IntentRouter.sol";
import {BaseRouter} from "../src/router/BaseRouter.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {IIntentAuction, RESTART_LOW_COLLATERAL, RESTART_LOCK_FAILED} from "../src/interfaces/IIntentAuction.sol";
import {IOriginSettler, IGNORED_NOT_OPEN} from "../src/interfaces/IOriginSettler.sol";
import {ISolverEscrow} from "../src/interfaces/ISolverEscrow.sol";
import {DestinationSettler} from "../src/router/destination/DestinationSettler.sol";
import {Vm} from "forge-std/Test.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {OnchainCrossChainOrder} from "../src/interfaces/OrderTypes.sol";
import {IDestinationSettler} from "../src/interfaces/IDestinationSettler.sol";
import {OrderData, OrderEncoder} from "../src/libs/OrderEncoder.sol";
import {RouterMessage} from "../src/libs/RouterMessage.sol";
import {TypeCasts} from "../src/libs/TypeCasts.sol";

import {BaseTest} from "./BaseTest.sol";
import {MockERC7786Bridge} from "./mocks/MockERC7786Bridge.sol";
import {MockTheCompact} from "./mocks/MockTheCompact.sol";
import {Proxies} from "./utils/Proxies.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

event Settle(bytes32[] orderIds, bytes[] ordersFillerData);

event Refund(bytes32[] orderIds);

/// @dev Test wrapper with a fixed local domain (domain == logical chain id for the simulation).
contract RouterWithDomain is IntentRouter {
    uint32 private immutable _FIXED_LOCAL_DOMAIN;

    constructor(
        address _bridge,
        uint32 fixedDomain,
        address _compact,
        bytes12 _lockTag,
        address _escrow,
        address _auction
    ) IntentRouter(_bridge, _compact, _lockTag, _escrow, _auction) {
        _FIXED_LOCAL_DOMAIN = fixedDomain;
    }

    function _localDomain() internal view override returns (uint32) {
        return _FIXED_LOCAL_DOMAIN;
    }
}

/// @title RouterE2E
/// @notice End-to-end tests for the composition {IntentRouter} using a loopback ERC-7786 bridge mock.
contract RouterE2E is BaseTest {
    using TypeCasts for address;

    MockERC7786Bridge internal originBridge;
    MockERC7786Bridge internal destBridge;

    MockTheCompact internal mockCompact;
    MockTheCompact internal destCompact;
    SolverEscrow internal destEscrow;

    RouterWithDomain internal originRouter;
    RouterWithDomain internal destinationRouter;

    IntentAuction internal auction;

    address internal owner = address(this);
    bytes32 constant SALT = bytes32(uint256(42));

    function setUp() public virtual override {
        super.setUp();

        // Each bridge represents one chain (localChainId == domain) and routes to the other.
        originBridge = new MockERC7786Bridge(origin);
        destBridge = new MockERC7786Bridge(destination);
        originBridge.setRemoteBridge(destination, destBridge);
        destBridge.setRemoteBridge(origin, originBridge);

        mockCompact = new MockTheCompact();
        destCompact = new MockTheCompact();

        // The auction takes the destination IntentRouter proxy, the 8th creation from here: the
        // auction (2), then _deployRouterWithEscrow: allocator (2), escrow (2), router (2).
        address destinationRouterAddress = vm.computeCreateAddress(address(this), vm.getNonce(address(this)) + 7);
        auction = Proxies.auction(owner, destinationRouterAddress);

        (destinationRouter, destEscrow) = _deployRouterWithEscrow(destBridge, destination, destCompact, 1000);
        assertEq(address(destinationRouter), destinationRouterAddress);

        // Solvers deposit collateral on destination.
        uint256 collateralDeposit = 1000;
        address[3] memory solvers = [vegeta, kakaroto, karpincho];
        for (uint256 i = 0; i < solvers.length; i++) {
            vm.startPrank(solvers[i]);
            destCompact.setOperator(address(destEscrow), true);
            outputToken.approve(address(destEscrow), collateralDeposit);
            destEscrow.depositCollateral(address(outputToken), collateralDeposit);
            destEscrow.depositCollateral{value: collateralDeposit}(address(0), 0);
            vm.stopPrank();
        }

        originRouter = _router(
            new RouterWithDomain(
                address(originBridge), origin, address(mockCompact), bytes12(uint96(1)), address(0), address(auction)
            )
        );

        // Register the matching IntentRouter on each side
        // (ERC-7930 interop addresses, domain == chainId).
        originRouter.setRemoteRouter(destination, _interop(destination, address(destinationRouter)));
        destinationRouter.setRemoteRouter(origin, _interop(origin, address(originRouter)));

        balanceId[address(mockCompact)] = 4;
        balanceId[address(originRouter)] = 4;
        balanceId[address(destinationRouter)] = 5;
        users.push(address(mockCompact));
        users.push(address(destinationRouter));
    }

    receive() external payable {}

    // ========== Helpers ==========

    function _interop(uint256 chainId, address addr) internal pure returns (bytes memory) {
        return InteroperableAddress.formatEvmV1(chainId, addr);
    }

    function _prepareOrderData() internal view returns (OrderData memory) {
        return OrderData({
            sender: TypeCasts.addressToBytes32(kakaroto),
            recipient: TypeCasts.addressToBytes32(karpincho),
            inputToken: TypeCasts.addressToBytes32(address(inputToken)),
            outputToken: TypeCasts.addressToBytes32(address(outputToken)),
            amountIn: amount,
            amountOut: amount,
            senderNonce: 1,
            originDomain: origin,
            destinationDomain: destination,
            destinationSettler: address(destinationRouter).addressToBytes32(),
            fillDeadline: uint32(block.timestamp + 100),
            data: new bytes(0)
        });
    }

    function _doFullAuction(address solver, bytes32 orderId, uint256 outputAmount, bytes memory originData) internal {
        vm.prank(solver);
        auction.commitQuote(orderId, keccak256(abi.encode(orderId, solver, outputAmount, SALT)));
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        vm.prank(solver);
        auction.revealQuote(orderId, outputAmount, SALT, originData);
        vm.roll(vm.getBlockNumber() + auction.revealPeriod());
    }

    function _router(RouterWithDomain implementation) internal returns (RouterWithDomain) {
        return RouterWithDomain(
            Proxies.proxy(
                address(implementation),
                abi.encodeCall(IntentRouter.initialize, (owner, new IntentRouter.RemoteRouter[](0)))
            )
        );
    }

    function _deployRouterWithEscrow(MockERC7786Bridge bridge, uint32 fixedDomain, MockTheCompact compact, uint256 bps)
        internal
        returns (RouterWithDomain router, SolverEscrow esc)
    {
        SolverAllocator alloc = Proxies.solverAllocatorForNextEscrow(address(compact), address(this));
        bytes12 tag = alloc.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);

        // The escrow takes the IntentRouter proxy, which comes after the escrow (2) and the router
        // implementation (1).
        address routerAddress = vm.computeCreateAddress(address(this), vm.getNonce(address(this)) + 3);
        esc = Proxies.solverEscrow(address(compact), tag, bps, address(this), routerAddress);
        router = _router(
            new RouterWithDomain(address(bridge), fixedDomain, address(compact), tag, address(esc), address(auction))
        );
        assertEq(address(router), routerAddress);
        assertEq(alloc.arbiter(), address(esc));
    }

    function _openOrder() internal returns (bytes32 orderId, OnchainCrossChainOrder memory order) {
        OrderData memory orderData = _prepareOrderData();
        order = OnchainCrossChainOrder({
            fillDeadline: orderData.fillDeadline,
            orderDataType: OrderEncoder.orderDataType(),
            orderData: OrderEncoder.encode(orderData)
        });

        vm.startPrank(kakaroto);
        inputToken.approve(address(originRouter), amount);
        originRouter.open(order);
        vm.stopPrank();

        orderId = OrderEncoder.id(orderData);
    }

    // ========== Tests ==========

    function test_open_fill_settle() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();

        _doFullAuction(vegeta, orderId, amount, order.orderData);
        destinationRouter.claimOrder(orderId, order.orderData);

        vm.startPrank(vegeta);
        outputToken.approve(address(destinationRouter), amount);
        bytes memory fillerData = abi.encode(TypeCasts.addressToBytes32(vegeta));
        destinationRouter.fill(orderId, order.orderData, fillerData);
        assertEq(destinationRouter.destinationOrderStatus(orderId), destinationRouter.FILLED());

        bytes32[] memory orderIds = new bytes32[](1);
        orderIds[0] = orderId;
        bytes[] memory ordersFillerData = new bytes[](1);
        ordersFillerData[0] = fillerData;

        uint256[] memory beforeSettle = _balances(inputToken);

        vm.expectEmit(false, false, false, true, address(destinationRouter));
        emit Settle(orderIds, ordersFillerData);
        destinationRouter.settle(orderIds);
        vm.stopPrank();

        uint256[] memory afterSettle = _balances(inputToken);
        assertEq(afterSettle[balanceId[vegeta]], beforeSettle[balanceId[vegeta]] + amount, "solver paid on origin");
        assertEq(
            afterSettle[balanceId[address(originRouter)]],
            beforeSettle[balanceId[address(originRouter)]] - amount,
            "origin lock released"
        );
        assertEq(originRouter.orderStatus(orderId), originRouter.SETTLED(), "order settled on origin");
    }

    /// @dev The claim takes custody of the winner's collateral, so it needs a live operator grant.
    ///      A winner without one must forfeit the auction rather than leave the order unclaimable.
    function test_claimOrder_revokedOperator_restartsAuction() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();

        _doFullAuction(vegeta, orderId, amount, order.orderData);

        vm.prank(vegeta);
        destCompact.setOperator(address(destEscrow), false);

        vm.expectEmit(true, true, false, true, address(auction));
        emit IIntentAuction.AuctionRestarted(orderId, vegeta, RESTART_LOCK_FAILED);
        destinationRouter.claimOrder(orderId, order.orderData);

        assertEq(destinationRouter.destinationOrderStatus(orderId), destinationRouter.UNKNOWN(), "order not claimed");
        assertEq(auction.quoteCount(orderId), 0, "auction restarted with quotes cleared");

        // The order is still claimable by a solver whose collateral can be taken into custody.
        _doFullAuction(kakaroto, orderId, amount, order.orderData);
        destinationRouter.claimOrder(orderId, order.orderData);
        assertEq(destinationRouter.destinationOrderStatus(orderId), destinationRouter.CLAIMED(), "claimed by other");
    }

    /// @dev A winner without the free collateral of its quote loses its place.
    function test_claimOrder_lowCollateral_restartsAuction() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();
        // 10% of 1_000_000 is above the 1000 that vegeta deposited.
        _doFullAuction(vegeta, orderId, 1_000_000, order.orderData);

        vm.expectEmit(true, true, false, true, address(auction));
        emit IIntentAuction.AuctionRestarted(orderId, vegeta, RESTART_LOW_COLLATERAL);
        destinationRouter.claimOrder(orderId, order.orderData);
    }

    /// @dev A refund can run again to send its message again. The second refund does not slash the
    ///      claimed order again and emits no slash failure. The origin ignores the second message.
    function test_refund_again_doesNotSlashAgain() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();
        _doFullAuction(vegeta, orderId, amount, order.orderData);
        destinationRouter.claimOrder(orderId, order.orderData);
        vm.warp(order.fillDeadline + 1);
        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] = order;

        vm.expectEmit(true, false, false, true, address(destEscrow));
        emit ISolverEscrow.CollateralSlashed(orderId);
        destinationRouter.refund(orders);

        vm.recordLogs();
        destinationRouter.refund(orders);
        Vm.Log[] memory logs = vm.getRecordedLogs();
        bool ignored;
        for (uint256 i = 0; i < logs.length; i++) {
            bytes32 topic = logs[i].topics[0];
            assertTrue(topic != ISolverEscrow.CollateralSlashed.selector, "no second slash");
            assertTrue(topic != DestinationSettler.CollateralSlashFailed.selector, "no slash failure");
            if (topic == IOriginSettler.OrderRefundIgnored.selector) {
                assertEq(logs[i].topics[1], orderId);
                assertEq(abi.decode(logs[i].data, (uint8)), IGNORED_NOT_OPEN);
                ignored = true;
            }
        }
        assertTrue(ignored, "origin ignores the second refund");
    }

    function test_setRemoteRouter_RevertWhen_ChainMismatch() public {
        bytes memory interop = _interop(destination + 1, address(destinationRouter));
        vm.expectRevert(
            abi.encodeWithSelector(IntentRouter.RemoteRouterChainMismatch.selector, destination, destination + 1)
        );
        originRouter.setRemoteRouter(destination, interop);
    }

    /// @dev The transport sends the extra fee to the returnAddress attribute, so it must be the caller.
    function test_refund_namesTheCallerAsTheRefundAddress() public {
        (, OnchainCrossChainOrder memory order) = _openOrder();
        vm.warp(order.fillDeadline + 1);
        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] = order;

        vm.prank(kakaroto);
        destinationRouter.refund(orders);

        assertEq(
            destBridge.lastFirstAttribute(),
            abi.encodeWithSelector(bytes4(keccak256("returnAddress(address)")), kakaroto)
        );
    }

    function test_open_refund() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();

        vm.warp(order.fillDeadline + 1);

        bytes32[] memory orderIds = new bytes32[](1);
        orderIds[0] = orderId;
        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] = order;

        uint256[] memory beforeRefund = _balances(inputToken);

        vm.expectEmit(false, false, false, true, address(destinationRouter));
        emit Refund(orderIds);
        destinationRouter.refund(orders);

        uint256[] memory afterRefund = _balances(inputToken);
        assertEq(originRouter.orderStatus(orderId), originRouter.REFUNDED(), "order refunded on origin");
        assertEq(
            afterRefund[balanceId[address(originRouter)]],
            beforeRefund[balanceId[address(originRouter)]] - amount,
            "origin lock released"
        );
        assertEq(afterRefund[balanceId[kakaroto]], beforeRefund[balanceId[kakaroto]] + amount, "user refunded");
    }

    /// @dev OIP-00399: the order id binds only `orderData`, so the outer `fillDeadline` of the caller
    ///      proves nothing. A refund before the deadline of the order data reverts.
    function test_refund_RevertWhen_OnlyTheOuterDeadlineIsPast() public {
        (bytes32 orderId, OnchainCrossChainOrder memory order) = _openOrder();

        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] =
            OnchainCrossChainOrder({fillDeadline: 0, orderDataType: order.orderDataType, orderData: order.orderData});

        // An order that no solver claimed.
        vm.expectRevert(IDestinationSettler.OrderFillNotExpired.selector);
        destinationRouter.refund(orders);

        // A CLAIMED order: the early refund must not slash the solver.
        _doFullAuction(vegeta, orderId, amount, order.orderData);
        destinationRouter.claimOrder(orderId, order.orderData);
        assertEq(destinationRouter.destinationOrderStatus(orderId), destinationRouter.CLAIMED(), "claimed");

        vm.expectRevert(IDestinationSettler.OrderFillNotExpired.selector);
        destinationRouter.refund(orders);

        assertEq(destinationRouter.destinationOrderStatus(orderId), destinationRouter.CLAIMED(), "still claimed");
        assertEq(originRouter.orderStatus(orderId), originRouter.OPENED(), "still open on origin");
    }

    /// @dev An oversized inbound batch must be rejected up front so it cannot make delivery
    ///      un-executable (gas) rather than being processed.
    function test_receiveMessage_RevertWhen_BatchTooLarge() public {
        uint256 n = destinationRouter.MAX_BATCH() + 1;
        bytes32[] memory orderIds = new bytes32[](n);
        bytes[] memory fillerData = new bytes[](n);
        bytes memory payload = RouterMessage.encodeSettle(orderIds, fillerData);
        bytes memory sender = _interop(origin, address(originRouter));

        vm.prank(address(destBridge));
        vm.expectRevert(abi.encodeWithSelector(IntentRouter.BatchTooLarge.selector, n));
        destinationRouter.receiveMessage(bytes32(0), sender, payload);
    }

    /// @dev A same-chain settle forwards no bridge fee, so attached native value would be trapped.
    ///      The dispatch must reject it instead.
    function test_settle_RevertWhen_SameChainCarriesValue() public {
        // originDomain == destination => the same-chain dispatch branch.
        OrderData memory orderData = _prepareOrderData();
        orderData.originDomain = destination;
        orderData.destinationDomain = destination;
        bytes memory originData = OrderEncoder.encode(orderData);
        bytes32 orderId = OrderEncoder.id(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);
        destinationRouter.claimOrder(orderId, originData);

        vm.startPrank(vegeta);
        outputToken.approve(address(destinationRouter), amount);
        destinationRouter.fill(orderId, originData, abi.encode(TypeCasts.addressToBytes32(vegeta)));

        bytes32[] memory orderIds = new bytes32[](1);
        orderIds[0] = orderId;
        vm.expectRevert(BaseRouter.UnexpectedNativeValue.selector);
        destinationRouter.settle{value: 1}(orderIds);
        vm.stopPrank();
    }

    /// @dev A same-chain refund also forwards no bridge fee. The dispatch must reject attached value.
    function test_refund_RevertWhen_SameChainCarriesValue() public {
        OrderData memory orderData = _prepareOrderData();
        orderData.originDomain = destination;
        orderData.destinationDomain = destination;
        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] = OnchainCrossChainOrder({
            fillDeadline: orderData.fillDeadline,
            orderDataType: OrderEncoder.orderDataType(),
            orderData: OrderEncoder.encode(orderData)
        });

        vm.warp(orderData.fillDeadline + 1);
        vm.deal(kakaroto, 1);
        vm.prank(kakaroto);
        vm.expectRevert(BaseRouter.UnexpectedNativeValue.selector);
        destinationRouter.refund{value: 1}(orders);
    }

    /// @dev A source chain id that does not fit a domain would truncate into another chain's domain.
    function test_receiveMessage_RevertWhen_SourceChainIdTooLarge() public {
        uint256 chainId = uint256(type(uint32).max) + 1;
        bytes memory sender = _interop(chainId, address(originRouter));

        vm.prank(address(destBridge));
        vm.expectRevert(abi.encodeWithSelector(IntentRouter.DomainTooLarge.selector, chainId));
        destinationRouter.receiveMessage(bytes32(0), sender, "");
    }

    function test_RevertWhen_ReceiveFromNonBridge() public {
        bytes memory sender = _interop(origin, address(originRouter));
        vm.prank(makeAddr("intruder"));
        vm.expectRevert(abi.encodeWithSelector(IntentRouter.UnauthorizedBridge.selector, makeAddr("intruder")));
        destinationRouter.receiveMessage(bytes32(0), sender, "");
    }

    function test_Quote_DelegatesToBridge() public {
        destBridge.setFeeQuote(123);
        assertEq(destinationRouter.quote(origin, "payload"), 123, "quote delegated to bridge");
    }
}
