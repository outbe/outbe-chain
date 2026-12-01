use crate::*;
use outbe_consensus::protocol_state::EngineProtocolState;
use outbe_evm::EvmRuntimeHost;
use outbe_radicle::protocol_state::RadicleProtocolState;
use outbe_rpc::state_reader::OutbeRpcStateReader;
use outbe_txpool::TxPoolZeroFeePolicy;

pub(crate) type LaunchConfig = reth_node_builder::NodeConfig<ChainSpec<OutbeHeader>>;

pub(crate) fn launcher_shutdown_tokens() -> (
    tokio_util::sync::CancellationToken,
    tokio_util::sync::CancellationToken,
) {
    let shutdown_token = tokio_util::sync::CancellationToken::new();
    let worker_shutdown_token = tokio_util::sync::CancellationToken::new();
    (shutdown_token, worker_shutdown_token)
}

/// Run the main node (Reth execution + Commonware consensus).
pub fn run_node<P, V>() -> eyre::Result<()>
where
    P: ChainSpecParser<ChainSpec = ChainSpec<OutbeHeader>>,
    V: RpcModuleValidator,
{
    // Pool lifetime hardening. Must run BEFORE CLI parsing: clap reads these as
    // its own defaults, so explicit `--txpool.*` flags still win.
    let _ = outbe_default_txpool_values().try_init();
    let _ = outbe_default_rpc_values().try_init();

    let mut cli = Cli::<P, ConsensusArgs, V>::parse();
    apply_outbe_gas_price_oracle_defaults(&mut cli.command);
    if command_requires_crs(&cli.command) {
        let _ = crate::metrics_recorder::install_outbe_prometheus_recorder()?;
    }

    // Initialize the hash-pinned Barretenberg global CRS before block
    // execution. Offer admission is consensus-critical, so a node that
    // cannot initialize the verifier must not start. Database and other
    // operator commands never execute proofs and must remain offline.
    // CRS initialization blocks this thread and can use reqwest::blocking.
    // Initialize before starting the execution runtime.
    if command_requires_crs(&cli.command) {
        use outbe_zk_backend::barretenberg::BarretenbergHandler;
        BarretenbergHandler::init().map_err(eyre::Report::from)?;
        // double-check that the bb was initialized
        _ = BarretenbergHandler::global();
    }

    let bridge = ConsensusExecutionBridge::new();
    let runtime_for_launcher = Arc::new(OutbeRuntime::new());

    // Channels for the consensus thread in validator or follower mode.
    // In other full-node mode, the launcher spawns no thread and these stay unused.
    let (node_tx, node_rx) = oneshot::channel::<consensus::ConsensusLaunch>();
    let (consensus_dead_tx, mut consensus_dead_rx) = oneshot::channel::<()>();
    let (shutdown_token, worker_shutdown_token) = launcher_shutdown_tokens();
    // A terminal protocol outcome must drain Radicle without racing the main
    // signal branch into aborting the stack before it returns its primary error.
    let radicle_shutdown_token = shutdown_token.child_token();

    // The launcher spawns the consensus thread only in validator or follower
    // (`--upstream`) mode. The `with_runner_and_components` closure makes this
    // decision because it knows `args`. Here we only prepare the thread closure.
    let shutdown_token_clone = shutdown_token.clone();
    let radicle_shutdown_for_consensus = radicle_shutdown_token.clone();
    let bridge_for_consensus = bridge.clone();
    let runtime_for_consensus = Arc::clone(&runtime_for_launcher) as Arc<dyn EngineProtocolState>;
    let consensus_thread_fn = move || {
        consensus::run(
            node_rx,
            consensus_dead_tx,
            shutdown_token_clone,
            radicle_shutdown_for_consensus,
            bridge_for_consensus,
        )
    };

    // Thread 1 (main): Reth execution layer.
    let bridge_for_evm = bridge.clone();
    let runtime_for_evm = Arc::clone(&runtime_for_launcher);
    let components = move |spec: Arc<ChainSpec<OutbeHeader>>| {
        let evm = outbe_evm::OutbeEvmConfig::new_with_bridge(
            spec.clone(),
            bridge_for_evm.clone(),
            Arc::clone(&runtime_for_evm) as Arc<dyn EvmRuntimeHost>,
        );
        (
            evm,
            Arc::new(
                OutbeBeaconConsensus::new(spec, crate::system_tx::BLOCK_ORDER)
                    .with_max_extra_data_size(
                        outbe_execution::consensus::OUTBE_MAX_EXTRA_DATA_SIZE,
                    ),
            ),
        )
    };

    // This owner outlives cancellation of the launcher and Reth runtime teardown.
    let process_shutdown = outbe_execution::shutdown::NodeShutdown::default();
    let launcher_shutdown = process_shutdown.clone();
    let runtime_config = runtime_config_for_command(&cli.command);
    let command_result = execution_runtime::run_with_execution_runtime(runtime_config, |runner| {
        cli.with_runner_and_components::<OutbeNode>(
            runner,
            components,
            async move |builder, args| {
                let shutdown = launcher_shutdown.clone();
                let result: eyre::Result<()> = async move {
        let mut builder = builder;
        // Drop the consensus guard and join its thread before retiring TEE authority.
        let _cancel_workers_on_launcher_drop = worker_shutdown_token.clone().drop_guard();
        let _cancel_on_launcher_drop = shutdown_token.clone().drop_guard();
        args.validate()?;
        let (radicle_preflight, radicle_status) = radicle::preflight(&args).await?;
        info!(
            target: "outbe::protocol",
            formingPeriodSeconds = outbe_chain_constants::get_metadosis_forming_period_seconds(),
            offeringPeriodSeconds = outbe_chain_constants::get_metadosis_offering_period_seconds(),
            "effective genesis protocol parameters"
        );
        let authority::StartupChainAuthority {
            initial_tee_policy,
            dkg_prepare_window_blocks,
            minimum_block_time_millis,
        } = authority::validate_startup_authority_and_pruning(builder.config())?;

        let node_data_dir = builder
            .config()
            .datadir
            .clone()
            .resolve_datadir(reth_ethereum::chainspec::EthChainSpec::chain(
                builder.config().chain.as_ref(),
            ))
            .data_dir()
            .to_path_buf();
        install_selected_reth_identity(builder.config_mut(), &args)?;
        // A missing or corrupt BLS key must fail before registerEnclave spends gas.
        let (evm_signer, local_tee_identity, tee_admission_anchor, tee_supervisor) =
            prepare_after_validator_bls(
                builder.config(),
                &args,
                node_data_dir.clone(),
                &initial_tee_policy,
                &shutdown_token,
            )
            .await?;

        validate_adr005_node_mode(args.is_validator, args.upstream.is_some())?;
        bridge.set_operating_mode(consensus_operating_mode(args.is_validator));
        let proof_chain_id = builder.config().chain.chain().id();
        let genesis_hash = builder.config().chain.genesis_hash();
        let rpc_max_response_size_bytes =
            reth_ethereum::rpc::builder::config::RethRpcServerConfig::rpc_max_response_size_bytes(
                &builder.config().rpc,
            );
        let outbe_execution = build_outbe_execution(
            bridge.clone(),
            evm_signer.clone(),
            shutdown.clone(),
            Arc::clone(&runtime_for_launcher),
            outbe_execution::OutbeRpcProtectionConfig::default()
                .with_max_response_size_bytes(rpc_max_response_size_bytes),
        );
        let radicle_status_for_rpc = radicle_status.clone();
        // Canary-fed enclave health. The tee-canary worker (spawned after node launch)
        // publishes it, and `outbe_consensusStatus.enclave` reads it.
        let tee_authority = outbe_tee::TeeAuthorityChannel::default();
        outbe_consensus::protocol_state::install_tee_authority_watch(tee_authority.subscribe())?;
        let tee_canary_status = outbe_tee::TeeEnclaveHealthChannel::disabled();
        let tee_canary_status_for_rpc = tee_canary_status.clone();

        let founding_lifecycle = Arc::new(std::sync::Mutex::new(None));
        let stage_founding_lifecycle =
            founding_lifecycle_stager(&args, evm_signer.is_some(), Arc::clone(&founding_lifecycle));
        let NodeHandle {
            node,
            node_exit_future,
        } = builder
            .node(outbe_execution)
            .apply(|mut builder| {
                configure_outbe_engine_args(&mut builder.config_mut().engine);
                let discovery = &mut builder.config_mut().network.discovery;
                discovery.enable_discv5_discovery = true;
                // SSA-1: disable reth DNS discovery so the `hickory-proto` code
                // path (RUSTSEC-2025 NSEC3 unbounded-loop DoS, no upstream fix)
                // is unreachable. outbe peers via discv5 + static bootnodes and
                // configures no DNS ENR tree, so DNS discovery provided nothing
                // here anyway. Disabling it removes the attack surface.
                discovery.disable_dns_discovery = true;
                builder
            })
            .extend_rpc_modules({
                let bridge = bridge.clone();
                let runtime_for_rpc = Arc::clone(&runtime_for_launcher);
                let is_validator = args.is_validator;
                let is_follower = args.upstream.is_some();
                let radicle_status = radicle_status_for_rpc.clone();
                let tee_enclave_health = tee_canary_status_for_rpc.clone();
                move |ctx| {
                    use crate::domain_rpc::OutbeDomainApiServer as _;
                    use crate::fs_epoch_rpc::FsEpochApiServer as _;
                    use outbe_rpc::OutbeApiServer as _;
                    let provider = Arc::new(ctx.provider().clone());
                    let context_provider = Arc::clone(&provider);
                    outbe_tee::call_context::install_provider(Arc::new(move || {
                        outbe_execution::tee_call_context::read_typed(
                            context_provider.as_ref(),
                            proof_chain_id,
                            genesis_hash,
                        )
                        .map_err(outbe_tee::CallContextProviderError::new)
                    }))?;
                    let outbe_api = create_outbe_rpc_handler(
                        Arc::clone(&provider),
                        bridge,
                        (is_validator, is_follower),
                        Arc::clone(&runtime_for_rpc) as Arc<dyn OutbeRpcStateReader>,
                    )
                    .with_chain_identity(proof_chain_id, genesis_hash)
                    .with_tee_renewal_schedule(
                        dkg_prepare_window_blocks,
                        minimum_block_time_millis,
                    )
                    .with_radicle_status(radicle_status.clone())
                    .with_tee_enclave_health(tee_enclave_health.clone());
                    let domain_api = crate::domain_rpc::OutbeDomainRpcHandler::new().with_authority_watch(outbe_tee::tee_authority_watch()
                        .ok_or(outbe_consensus::protocol_state::EngineProtocolError::NotInstalled)?);
                    let outbe_rpc = outbe_api.into_rpc();
                    let domain_rpc = domain_api.into_rpc();
                    let eth = ctx.registry.module_for(&eth_module_selection());
                    stage_founding_lifecycle(eth, &outbe_rpc)?;
                    crate::domain_rpc::register_outbe_rpc_if_configured(
                        ctx.modules,
                        outbe_rpc,
                        domain_rpc,
                    )?;
                    let fs_epoch_rpc =
                        crate::fs_epoch_rpc::FsEpochRpcHandler::new(Arc::clone(&provider))
                            .into_rpc();
                    crate::fs_epoch_rpc::register_fs_epoch_rpc_if_configured(
                        ctx.modules,
                        fs_epoch_rpc,
                    )?;
                    info!("outbe_* and fsEpoch_* RPC namespaces registered where configured");
                    Ok(())
                }
            })
            .launch()
            .await
            .wrap_err("failed launching execution node")?;

        shutdown.observe_engine_exit(&node.task_executor, node_exit_future)?;
        let tee::TeeRuntimeWorkers {
            tee_lease_guard_handle,
            tee_canary_handle,
            finalization_notify,
            tee_lease_armed_rx,
            tee_lease_armed_tx: _tee_lease_armed_tx,
        } = tee::start_runtime_workers(
            (Arc::clone(&runtime_for_launcher), tee_supervisor, &founding_lifecycle),
            (&node, &args, evm_signer.as_ref()),
            (proof_chain_id, genesis_hash, &node_data_dir),
            (local_tee_identity, tee_admission_anchor, &initial_tee_policy),
            (tee_canary_status.clone(), tee_authority, worker_shutdown_token.clone(), shutdown.clone()),
        )?;

        let (radicle_consensus, radicle_observer, radicle_drained) = radicle::start(
            &node,
            &args,
            Arc::clone(&runtime_for_launcher) as Arc<dyn RadicleProtocolState>,
            (radicle_preflight, radicle_status.clone()),
            (
                radicle_shutdown_token.clone(),
                shutdown.clone(),
                bridge.repository_publication_mailbox(),
            ),
        )?;

        // Pending staleness eviction. This is node-local pool policy, so it runs in
        // every mode. Full nodes are the public RPC ingress. They shed stuck
        // transactions that would otherwise be re-gossiped to validators.
        let txpool_maintenance_handle = tokio::spawn(shutdown.track_task(
            "txpool maintenance task",
            outbe_txpool::maintain::maintain_outbe_pool(
            node.provider.clone(),
            node.pool.clone(),
            outbe_txpool::maintain::OutbePoolMaintainConfig {
                staleness_interval_secs: args.txpool_pending_staleness_secs,
                min_block_time: std::time::Duration::from_millis(
                    outbe_consensus::timing::MIN_BLOCK_TIME_MS,
                ),
                queued_lifetime: crate::configuration::OUTBE_TXPOOL_QUEUED_LIFETIME,
            },
        )));

        let equivocation_slasher_handle = if args.is_validator {
            evm_signer.map(|signer| crate::equivocation_slasher::spawn(
                node.clone(),
                signer,
                bridge.equivocation_evidence_mailbox().clone(),
                worker_shutdown_token.clone(),
            ))
        } else {
            None
        };

        outbe_consensus::validators::check_binary_version_compatibility(
            runtime_for_launcher.as_ref(),
            &node.provider,
            outbe_update::handlers::registry(),
        )?;

        if log_consensus_launch_mode(args.is_validator, args.upstream.is_some()) {
            let consensus_lifecycle = ConsensusThreadGuard::new(
                shutdown_token.clone(),
                thread::spawn(consensus_thread_fn),
            ).with_outcome(shutdown.clone());

            let _ = node_tx.send((
                node,
                args,
                finalization_notify,
                tee_lease_armed_rx,
                radicle_consensus,
                radicle_drained,
                runtime_for_consensus,
            ));

            let exit_cause = crate::shutdown::wait_for_launcher_exit(
                &shutdown,
                Some(&mut consensus_dead_rx),
                None,
            ).await;

            tracing::debug!(?exit_cause, "draining application before global execution shutdown");
            crate::shutdown::join_consensus_thread(consensus_lifecycle, &shutdown);
        } else {
            let _ = crate::shutdown::wait_for_launcher_exit(
                &shutdown,
                None,
                None,
            ).await;
        }

        crate::shutdown::drain_launcher_tasks(
            &worker_shutdown_token,
            &shutdown,
            crate::shutdown::LauncherDrainTasks {
                tee_lease_guard_handle,
                radicle_observer,
                tee_canary_handle,
                txpool_maintenance_handle,
                equivocation_slasher_handle,
            },
        ).await;

        Ok(())
        }.await;
                if let Err(error) = result {
                    // Enter Reth's normal graceful teardown even on launcher failure.
                    // The process result below retains the error. This is not success.
                    launcher_shutdown.record_failure(error);
                }
                Ok(())
            },
        )
    })
    .wrap_err("execution node failed");

    process_shutdown.finish(command_result)
}

