// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Mailbox} from "@hyperlane-xyz/core/contracts/Mailbox.sol";
import {
    AbstractStorageMultisigIsm,
    StorageMessageIdMultisigIsm
} from "@hyperlane-xyz/core/contracts/isms/multisig/StorageMultisigIsm.sol";
import {OwnedProxyAdmin} from "../src/Owned.sol";
import {Config, Core, HyperlaneCreate3, HyperlaneStep} from "./HyperlaneCreate3.sol";

/// @dev Deploys the ProxyAdmin, the multisig ISM and the Mailbox. The ISM and the Mailbox are
///      proxies of the ProxyAdmin. DeployAll runs it.
contract DeployMailbox is HyperlaneStep {
    function deployMailbox(address factory, string memory salt, Core memory a, Config memory c) public {
        if (a.proxyAdmin.code.length == 0) {
            _create3(
                factory,
                salt,
                HyperlaneCreate3.PROXY_ADMIN,
                abi.encodePacked(type(OwnedProxyAdmin).creationCode, abi.encode(c.owner))
            );
        }
        if (a.ism.code.length == 0) {
            _proxy(
                factory,
                salt,
                HyperlaneCreate3.ISM,
                address(new StorageMessageIdMultisigIsm(new address[](0), 0)),
                a.proxyAdmin,
                abi.encodeCall(AbstractStorageMultisigIsm.initialize, (c.owner, c.validators, c.threshold))
            );
        }
        if (a.mailbox.code.length == 0) {
            // The hooks need the Mailbox, and `initialize` needs a contract for each hook. The ISM
            // is in their place until DeployHooks sets the hooks.
            _proxy(
                factory,
                salt,
                HyperlaneCreate3.MAILBOX,
                // forge-lint: disable-next-line(unsafe-typecast) -- DeployAll checks the chain id
                address(new Mailbox(uint32(block.chainid))),
                a.proxyAdmin,
                abi.encodeCall(Mailbox.initialize, (c.owner, a.ism, a.ism, a.ism))
            );
        }
    }
}
