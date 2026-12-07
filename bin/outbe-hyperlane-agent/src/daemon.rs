//! The daemon loop: reads the HyperlaneController domains every poll, runs
//! one signer per domain, and announces the storage location on each origin
//! chain. It also runs one relayer per domain.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use alloy_network::EthereumWallet;
use alloy_primitives::Address;
use alloy_provider::DynProvider;
use alloy_signer_local::PrivateKeySigner;
use eyre::Result;
use tokio::task::JoinSet;
use tracing::{error, info, warn};

use crate::config::OriginConfig;
use crate::errors::{ConfigError, StoreError};
use crate::http::health::{Controller, ValidatorHealth};
use crate::relayer::deliver::{Chain, Chains};
use crate::relayer::fetch::Fetcher;
use crate::relayer::Relayer;
use crate::store::{Meta, Store};
use crate::sync::{
    check_origin, connect, controller_domains, dedup_urls, ws_wake, ControllerDomain, Origin,
};
use crate::validator::announce::announce;
use crate::validator::signer::DomainSigner;

pub struct Daemon {
    pub origins: Vec<OriginConfig>,
    pub poll_interval: Duration,
    pub key: PrivateKeySigner,
    pub validator: Address,
    pub store: Arc<Store>,
    pub health: Arc<ValidatorHealth>,
    /// `s3+http(s)://host[:port]/<bucket>`. The domain follows.
    pub location: String,
    /// What the relayers of all domains share.
    pub relay: Relay,
}

/// What the relayers of all domains share.
pub struct Relay {
    pub chains: Chains,
    pub fetcher: Arc<Fetcher>,
    /// The Hyperlane domain of Outbe, equal to its chain id.
    pub outbe_domain: u32,
}

impl Relay {
    pub fn new(outbe_domain: u32) -> Result<Self> {
        Ok(Self {
            chains: Chains::default(),
            fetcher: Arc::new(Fetcher::new()?),
            outbe_domain,
        })
    }

    /// The entry of a running domain for the relayers.
    fn chain(
        &self,
        origin: &Origin,
        config: &OriginConfig,
        d: &ControllerDomain,
    ) -> Result<Arc<Chain>> {
        let providers = dedup_urls(&config.rpc_urls)
            .iter()
            .map(|url| connect(url))
            .collect::<Result<_>>()?;
        let mut chain = Chain::new(
            origin.clone(),
            providers,
            config.reorg_period,
            d.ism,
            origin.domain == self.outbe_domain,
        );
        chain.relay = d.relay;
        Ok(Arc::new(chain))
    }
}

/// A controller domain that this process started.
enum Domain {
    /// Dropping the tasks stops the signer, the WebSocket
    /// waker and the announce loop.
    Running {
        hook: Address,
        validator_announce: Address,
        _tasks: JoinSet<()>,
        /// The announce loop. A new ValidatorAnnounce replaces it.
        announce: JoinSet<()>,
    },
    /// The hook changed. The domain does not start again in this process.
    Stopped,
}