fn runtime_config_for_command<C, Ext, SubCmd>(
    command: &reth_ethereum::cli::interface::Commands<C, Ext, SubCmd>,
) -> reth_ethereum::tasks::RuntimeConfig
where
    C: ChainSpecParser,
    Ext: clap::Args + std::fmt::Debug,
    SubCmd: clap::Subcommand + std::fmt::Debug,
{
    // Preserve the pool overrides normally applied by Reth's default CLI runner.
    match command {
        reth_ethereum::cli::interface::Commands::Node(command) => {
            reth_ethereum::tasks::RuntimeConfig::default().with_rayon(
                reth_ethereum::tasks::RayonConfig {
                    reserved_cpu_cores: command.engine.reserved_cpu_cores,
                    proof_storage_worker_threads: command.engine.storage_worker_count,
                    proof_account_worker_threads: command.engine.account_worker_count,
                    prewarming_threads: command.engine.prewarming_threads,
                    ..Default::default()
                },
            )
        }
        _ => reth_ethereum::tasks::RuntimeConfig::default(),
    }
}

fn build_outbe_execution(
    bridge: ConsensusExecutionBridge,
    evm_signer: Option<Arc<OutbeEvmSigner>>,
    shutdown: outbe_execution::shutdown::NodeShutdown,
    runtime: Arc<OutbeRuntime>,
    rpc_protection: outbe_execution::OutbeRpcProtectionConfig,
) -> OutbeNode {
    let pool_policy = Arc::clone(&runtime) as Arc<dyn TxPoolZeroFeePolicy>;
    let outbe_execution = match evm_signer {
        Some(signer) => OutbeNode::with_bridge_and_evm_signer(bridge, signer, pool_policy),
        None => OutbeNode::with_bridge(bridge, pool_policy),
    };
    outbe_execution
        .with_shutdown(shutdown)
        .with_runtime_host(runtime as Arc<dyn EvmRuntimeHost>)
        .with_rpc_protection(rpc_protection)
}

