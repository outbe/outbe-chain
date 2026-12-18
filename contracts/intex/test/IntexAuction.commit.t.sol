// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {ReferenceCurrencyPriceLib} from "./utils/ReferenceCurrencyPriceLib.sol";
import {Test} from "forge-std/Test.sol";
import {StdStorage, stdStorage} from "forge-std/StdStorage.sol";
import {BridgeMsgCodec} from "@contracts/shared/libs/BridgeMsgCodec.sol";
import {IntexAuction} from "@contracts/target/IntexAuction.sol";
import {EscrowAdapter} from "@contracts/target/EscrowAdapter.sol";
import {DeployProxy} from "./utils/DeployProxy.sol";
import {IIntexAuction} from "@contracts/target/interfaces/IIntexAuction.sol";
import {MockTheCompact} from "@test-mocks/MockTheCompact.sol";
import {MockWCOEN} from "@test-mocks/MockWCOEN.sol";

contract IntexAuctionCommitTest is Test {
    using stdStorage for StdStorage;

    uint16 internal constant ISSUANCE_CCY = 840;
    uint16 internal constant REFERENCE_CCY = 840;

    IntexAuction auction;
    EscrowAdapter escrow;
    MockTheCompact compact;
    MockWCOEN paymentToken;

    address admin = address(1);
    address bridger = address(2);
    address outsider = address(7);

    uint256 iba1PrivateKey = 0x100;
    address iba1;

    bytes32 internal constant REVEAL_BID_TYPEHASH = keccak256(
        "RevealBid(uint32 emissionDay,address bidder,uint16 quantity,uint32 bidRate,uint16 issuanceCurrency,uint16 referenceCurrency)"
    );

    uint128 internal constant PROMIS_LOAD_MINOR = 100_000 * 1e6;
    uint64 internal constant ENTRY_PRICE = 1e6;
    // MockWCOEN has 18 decimals: 1e12 token units per protocol unit.
    uint256 internal constant WCOEN_SCALE = 1e12;
    uint16 internal constant QTY = 1;
    uint32 internal constant RATE = 1;
    uint128 internal constant LOCK_AMOUNT =
        uint128(uint256(QTY) * PROMIS_LOAD_MINOR * RATE / BridgeMsgCodec.SCALE_1E6 * WCOEN_SCALE);

    uint32 constant COMMIT_OFFSET = 100;
    uint32 constant REVEAL_OFFSET = 200;
    uint32 constant ISSUANCE_OFFSET = 300;

    uint32 emissionDay = 20260706;
    uint256 startTs;

    function setUp() public {
        iba1 = vm.addr(iba1PrivateKey);

        compact = new MockTheCompact();
        paymentToken = new MockWCOEN();
        address auctionAt = DeployProxy.reserve();
        escrow = DeployProxy.escrowAdapter(admin, auctionAt, bridger, address(compact), address(paymentToken));
        auction = DeployProxy.intexAuctionAt(auctionAt, admin, bridger, address(escrow), address(0x1E7E));
        compact.setResetPeriodSeconds(0);

        paymentToken.mint(iba1, 1000e18);
        vm.prank(iba1);
        paymentToken.approve(address(escrow), type(uint256).max);

        startTs = block.timestamp;
        vm.prank(bridger);
        auction.startAuction(emissionDay, _schedule(), _params());
    }

    // --- Helpers ---

    function _schedule() internal view returns (IIntexAuction.AuctionSchedule memory) {
        return IIntexAuction.AuctionSchedule({
            commitEnd: uint32(block.timestamp + COMMIT_OFFSET),
            revealEnd: uint32(block.timestamp + REVEAL_OFFSET),
            issuanceEnd: uint32(block.timestamp + ISSUANCE_OFFSET)
        });
    }

    function _params() internal pure returns (IIntexAuction.AuctionParams memory) {
        return IIntexAuction.AuctionParams({
            promisLoadMinor: PROMIS_LOAD_MINOR,
            minBidRate: 1,
            prices: ReferenceCurrencyPriceLib.onePriced(840, ENTRY_PRICE, 200),
            callTrigger: IIntexAuction.IntexCallTrigger({callWindow: 0, callThreshold: 0, callNoticePeriod: 0}),
            minBidQuantity: 1
        });
    }

    function _signature() internal view returns (bytes memory) {
        bytes32 structHash =
            keccak256(abi.encode(REVEAL_BID_TYPEHASH, emissionDay, iba1, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY));
        bytes32 domainSeparator = keccak256(
            abi.encode(
                keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"),
                keccak256(bytes("IntexAuction")),
                keccak256(bytes("1")),
                block.chainid,
                address(auction)
            )
        );
        bytes32 digest = keccak256(abi.encodePacked("\x19\x01", domainSeparator, structHash));
        (uint8 v, bytes32 r, bytes32 s) = vm.sign(iba1PrivateKey, digest);
        return abi.encodePacked(r, s, v);
    }

    function _commit() internal {
        vm.prank(iba1);
        auction.commitIntexAuctionBid(emissionDay, keccak256(_signature()));
    }

    function _enterRevealStage() internal {
        vm.warp(startTs + COMMIT_OFFSET + 1);
    }

    // --- commitIntexAuctionBid ---

    function test_OnlyRevealsConsumeCapacity() public {
        uint256 capacity = BridgeMsgCodec.MAX_BIDS_PER_DAY;
        assertEq(capacity, 16_384);
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(0)
            .checked_write(capacity);
        _commit();
        _enterRevealStage();
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(1)
            .checked_write(capacity);
        bytes memory signature = _signature();
        vm.expectRevert(abi.encodeWithSelector(IIntexAuction.IntexAuctionBidCapacityReached.selector, emissionDay));
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), signature
        );
        (uint32 committed, uint32 revealed) = auction.auctionRunningCounts(emissionDay);
        assertEq(committed, capacity + 1);
        assertEq(revealed, capacity);
        assertEq(auction.committedIntexAuctionBidsByHash(emissionDay, iba1), keccak256(signature));
        assertEq(escrow.getIntexAuctionBidLock(emissionDay, iba1).lockedAmount, 0);
        assertEq(paymentToken.balanceOf(iba1), 1000e18);
    }

    function test_LastRevealFits() public {
        _commit();
        _enterRevealStage();
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(1)
            .checked_write(BridgeMsgCodec.MAX_BIDS_PER_DAY - 1);
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );
        (, uint32 revealed) = auction.auctionRunningCounts(emissionDay);
        assertEq(revealed, BridgeMsgCodec.MAX_BIDS_PER_DAY);
    }

    function test_ClearExpiredCommitsIsPermissionlessAndIdempotent() public {
        _commit();
        vm.prank(outsider);
        auction.commitIntexAuctionBid(emissionDay, keccak256("unfunded"));
        address[] memory bidders = new address[](4);
        bidders[0] = outsider;
        bidders[1] = outsider;
        bidders[2] = address(0);
        bidders[3] = iba1;
        _enterRevealStage();
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );
        uint32 end = uint32(startTs + REVEAL_OFFSET);
        vm.warp(end - 1);
        vm.expectRevert(abi.encodeWithSelector(IIntexAuction.RevealNotEnded.selector, end));
        auction.clearExpiredIntexAuctionCommits(emissionDay, bidders);
        assertEq(auction.committedIntexAuctionBidsByHash(emissionDay, outsider), keccak256("unfunded"));
        vm.warp(end);
        vm.prank(makeAddr("cleaner"));
        assertEq(auction.clearExpiredIntexAuctionCommits(emissionDay, bidders), 1);
        assertEq(auction.clearExpiredIntexAuctionCommits(emissionDay, bidders), 0);
        assertEq(auction.committedIntexAuctionBidsByHash(emissionDay, outsider), bytes32(0));
        assertEq(escrow.getIntexAuctionBidLock(emissionDay, iba1).lockedAmount, LOCK_AMOUNT);
        assertTrue(auction.revealedIntexAuctionBidsByBidder(emissionDay, iba1));
        (uint32 committed, uint32 revealed) = auction.auctionRunningCounts(emissionDay);
        assertEq(committed, 2);
        assertEq(revealed, 1);
    }
}