impl Daemon {
    /// Polls the controller forever. A poll error is logged and retried.
    pub async fn run(self, outbe: DynProvider) {
        let mut domains = HashMap::new();
        loop {
            if let Err(error) = self.poll(&outbe, &mut domains).await {
                warn!(error = format!("{error:#}"), "controller poll failed");
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }

    async fn poll(&self, outbe: &DynProvider, domains: &mut HashMap<u32, Domain>) -> Result<()> {
        let Some(listed) = controller_domains(outbe).await? else {
            self.health.set_controller(Controller::WaitingForController);
            info!("HyperlaneController is not initialized (icaRouter() is zero); waiting");
            return Ok(());
        };
        self.health.set_controller(Controller::Ready);
        let listed_has = |domain: u32| listed.iter().any(|l| l.domain == domain);
        domains.retain(|domain, _| {
            let keep = listed_has(*domain);
            if !keep {
                info!(domain, "domain removed from the controller; its tasks stop");
            }
            keep
        });
        self.health.retain_domains(listed_has);
        let relay = &self.relay;
        relay.chains.retain(listed_has);
        for d in &listed {
            // The relayer takes the controller ISM of a domain as fixed. If
            // it changes all the same, the relayer must not drop the
            // messages of that domain as messages of a foreign ISM: it stops
            // the deliveries and shows an error. The validator role continues.
            if let Some(chain) = relay.chains.get(d.domain).filter(|c| c.ism != d.ism) {
                let message = format!(
                    "ismByDomain changed from {} to {}: the relayer stopped the deliveries of this domain. Restart the agent",
                    chain.ism, d.ism
                );
                error!(domain = d.domain, "{message}");
                relay.chains.retain(|domain| domain != d.domain);
                self.health.set_relay_error(d.domain, message);
            }
            // A domain that is removed and added again can get a new
            // HyperlaneRelay.
            if let Some(chain) = relay.chains.get(d.domain).filter(|c| c.relay != d.relay) {
                info!(domain = d.domain, relay = ?d.relay, "relayByDomain changed");
                let config = self.origin_config(d.domain)?;
                relay.chains.insert(relay.chain(&chain.origin, config, d)?);
            }
            match domains.get_mut(&d.domain) {
                Some(Domain::Running { hook, .. }) if *hook != d.hook => {
                    let message = format!(
                        "hookByDomain changed from {hook} to {}: signing of this domain stopped",
                        d.hook
                    );
                    error!(domain = d.domain, "{message}");
                    domains.insert(d.domain, Domain::Stopped);
                    self.health.set_error(d.domain, message);
                    relay.chains.retain(|domain| domain != d.domain);
                }
                // The signed history stays valid. Only the announce changes.
                Some(Domain::Running {
                    validator_announce,
                    announce,
                    ..
                }) if *validator_announce != d.validator_announce => {
                    match self.restart_announce(d).await {
                        Ok(task) => {
                            info!(domain = d.domain, va = %d.validator_announce, "ValidatorAnnounce changed; the announce starts again");
                            *announce = task;
                            *validator_announce = d.validator_announce;
                        }
                        Err(error) => {
                            warn!(domain = d.domain, %error, "announce restart failed; retry on the next poll")
                        }
                    }
                }
                Some(_) => {}
                None => match self.start(outbe, d).await {
                    Ok(domain) => {
                        domains.insert(d.domain, domain);
                    }
                    Err(error) => {
                        warn!(domain = d.domain, %error, "domain start failed; retry on the next poll");
                        self.health.set_error(d.domain, format!("{error:#}"));
                    }
                },
            }
        }
        Ok(())
    }

    fn origin_config(&self, domain: u32) -> Result<&OriginConfig> {
        Ok(self
            .origins
            .iter()
            .find(|c| c.domain == domain)
            .ok_or(ConfigError::MissingOrigin(domain))?)
    }

    fn spawn_announce(&self, origin: Origin, config: &OriginConfig) -> JoinSet<()> {
        let location = format!("{}/{}", self.location, origin.domain);
        let mut task = JoinSet::new();
        task.spawn(announce(
            origin,
            config.rpc_urls.clone(),
            self.key.clone(),
            self.store.clone(),
            location,
        ));
        task
    }

    async fn restart_announce(&self, d: &ControllerDomain) -> Result<JoinSet<()>> {
        let config = self.origin_config(d.domain)?;
        let origin = check_origin(d, config).await?;
        // The relayer reads the storage locations from the new contract.
        let relay = &self.relay;
        relay.chains.insert(relay.chain(&origin, config, d)?);
        Ok(self.spawn_announce(origin, config))
    }

    async fn start(&self, outbe: &DynProvider, d: &ControllerDomain) -> Result<Domain> {
        let config = self.origin_config(d.domain)?;
        // The stored history is signed for one hook. Another hook must not
        // continue it.
        let stored_hook = self.store.meta(d.domain, Meta::Hook)?;
        if let Some(stored) = &stored_hook {
            if stored.as_slice() != d.hook.as_slice() {
                return Err(StoreError::HookMismatch {
                    domain: d.domain,
                    stored: Address::try_from(stored.as_slice())
                        .map_err(|_| StoreError::CorruptRecord("hook"))?,
                    current: d.hook,
                }
                .into());
            }
        }
        let origin = check_origin(d, config).await?;
        if stored_hook.is_none() {
            self.store
                .set_meta(d.domain, Meta::Hook, d.hook.as_slice())?;
        }
        let signer = Arc::new(DomainSigner::new(
            origin.clone(),
            self.store.clone(),
            self.key.clone(),
        )?);
        // A warning only: signing continues (see `history_lost`).
        if let Err(error) = signer.check_history(outbe, self.validator).await {
            warn!(domain = d.domain, %error, "submittedIndex() check failed");
        }
        let mut tasks = JoinSet::new();
        let wake = ws_wake(config, origin.hook, &mut tasks);
        tasks.spawn(signer.clone().run(config.clone(), wake));
        let relay = &self.relay;
        relay.chains.insert(relay.chain(&origin, config, d)?);
        let relayer = Relayer {
            origin: origin.clone(),
            store: self.store.clone(),
            chains: relay.chains.clone(),
            fetcher: relay.fetcher.clone(),
            outbe: outbe.clone(),
            wallet: EthereumWallet::from(self.key.clone()),
            validator: self.validator,
            health: self.health.clone(),
            signer: signer.clone(),
        };
        // Its own task: a relayer error never stops the signer.
        tasks.spawn(relayer.run(Duration::from_secs(config.interval_secs)));
        let announce = self.spawn_announce(origin, config);
        self.health.set_running(signer);
        info!(domain = d.domain, hook = %d.hook, "domain started");
        Ok(Domain::Running {
            hook: d.hook,
            validator_announce: d.validator_announce,
            _tasks: tasks,
            announce,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use alloy_primitives::{Bytes, B256};
    use alloy_sol_types::{SolCall, SolValue};
    use serde_json::{json, Value};

    use super::*;
    use crate::abi::{IHyperlaneController, IMerkleTreeHook, IValidatorAnnounce, IValidatorSet};
    use crate::checkpoint::{Announcement, Signed};
    use crate::sync::connect;
    use crate::sync::tests::serve_json_rpc;
    use crate::validator::liveness::{HYPERLANE_CONTROLLER_ADDRESS, VALIDATOR_SET_ADDRESS};

    const VA: Address = Address::repeat_byte(0xa1);
    const MAILBOX: Address = Address::repeat_byte(0xb2);

    /// What the controller returns: icaRouter, domains, hook and
    /// ValidatorAnnounce of each domain.
    /// ValidatorAnnounce and ISM of each domain.
    type Controller = Arc<Mutex<(Address, Vec<u32>, Address, Address, Address)>>;

    /// One endpoint for Outbe and the origin chain of domain 5. The
    /// announcement of `location` is already on-chain.
    async fn chain(state: Controller, location: String) -> String {
        serve_json_rpc(move |req: &Value| {
            let id = req["id"].clone();
            let result = match req["method"].as_str().unwrap() {
                "eth_blockNumber" => json!("0x64"),
                "eth_chainId" => json!("0x5"),
                "eth_getLogs" => json!([]),
                "eth_getBalance" => json!("0x0"),
                "eth_call" => eth_call(&state, &location, &req["params"][0]),
                other => panic!("unexpected method {other}"),
            };
            json!({"jsonrpc": "2.0", "id": id, "result": result})
        })
        .await
    }

    fn eth_call(state: &Controller, location: &str, call: &Value) -> Value {
        let to: Address = serde_json::from_value(call["to"].clone()).unwrap();
        let input = if call["input"].is_null() {
            &call["data"]
        } else {
            &call["input"]
        };
        let data: Bytes = serde_json::from_value(input.clone()).unwrap();
        let selector: [u8; 4] = data[..4].try_into().unwrap();
        let state = state.lock().unwrap().clone();
        let va = state.3;
        let out = if to == HYPERLANE_CONTROLLER_ADDRESS {
            controller_call(selector, state)
        } else if to == VALIDATOR_SET_ADDRESS {
            assert_eq!(selector, IValidatorSet::getActiveValidatorsCall::SELECTOR);
            Vec::<Address>::new().abi_encode()
        } else if to == va {
            va_call(selector, location)
        } else {
            hook_call(selector)
        };
        json!(Bytes::from(out))
    }

    fn controller_call(
        selector: [u8; 4],
        (ica, domains, hook, va, ism): (Address, Vec<u32>, Address, Address, Address),
    ) -> Vec<u8> {
        match selector {
            IHyperlaneController::icaRouterCall::SELECTOR => ica.abi_encode(),
            IHyperlaneController::domainsCall::SELECTOR => domains.abi_encode(),
            IHyperlaneController::hookByDomainCall::SELECTOR => hook.abi_encode(),
            IHyperlaneController::validatorAnnounceByDomainCall::SELECTOR => va.abi_encode(),
            IHyperlaneController::ismByDomainCall::SELECTOR => ism.abi_encode(),
            IHyperlaneController::relayByDomainCall::SELECTOR => Address::ZERO.abi_encode(),
            IHyperlaneController::hyperlaneSignerCall::SELECTOR => Address::ZERO.abi_encode(),
            IHyperlaneController::submittedIndexCall::SELECTOR
            | IHyperlaneController::targetIndexCall::SELECTOR
            | IHyperlaneController::missCountCall::SELECTOR => 0u32.abi_encode(),
            other => panic!("controller selector {other:?}"),
        }
    }

    fn va_call(selector: [u8; 4], location: &str) -> Vec<u8> {
        match selector {
            IValidatorAnnounce::localDomainCall::SELECTOR => 5u32.abi_encode(),
            IValidatorAnnounce::mailboxCall::SELECTOR => MAILBOX.abi_encode(),
            IValidatorAnnounce::getAnnouncedStorageLocationsCall::SELECTOR => {
                vec![vec![location.to_owned()]].abi_encode()
            }
            other => panic!("VA selector {other:?}"),
        }
    }

    fn hook_call(selector: [u8; 4]) -> Vec<u8> {
        match selector {
            IMerkleTreeHook::mailboxCall::SELECTOR => MAILBOX.abi_encode(),
            IMerkleTreeHook::deployedBlockCall::SELECTOR => {
                alloy_primitives::U256::from(1).abi_encode()
            }
            IMerkleTreeHook::latestCheckpointCall::SELECTOR => {
                (B256::ZERO, 0u32).abi_encode_params()
            }
            other => panic!("hook selector {other:?}"),
        }
    }

    #[tokio::test]
    async fn poll_starts_stops_and_removes_domains() {
        let hook1 = Address::repeat_byte(0x11);
        let ism1 = Address::repeat_byte(0x15);
        let state: Controller = Arc::new(Mutex::new((Address::ZERO, vec![], hook1, VA, ism1)));
        let url = chain(state.clone(), "s3+http://h:9000/0xb/5".into()).await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let health = Arc::new(ValidatorHealth::new(store.clone()));
        let origin: OriginConfig = toml::from_str(&format!(
            "domain = 5\nrpc_urls = [\"{url}\"]\nreorg_period = 0\ninterval_secs = 1"
        ))
        .unwrap();
        let daemon = Daemon {
            origins: vec![origin],
            poll_interval: Duration::from_secs(1),
            key: PrivateKeySigner::random(),
            validator: Address::repeat_byte(0x77),
            store: store.clone(),
            health: health.clone(),
            location: "s3+http://h:9000/0xb".into(),
            relay: Relay::new(5).unwrap(),
        };
        let outbe = connect(&url).unwrap();
        let mut domains = HashMap::new();
        let status = |key: &str| health.status_json()[key].clone();

        // icaRouter() is zero: wait, start nothing.
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert_eq!(status("controller"), "waiting_for_controller");
        assert!(domains.is_empty());

        // Domain 5 starts. Domain 6 has no [[origin]] block: an error.
        state.lock().unwrap().0 = Address::repeat_byte(1);
        state.lock().unwrap().1 = vec![5, 6];
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert_eq!(status("controller"), "ready");
        assert!(matches!(domains.get(&5), Some(Domain::Running { .. })));
        assert!(!domains.contains_key(&6));
        assert_eq!(health.running().len(), 1);
        let errors = status("domains");
        assert!(errors["6"]["error"]
            .as_str()
            .unwrap()
            .contains("[[origin]]"));
        assert_eq!(errors["5"]["error"], Value::Null);
        assert_eq!(
            store.meta(5, Meta::Hook).unwrap().as_deref(),
            Some(hook1.as_slice())
        );

        // The announcement is signed and stored for `announcement.json`.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let stored = loop {
            if let Some(json) = store.meta(5, Meta::Announcement).unwrap() {
                break json;
            }
            assert!(tokio::time::Instant::now() < deadline, "no announcement");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let signed: Signed<Announcement> = serde_json::from_slice(&stored).unwrap();
        assert_eq!(signed.value.storage_location, "s3+http://h:9000/0xb/5");
        assert_eq!(signed.value.mailbox_address, MAILBOX.into_word());
        assert_eq!(signed.recover().unwrap(), daemon.key.address());

        // An inactive validator does not submit.
        let wallet = EthereumWallet::from(daemon.key.clone());
        let chain = crate::config::ChainConfig {
            rpc_endpoint: url.clone(),
            chain_id: 5,
        };
        let liveness = crate::validator::liveness::Liveness::new(
            Default::default(),
            &chain,
            wallet,
            daemon.validator,
            health.clone(),
        );
        liveness.tick().await.unwrap();
        assert_eq!(status("active"), false);
        assert_eq!(status("submitted"), 0);

        // A new ValidatorAnnounce with the same hook: the announce starts
        // again for it. The domain keeps signing.
        let va2 = Address::repeat_byte(0xa2);
        state.lock().unwrap().3 = va2;
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert!(matches!(
            domains.get(&5),
            Some(Domain::Running { validator_announce, .. }) if *validator_announce == va2
        ));
        assert_eq!(health.running().len(), 1);

        // The controller ISM of a domain is fixed. A change stops only the
        // relayer of that domain and shows an error: the signer continues.
        let chains = &daemon.relay.chains;
        assert_eq!(chains.get(5).unwrap().ism, ism1);
        state.lock().unwrap().4 = Address::repeat_byte(0x16);
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert!(chains.get(5).is_none());
        let error = status("domains")["5"]["relay"]["error"].clone();
        assert!(error.as_str().unwrap().contains("ismByDomain changed"));
        assert_eq!(status("healthy"), false);
        assert_eq!(health.running().len(), 1);
        assert!(matches!(domains.get(&5), Some(Domain::Running { .. })));

        // A hook change stops the domain and its tasks. No restart.
        state.lock().unwrap().2 = Address::repeat_byte(0x22);
        daemon.poll(&outbe, &mut domains).await.unwrap();
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert!(matches!(domains.get(&5), Some(Domain::Stopped)));
        assert!(health.running().is_empty());
        let error = status("domains")["5"]["error"].clone();
        assert!(error.as_str().unwrap().contains("hookByDomain changed"));
        let signer = health.signer(5).expect("kept for the bucket");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        // Only the health map and this test hold the signer: the tasks ended.
        while Arc::strong_count(&signer) > 2 {
            assert!(tokio::time::Instant::now() < deadline, "tasks still run");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // The controller removes the domains.
        state.lock().unwrap().1 = vec![];
        daemon.poll(&outbe, &mut domains).await.unwrap();
        assert!(domains.is_empty());
        assert!(health.signer(5).is_none());
        assert_eq!(status("domains"), json!({}));
    }

    #[tokio::test]
    async fn stored_history_of_another_hook_blocks_the_start() {
        let state: Controller = Arc::new(Mutex::new((
            Address::repeat_byte(1),
            vec![5],
            Address::repeat_byte(0x22),
            VA,
            Address::repeat_byte(0x15),
        )));
        let url = chain(state, "s3+http://h:9000/0xb/5".into()).await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let old_hook = Address::repeat_byte(0x11);
        store.set_meta(5, Meta::Hook, old_hook.as_slice()).unwrap();
        let health = Arc::new(ValidatorHealth::new(store.clone()));
        let origin: OriginConfig = toml::from_str(&format!(
            "domain = 5\nrpc_urls = [\"{url}\"]\nreorg_period = 0\ninterval_secs = 1"
        ))
        .unwrap();
        let daemon = Daemon {
            origins: vec![origin],
            poll_interval: Duration::from_secs(1),
            key: PrivateKeySigner::random(),
            validator: Address::repeat_byte(0x77),
            store: store.clone(),
            health: health.clone(),
            location: "s3+http://h:9000/0xb".into(),
            relay: Relay::new(5).unwrap(),
        };
        let mut domains = HashMap::new();
        daemon
            .poll(&connect(&url).unwrap(), &mut domains)
            .await
            .unwrap();

        assert!(domains.is_empty());
        assert!(health.running().is_empty());
        let status = health.status_json();
        let error = status["domains"]["5"]["error"].as_str().unwrap();
        assert!(error.contains("belongs to hook"), "{error}");
        assert!(error.contains("delete the database directory"), "{error}");
        assert_eq!(status["healthy"], false);
        assert_eq!(
            store.meta(5, Meta::Hook).unwrap().as_deref(),
            Some(old_hook.as_slice())
        );
    }
}