fn create_outbe_rpc_handler<P>(
    provider: Arc<P>,
    bridge: ConsensusExecutionBridge,
    (is_validator, is_follower): (bool, bool),
    reader: Arc<dyn OutbeRpcStateReader>,
) -> outbe_rpc::OutbeApiHandler<P> {
    if is_validator || is_follower {
        outbe_rpc::OutbeApiHandler::with_bridge(provider, bridge, reader)
    } else {
        outbe_rpc::OutbeApiHandler::new(provider, reader)
    }
}

fn install_selected_reth_identity(
    config: &mut LaunchConfig,
    args: &ConsensusArgs,
) -> eyre::Result<()> {
    let backend = args.reth_key_backend()?;
    if matches!(backend, outbe_consensus::bls::KeyBackend::Plaintext) {
        return Ok(());
    }
    let path = config.datadir().p2p_secret();
    if !path.is_file() {
        return Err(outbe_consensus::errors::BlsKeyError::MissingCustodyFile {
            path: path.display().to_string(),
        }
        .into());
    }
    let secret = outbe_consensus::bls::load_secp256k1_secret(&path, &backend)?;
    config.network.p2p_secret_key_hex = Some(alloy_primitives::B256::from(secret));
    Ok(())
}

/// Load the persistent validator BLS key before TEE onboarding.
///
/// Followers and keyless full nodes do not carry this key. Validator launches,
/// with or without `--upstream`, fail here when the file is missing or corrupt.
fn ensure_validator_bls_loaded(args: &ConsensusArgs) -> eyre::Result<()> {
    if !args.is_validator {
        return Ok(());
    }
    let path = args.signing_key.as_ref().ok_or(
        outbe_consensus::errors::BlsKeyError::MissingCustodyFile {
            path: "--consensus.signing-key".to_owned(),
        },
    )?;
    let backend = args.key_backend().wrap_err("invalid BLS key backend")?;
    outbe_consensus::validators::load_signing_key(path, &backend)
        .wrap_err("failed to load validator BLS signing key")?;
    Ok(())
}

