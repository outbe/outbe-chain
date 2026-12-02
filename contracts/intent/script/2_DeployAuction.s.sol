// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deployment script for standalone Auction contract, a UUPS proxy at a CREATE3 address. A
///      proxy that already exists is kept.
///
/// Required env vars:
///   DEPLOYER_PK      - deployer private key
///   CREATE3_FACTORY_ADDRESS - deployed Create3Factory (from contracts/shared)
///   CONTRACT_SALT    - salt string for deterministic deployment (default SALT_VERSION)
/// Optional: AUCTION_COMMIT_PERIOD (default 5), AUCTION_REVEAL_PERIOD (default 5), in blocks, and
///   AUCTION_MAX_QUOTES (default 10).
contract DeployAuction is Script {
    struct AuctionSettings {
        uint256 commitPeriod;
        uint256 revealPeriod;
        uint256 maxQuotesPerOrder;
    }

    function run() public virtual {
        uint256 deployerPrivateKey = vm.envUint("DEPLOYER_PK");
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address deployer = vm.addr(deployerPrivateKey);

        vm.startBroadcast(deployerPrivateKey);
        address auction = deployAuction(factory, salt, deployer, deployer, auctionSettings());
        vm.stopBroadcast();

        console2.log("Auction deployed at:", auction);
    }

    function auctionSettings() public view returns (AuctionSettings memory) {
        return AuctionSettings({
            commitPeriod: vm.envOr("AUCTION_COMMIT_PERIOD", uint256(5)),
            revealPeriod: vm.envOr("AUCTION_REVEAL_PERIOD", uint256(5)),
            maxQuotesPerOrder: vm.envOr("AUCTION_MAX_QUOTES", uint256(10))
        });
    }

    /// @dev `deployer` sends the factory call; `owner` owns the proxy.
    function deployAuction(
        address factory,
        string memory salt,
        address deployer,
        address owner,
        AuctionSettings memory settings
    ) public returns (address auction) {
        auction = IntentCreate3.predict(factory, deployer, IntentCreate3.AUCTION, salt);
        if (auction.code.length == 0) {
            Create3Proxy.deploy(
                Create3Factory(factory),
                IntentCreate3.salt(IntentCreate3.AUCTION, salt),
                // The IntentRouter comes later at its CREATE3 address. The auction takes it now.
                address(new IntentAuction(IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER, salt))),
                abi.encodeCall(
                    IntentAuction.initialize,
                    (owner, settings.commitPeriod, settings.revealPeriod, settings.maxQuotesPerOrder)
                )
            );
        }
    }
}
