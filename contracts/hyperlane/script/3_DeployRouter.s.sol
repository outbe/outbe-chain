// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {ValidatorAnnounce} from "@hyperlane-xyz/core/contracts/isms/multisig/ValidatorAnnounce.sol";
import {InterchainAccountRouter} from "@hyperlane-xyz/core/contracts/middleware/InterchainAccountRouter.sol";
import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {ZeroFeeIcaHook} from "../src/ZeroFeeIcaHook.sol";
import {Config, Core, HyperlaneCreate3, HyperlaneStep} from "./HyperlaneCreate3.sol";

/// @dev Deploys the ValidatorAnnounce and the Interchain Account router, and enrolls the router of
///      each chain of the deployment, this one included. The router has the same address on every
///      chain, so a chain that has no deploy yet is enrolled too.
///
///      On Outbe the router has the ZeroFeeIcaHook: only CrosschainBridge sends through
///      it, and the HyperlaneRelay asks no fee for its messages. DeployAll runs it.
contract DeployRouter is HyperlaneStep {
    // The values of the Hyperlane CLI.
    uint256 constant COMMIT_TX_GAS_USAGE = 50_000;
    string constant COMMITMENT_URL = "https://commitment-read-ism.hyperlane.xyz";

    function deployRouter(address factory, string memory salt, Core memory a, Config memory c) public {
        if (a.validatorAnnounce.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.VALIDATOR_ANNOUNCE,
                abi.encodePacked(type(ValidatorAnnounce).creationCode, abi.encode(a.mailbox))
            );
        }
        if (c.outbe && a.zeroFeeIcaHook.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.ZERO_FEE_ICA_HOOK,
                abi.encodePacked(type(ZeroFeeIcaHook).creationCode, abi.encode(CROSSCHAIN_BRIDGE))
            );
        }
        if (a.icaRouter.code.length == 0) {
            string[] memory urls = new string[](1);
            urls[0] = COMMITMENT_URL;
            _create3(
                factory,
                salt,
                HyperlaneCreate3.ICA_ROUTER,
                abi.encodePacked(
                    type(InterchainAccountRouter).creationCode,
                    abi.encode(a.mailbox, routerHook(a, c), c.owner, COMMIT_TX_GAS_USAGE, urls)
                )
            );
        }
        InterchainAccountRouter router = InterchainAccountRouter(payable(a.icaRouter));
        bytes32 remote = bytes32(uint256(uint160(a.icaRouter)));
        for (uint256 i = 0; i < c.domains.length; i++) {
            if (router.routers(c.domains[i]) != remote) router.enrollRemoteRouter(c.domains[i], remote);
        }
    }

    /// @dev The hook of the router: the ZeroFeeIcaHook on Outbe, the default hook of the
    ///      Mailbox on the other chains.
    function routerHook(Core memory a, Config memory c) public pure returns (address) {
        return c.outbe ? a.zeroFeeIcaHook : address(0);
    }
}