/// Production launch seam: validator BLS, then `tee::prepare` on the same route.
async fn prepare_after_validator_bls(
    config: &LaunchConfig,
    args: &ConsensusArgs,
    node_data_dir: PathBuf,
    initial_tee_policy: &outbe_primitives::tee_attestation_v1::TeePolicyV1,
    cancellation: &tokio_util::sync::CancellationToken,
) -> eyre::Result<(
    Option<Arc<OutbeEvmSigner>>,
    outbe_consensus::validators::LocalTeeRuntimeIdentityV1,
    Option<crate::admission::LocalTeeAdmissionAnchorV1>,
    Option<crate::tee_supervisor::TeeLifecycleSupervisor>,
)> {
    ensure_validator_bls_loaded(args)?;
    tee::prepare(
        config,
        args,
        node_data_dir,
        initial_tee_policy,
        cancellation,
    )
    .await
}

#[cfg(feature = "test-hooks")]
pub async fn prepare_validator_for_test(
    config: &LaunchConfig,
    args: &ConsensusArgs,
    node_data_dir: PathBuf,
    initial_tee_policy: &outbe_primitives::tee_attestation_v1::TeePolicyV1,
    cancellation: &tokio_util::sync::CancellationToken,
) -> eyre::Result<()> {
    prepare_after_validator_bls(
        config,
        args,
        node_data_dir,
        initial_tee_policy,
        cancellation,
    )
    .await
    .map(|_| ())
}

