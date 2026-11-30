// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {IIntentAuction} from "../src/interfaces/IIntentAuction.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev The auction getter of an IntentRouter implementation before the rename.
interface ILegacyIntentAuctionLink {
    function AUCTION() external view returns (address);
}

/// @dev The getters of an implementation before the IntentRouter became an immutable.
interface ILegacyIntentLinks {
    function router() external view returns (address);
    function AUTHORIZED_CALLER() external view returns (address);
}

/// @dev Prepares an upgrade of the five intent proxies on the chains of the stack (see
///      UpgradeProposal). Each implementation gets the immutables of the live proxy: The Compact,
///      the lock tag, the hub, the escrow, the auction and the IntentRouter.
///
/// Env: the UpgradeProposal ones, `CREATE3_FACTORY_ADDRESS` and `CONTRACT_SALT` (default `SALT_VERSION`).
contract PrepareUpgrade is UpgradeProposal {
    function _proxies(address deployer) internal view override returns (address[] memory proxies) {
        string[5] memory labels = [
            IntentCreate3.AUCTION,
            IntentCreate3.SOLVER_ESCROW,
            IntentCreate3.SOLVER_ALLOCATOR,
            IntentCreate3.ROUTER_ALLOCATOR,
            IntentCreate3.ROUTER
        ];
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        proxies = new address[](labels.length);
        for (uint256 i = 0; i < labels.length; i++) {
            proxies[i] = IntentCreate3.predict(factory, deployer, labels[i], salt);
        }
    }

    function _newImplementation(uint256 index, address proxy) internal override returns (address) {
        if (index == 0) {
            // An implementation older than the IntentRouter immutable keeps it in storage.
            try IntentAuction(proxy).intentRouter() returns (address router) {
                return address(new IntentAuction(router));
            } catch {
                return address(new IntentAuction(ILegacyIntentLinks(proxy).router()));
            }
        }
        if (index == 1) {
            SolverEscrow escrow = SolverEscrow(proxy);
            // An implementation older than the WCOEN immutable has no getter: take it from the env.
            address wcoen = vm.envOr("WCOEN_ADDRESS", address(0));
            try escrow.WCOEN() returns (address current) {
                wcoen = current;
            } catch {}
            address router;
            try escrow.intentRouter() returns (address current) {
                router = current;
            } catch {
                router = ILegacyIntentLinks(proxy).AUTHORIZED_CALLER();
            }
            return address(new SolverEscrow(address(escrow.COMPACT()), escrow.LOCK_TAG(), wcoen, router));
        }
        if (index == 2) return address(new SolverAllocator(address(SolverAllocator(proxy).COMPACT())));
        if (index == 3) return address(new RouterAllocator(address(RouterAllocator(proxy).COMPACT())));
        IntentRouter intentRouter = IntentRouter(proxy);
        // An implementation before the rename names the auction getter AUCTION.
        address auction;
        try intentRouter.intentAuction() returns (IIntentAuction current) {
            auction = address(current);
        } catch {
            auction = ILegacyIntentAuctionLink(proxy).AUCTION();
        }
        return address(
            new IntentRouter(
                address(intentRouter.bridge()),
                address(intentRouter.COMPACT()),
                intentRouter.LOCK_TAG(),
                address(intentRouter.SOLVER_ESCROW()),
                auction
            )
        );
    }

    function _deployerOwns(address proxy, address deployer) internal view override returns (bool) {
        return Ownable(proxy).owner() == deployer;
    }
}