fn needs_founding_lifecycle(args: &ConsensusArgs, has_signer: bool) -> bool {
    args.upstream.is_none() && has_signer
}

/// Stage the local lifecycle RPC from the launch inputs, regardless of operator HTTP.
pub(crate) fn founding_lifecycle_stager<O>(
    args: &ConsensusArgs,
    has_signer: bool,
    slot: Arc<std::sync::Mutex<Option<jsonrpsee::Methods>>>,
) -> impl FnOnce(jsonrpsee::RpcModule<()>, &O) -> eyre::Result<()>
where
    O: Clone + Into<jsonrpsee::Methods>,
{
    let founding_resident = needs_founding_lifecycle(args, has_signer);
    move |eth, outbe_rpc| store_founding_module(founding_resident, eth, outbe_rpc, &slot)
}

pub(crate) fn consensus_operating_mode(
    is_validator: bool,
) -> outbe_primitives::consensus::ConsensusOperatingMode {
    if is_validator {
        outbe_primitives::consensus::ConsensusOperatingMode::Verifier
    } else {
        outbe_primitives::consensus::ConsensusOperatingMode::Follower
    }
}

pub(crate) fn store_founding_module<O>(
    founding_resident: bool,
    eth: jsonrpsee::RpcModule<()>,
    outbe_rpc: &O,
    founding_slot: &std::sync::Mutex<Option<jsonrpsee::Methods>>,
) -> eyre::Result<()>
where
    O: Clone + Into<jsonrpsee::Methods>,
{
    if let Some(methods) = stage_founding_lifecycle_module(founding_resident, eth, outbe_rpc)? {
        *founding_slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(methods);
    }
    Ok(())
}

fn eth_module_selection() -> reth_rpc_server_types::RpcModuleSelection {
    reth_rpc_server_types::RpcModuleSelection::try_from_selection(["eth"])
        .expect("eth is a standard RPC module")
}

/// In-process eth + outbe module for a founding node. Operator HTTP is not used.
pub(crate) fn stage_founding_lifecycle_module<O>(
    founding_resident: bool,
    mut lifecycle: jsonrpsee::RpcModule<()>,
    outbe_rpc: &O,
) -> eyre::Result<Option<jsonrpsee::Methods>>
where
    O: Clone + Into<jsonrpsee::Methods>,
{
    if !founding_resident {
        return Ok(None);
    }
    use eyre::WrapErr as _;
    lifecycle
        .merge(outbe_rpc.clone())
        .map_err(eyre::Report::new)
        .wrap_err("lifecycle outbe merge failed")?;
    Ok(Some(lifecycle.into()))
}

fn log_consensus_launch_mode(is_validator: bool, has_upstream: bool) -> bool {
    if is_validator {
        info!("outbe node launched in VALIDATOR mode");
        true
    } else if has_upstream {
        info!("outbe node launched in FOLLOWER mode (--upstream)");
        true
    } else {
        info!("outbe node launched in FULL NODE mode - no consensus thread spawned");
        false
    }
}

#[cfg(test)]
mod bls_load_tests {
    use super::*;
    use clap::Parser;
    use commonware_math::algebra::Random;

    #[derive(Parser)]
    struct ArgsCli {
        #[command(flatten)]
        consensus: ConsensusArgs,
    }

    fn validator_args(signing_key: &std::path::Path, upstream: bool) -> ConsensusArgs {
        let mut command = vec![
            "test",
            "--validator",
            "--consensus.signing-key",
            signing_key.to_str().expect("utf8 path"),
        ];
        if upstream {
            command.extend(["--upstream", "http://upstream:8545"]);
        }
        ArgsCli::try_parse_from(command)
            .expect("validator args")
            .consensus
    }

    #[tokio::test]
    async fn corrupt_bls_fails_before_tee_prepare_with_and_without_upstream() {
        use std::sync::atomic::Ordering;
        let root = tempfile::tempdir().unwrap();
        let hex_path = root.path().join("signing-key.hex");
        std::fs::write(&hex_path, b"not-a-bls-key").unwrap();
        let bls_path = root.path().join("bad-bls.hex");
        std::fs::write(&bls_path, b"abcd").unwrap();
        let missing = root.path().join("missing-key.hex");
        let _ = crate::outbe_default_txpool_values().try_init();
        let config = reth_node_builder::NodeConfig::new(Arc::new(crate::ChainSpec::<
            crate::OutbeHeader,
        >::default()));
        let policy = outbe_primitives::tee_genesis_v1::initial_tee_policy_v1(
            outbe_primitives::tee_genesis_v1::InitialTeeProfileV1::NoAttestationDev,
            outbe_primitives::chain::DEVNET_CHAIN_ID,
            alloy_primitives::B256::repeat_byte(0x11),
        )
        .unwrap();
        let prepared = tee::PREPARE_ENTRIES.load(Ordering::SeqCst);
        let sent = tee::REGISTER_ENCLAVE_SENDS.load(Ordering::SeqCst);
        type PreservedCause = fn(&eyre::Report) -> bool;
        let cases: [(&std::path::Path, PreservedCause); 3] = [
            (&hex_path, |error| {
                error
                    .chain()
                    .any(|cause| cause.downcast_ref::<hex::FromHexError>().is_some())
            }),
            (&missing, |error| {
                error
                    .chain()
                    .any(|cause| cause.downcast_ref::<std::io::Error>().is_some())
            }),
            (&bls_path, |error| {
                error.chain().any(|cause| {
                    cause
                        .downcast_ref::<outbe_consensus::errors::BlsKeyError>()
                        .is_some()
                })
            }),
        ];
        for has_upstream in [false, true] {
            for (path, preserved) in cases {
                let args = validator_args(path, has_upstream);
                assert_eq!(args.upstream.is_some(), has_upstream);
                let error = match prepare_after_validator_bls(
                    &config,
                    &args,
                    root.path().to_path_buf(),
                    &policy,
                    &tokio_util::sync::CancellationToken::new(),
                )
                .await
                {
                    Err(error) => error,
                    Ok(_) => panic!("corrupt BLS must fail on the launch route"),
                };
                assert!(preserved(&error), "{error:?}");
            }
        }
        assert_eq!(tee::PREPARE_ENTRIES.load(Ordering::SeqCst), prepared);
        assert_eq!(tee::REGISTER_ENCLAVE_SENDS.load(Ordering::SeqCst), sent);
    }

    #[test]
    fn valid_bls_reaches_tee_prepare_and_followers_skip_the_key() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("signing-key.hex");
        let key = commonware_cryptography::bls12381::PrivateKey::random(
            rand_core_commonware::UnwrapErr(rand_commonware::rngs::SysRng),
        );
        outbe_consensus::bls::save_individual_key(
            &path,
            &key,
            &outbe_consensus::bls::KeyBackend::Plaintext,
        )
        .unwrap();
        let args = validator_args(&path, true);
        let mut prepared = false;
        (|| -> eyre::Result<()> {
            ensure_validator_bls_loaded(&args)?;
            prepared = true;
            Ok(())
        })()
        .unwrap();
        assert!(prepared);

        let mut follower = args.clone();
        follower.is_validator = false;
        follower.signing_key = None;
        follower.upstream = Some("http://upstream:8545".into());
        ensure_validator_bls_loaded(&follower).unwrap();
    }
}
