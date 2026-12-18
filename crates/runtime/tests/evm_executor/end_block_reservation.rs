// Unconditional reservation, phase cursor, pass ordering, and mid-block gas snapshot tests.

use super::*;
use outbe_primitives::system_tx::BlockExecutionStage;

#[test]
fn header_preparation_does_not_run_post_execution_or_enter_end_block_phase() {
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    );
    let mut state = state_with_active_proposer(OWNER);
    let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
    let mut executor = config.create_executor(evm, execution_ctx(None, Bytes::new()));
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::MidBlock);
    finalize_executor_header_artifacts(&mut executor, 0).unwrap();
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::MidBlock);
    assert!(executor.ethereum_post_execution_requests.is_none());
    assert!(executor.receipts().is_empty());
}

#[test]
fn genesis_with_hooks_completes_empty_begin_and_end_phases() {
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    );
    let mut state = state_with_active_proposer(OWNER);
    let evm = config.evm_with_env(&mut state, test_evm_env(0, REWARDS_ADDRESS));
    let mut ctx = execution_ctx(None, Bytes::new());
    ctx.execute_outbe_block_hooks = true;
    let mut executor = config.create_executor(evm, ctx);
    executor.apply_pre_execution_changes().unwrap();
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
    executor.apply_end_block_phase().unwrap();
    finalize_executor_header_artifacts(&mut executor, 0).unwrap();
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
    assert!(executor.receipts().is_empty());
    finalize_executor_header_artifacts(&mut executor, 0).unwrap();
    assert_eq!(executor.inner.inner.cumulative_gas_used, 0);
    let output = executor.finish().unwrap();
    assert_eq!(output.result.gas_used, 0);
    assert!(output.result.receipts.is_empty());
}

#[test]
fn reservation_admission_is_atomic_for_paid_and_synthetic_routes() {
    for block_number in [0, 1, 2] {
        for tx in [test_regular_tx(), test_oracle_submit_vote_tx()] {
            let tx = tx.try_into_recovered().unwrap();
            let signer = test_evm_signer();
            let config = OutbeEvmConfig::new(
                test_chain_spec(),
                std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
            )
            .with_evm_signer(signer.clone());
            let mut state = state_with_active_proposer_and_funded_account(OWNER, tx.signer());
            let evm = config.evm_with_env(&mut state, test_evm_env(block_number, REWARDS_ADDRESS));
            let mut ctx = execution_ctx(None, Bytes::new());
            ctx.proposer_evm_address = Some(signer.address());
            let mut executor = config.create_executor(evm, ctx);
            let block_gas_limit = executor.evm().block().gas_limit.saturating_to::<u64>();
            let used = block_gas_limit - tx.gas_limit() + 1;
            executor.inner.inner.cumulative_gas_used = used;
            let err = executor.execute_transaction(tx.clone()).unwrap_err();
            assert!(matches!(
                err,
                BlockExecutionError::Validation(
                    BlockValidationError::TransactionGasLimitMoreThanAvailableBlockGas { .. }
                )
            ));
            assert!(executor.receipts().is_empty());
            assert_eq!(executor.inner.inner.cumulative_gas_used, used);
            assert_eq!(executor.inner.inner.block_regular_gas_used, 0);
            assert_eq!(executor.inner.inner.block_state_gas_used, 0);
            assert_eq!(executor.zero_fee_soft_failures, 0);
            assert_eq!(executor.sponsored_gas_used, 0);
            assert_eq!(executor.current_block_validator_fees, U256::ZERO);
            assert_eq!(executor.current_block_burned_fees, U256::ZERO);
            assert_eq!(executor.body_tx_index, 0);
            assert!(executor.witness_state.is_none());
            assert_eq!(
                executor
                    .evm_mut()
                    .state_mut()
                    .account_info_untracked(&tx.signer())
                    .unwrap()
                    .unwrap()
                    .nonce,
                0
            );
            // The noncommitting adapter must reject before running the EVM, too.
            assert!(executor.execute_transaction_without_commit(tx).is_err());
            assert!(executor.receipts().is_empty());
        }
    }
}

#[test]
fn exact_capacity_commits_actual_gas_then_captures_end_phase_capacity() {
    for gas_limit in [21_000, 100_000] {
        let tx: TransactionSigned = TxEip1559 {
            chain_id: CHAIN_ID,
            nonce: 0,
            gas_limit,
            max_fee_per_gas: u128::from(MIN_PROTOCOL_BASE_FEE),
            max_priority_fee_per_gas: 0,
            to: TxKind::Call(Address::ZERO),
            value: U256::ZERO,
            input: Bytes::new(),
            access_list: Default::default(),
        }
        .into_signed(Signature::test_signature())
        .into();
        let tx = tx.try_into_recovered().unwrap();
        let signer = test_evm_signer();
        let config = OutbeEvmConfig::new(
            test_chain_spec(),
            std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
        )
        .with_evm_signer(signer.clone());
        let mut state = state_with_active_proposer_and_funded_account(OWNER, tx.signer());
        let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
        let mut ctx = execution_ctx(None, Bytes::new());
        ctx.execute_outbe_block_hooks = false;
        ctx.proposer_evm_address = Some(signer.address());
        let mut executor = config.create_executor(evm, ctx);
        let block_gas_limit = executor.evm().block().gas_limit.saturating_to::<u64>();
        let used = block_gas_limit - tx.gas_limit();
        executor.inner.inner.cumulative_gas_used = used;
        executor.execute_transaction(tx.clone()).unwrap();
        let actual_gas = used + 21_000;
        assert_eq!(executor.inner.inner.cumulative_gas_used, actual_gas);
        let receipts = executor.receipts().len();
        let body_index = executor.body_tx_index;
        executor.apply_end_block_phase().unwrap();
        assert_eq!(executor.receipts().len(), receipts + 5);
        assert_eq!(executor.body_tx_index, body_index + 5);
        assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
        executor.apply_end_block_phase().unwrap();
        assert_eq!(executor.receipts().len(), receipts + 5);
        assert_eq!(executor.body_tx_index, body_index + 5);
    }
}

#[test]
fn end_phase_uses_authoritative_counters_from_standalone_mid_block() {
    for hooks in [true, false] {
        let signer = test_evm_signer();
        let config = OutbeEvmConfig::new(
            test_chain_spec(),
            std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
        )
        .with_evm_signer(signer.clone());
        let mut state = CacheDB::new(EmptyDB::default());
        let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
        let mut ctx = execution_ctx(None, Bytes::new());
        ctx.execute_outbe_block_hooks = hooks;
        ctx.proposer_evm_address = Some(signer.address());
        let mut executor = config.create_executor(evm, ctx);
        assert_eq!(executor.fsm.stage(), BlockExecutionStage::MidBlock);
        executor.inner.inner.cumulative_gas_used = 18_000_000;
        executor.apply_end_block_phase().unwrap();
        assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
        assert_eq!(executor.receipts().len(), 5);
        executor.inner.inner.cumulative_gas_used =
            executor.evm().block().gas_limit.saturating_to::<u64>() + 1;
        assert!(executor.finish().is_err());
    }
}

#[test]
fn eip8037_reservation_preserves_regular_cap_and_full_state_admission() {
    let signer = test_evm_signer();
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    )
    .with_evm_signer(signer.clone());
    let mut state = CacheDB::new(EmptyDB::default());
    let mut env = test_evm_env(2, REWARDS_ADDRESS);
    env.version.features.insert(evm2::EvmFeatures::EIP8037);
    env.version.tx_gas_limit_cap = 16_000_000;
    let evm = config.evm_with_env(&mut state, env);
    let mut ctx = execution_ctx(None, Bytes::new());
    ctx.execute_outbe_block_hooks = false;
    ctx.proposer_evm_address = Some(signer.address());
    let mut executor = config.create_executor(evm, ctx);
    assert_eq!(executor.tx_gas_limit_cap(), 16_000_000);
    executor.inner.inner.block_regular_gas_used = 1;
    executor.inner.inner.block_state_gas_used = 18_000_000;
    assert_eq!(executor.accounted_block_gas(), 18_000_000);
    executor.apply_end_block_phase().unwrap();
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
}

#[test]
fn end_block_parity_proposer_vs_verifier_across_regimes() {
    let signer = test_evm_signer();
    let proposer = signer.address();
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    )
    .with_evm_signer(signer);

    for block_number in [0u64, 1, 2] {
        let mut proposer_state = state_with_active_proposer(proposer);
        let proposer_evm = config.evm_with_env(
            &mut proposer_state,
            test_evm_env(block_number, REWARDS_ADDRESS),
        );
        let mut proposer_ctx = execution_ctx(None, Bytes::new());
        proposer_ctx.execute_outbe_block_hooks = false;
        proposer_ctx.proposer_evm_address = Some(proposer);
        let mut proposer_exec = config.create_executor(proposer_evm, proposer_ctx);
        proposer_exec.apply_end_block_phase().unwrap();
        let staged = proposer_exec.take_staged_end_block_txs();
        for (step_index, tx) in staged.iter().enumerate() {
            let ordinal = outbe_primitives::system_tx::end_block_nonce_ordinal(
                u8::try_from(step_index).unwrap(),
            )
            .unwrap();
            assert_eq!(
                tx.tx().nonce(),
                outbe_primitives::system_tx::system_tx_nonce(block_number, ordinal).unwrap()
            );
            assert_eq!(
                SystemTx::decode(tx.tx().input()).unwrap(),
                SystemTx::EndBlock {
                    step_index: u8::try_from(step_index).unwrap()
                }
            );
        }

        if block_number < 2 {
            assert!(staged.is_empty());
            assert_eq!(proposer_exec.fsm.stage(), BlockExecutionStage::Completed);
            // Any end-block system tx submitted at Genesis or GenesisBootstrap must be rejected.
            let fake_call = config
                .build_end_system_tx(2, CHAIN_ID, proposer, SystemTx::EndBlock { step_index: 0 })
                .unwrap();
            let mut verifier_state = state_with_active_proposer(proposer);
            let verifier_evm = config.evm_with_env(
                &mut verifier_state,
                test_evm_env(block_number, REWARDS_ADDRESS),
            );
            let mut verifier_ctx = execution_ctx(None, Bytes::new());
            verifier_ctx.execute_outbe_block_hooks = false;
            verifier_ctx.proposer_evm_address = Some(proposer);
            let mut verifier_exec = config.create_executor(verifier_evm, verifier_ctx);
            assert!(verifier_exec.execute_transaction(fake_call).is_err());
        } else {
            assert_eq!(staged.len(), 5);
            let mut verifier_state = state_with_active_proposer(proposer);
            let verifier_evm = config.evm_with_env(
                &mut verifier_state,
                test_evm_env(block_number, REWARDS_ADDRESS),
            );
            let mut verifier_ctx = execution_ctx(None, Bytes::new());
            verifier_ctx.execute_outbe_block_hooks = false;
            verifier_ctx.proposer_evm_address = Some(proposer);
            let mut verifier_exec = config.create_executor(verifier_evm, verifier_ctx);
            for tx in staged {
                verifier_exec.execute_transaction(tx).unwrap();
            }
            assert_eq!(verifier_exec.receipts(), proposer_exec.receipts());
            assert_eq!(
                verifier_exec.inner.inner.cumulative_gas_used,
                proposer_exec.inner.inner.cumulative_gas_used
            );
            assert_eq!(verifier_exec.fsm.stage(), proposer_exec.fsm.stage());
        }
    }
}

#[test]
fn end_block_cursor_rejects_wrong_order_duplicate_or_mismatched_gas_limit() {
    let signer = test_evm_signer();
    let proposer = signer.address();
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    )
    .with_evm_signer(signer.clone());
    let mut state = state_with_active_proposer(proposer);
    let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
    let mut ctx = execution_ctx(None, Bytes::new());
    ctx.execute_outbe_block_hooks = false;
    ctx.proposer_evm_address = Some(proposer);
    let mut executor = config.create_executor(evm, ctx);

    // 1. GemFactory before NodFactory must fail with SystemTxPhaseMismatch.
    let premature_gem = config
        .build_end_system_tx(2, CHAIN_ID, proposer, SystemTx::EndBlock { step_index: 1 })
        .unwrap();
    let err = executor.execute_transaction(premature_gem).unwrap_err();
    assert!(err.to_string().contains("nod_factory"));

    // 2. NodFactory with non-zero gas_limit must fail with EndBlockGasLimitMismatch.
    let mut bad_unsigned = outbe_primitives::system_tx::build_unsigned_system_tx(
        outbe_primitives::system_tx::end_block_nonce_ordinal(0).unwrap(),
        2,
        CHAIN_ID,
        SystemTx::EndBlock { step_index: 0 }.encode().unwrap(),
    )
    .unwrap();
    bad_unsigned.gas_limit = 1;
    let bad_limit_nod = reth_primitives_traits::Recovered::new_unchecked(
        signer.sign_unsigned(bad_unsigned).unwrap(),
        proposer,
    );
    let err = executor.execute_transaction(bad_limit_nod).unwrap_err();
    assert!(err.to_string().contains("nod_factory"));

    // 3. Valid NodFactory transitions cursor to EndBlockGemFactory.
    let valid_nod = config
        .build_end_system_tx(2, CHAIN_ID, proposer, SystemTx::EndBlock { step_index: 0 })
        .unwrap();
    let nod_gas = executor
        .execute_transaction(valid_nod.clone())
        .unwrap()
        .tx_gas_used();
    assert_eq!(nod_gas, 0);
    assert_eq!(executor.fsm.end_cursor(), 1);

    // 4. Duplicate NodFactory when cursor is EndBlockGemFactory must fail.
    let err = executor.execute_transaction(valid_nod).unwrap_err();
    assert!(err.to_string().contains("gem_factory"));

    // 5. Remaining 4 EndBlock system txs transition cursor to EndBlock, and a duplicate is rejected.
    for (input, expected_cursor) in [
        (SystemTx::EndBlock { step_index: 1 }, 2),
        (SystemTx::EndBlock { step_index: 2 }, 3),
        (SystemTx::EndBlock { step_index: 3 }, 4),
        (SystemTx::EndBlock { step_index: 4 }, 5),
    ] {
        let tx = config
            .build_end_system_tx(2, CHAIN_ID, proposer, input)
            .unwrap();
        let gas = executor
            .execute_transaction(tx.clone())
            .unwrap()
            .tx_gas_used();
        assert_eq!(gas, 0);
        assert_eq!(executor.fsm.end_cursor(), expected_cursor);
        assert_eq!(
            executor.fsm.stage(),
            if expected_cursor == 5 {
                BlockExecutionStage::Completed
            } else {
                BlockExecutionStage::EndBlock
            }
        );
        if expected_cursor == 5 {
            assert!(executor.execute_transaction(tx).is_err());
        }
    }
}

#[test]
fn end_block_order_executes_interleaved_factory_passes_and_gem_expire_through_before_intex_and_credis(
) {
    use outbe_credis::{CloseQueue as CredisCloseQueue, CredisContract};
    use outbe_gemfactory::{schema::GemFactoryPosition, GemFactoryContract};
    use outbe_intex::SeriesId;
    use outbe_intexfactory::IntexFactoryContract;
    use outbe_oracle::schema::OracleContract;
    use outbe_promislimit::PromisLimitContract;
    use outbe_system_common::time::{timestamp_to_date_key, SECONDS_PER_DAY};

    outbe_chain_constants::initialize(None).unwrap();
    let signer = test_evm_signer();
    let proposer = signer.address();
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    )
    .with_evm_signer(signer);
    let block_ts = TEST_BLOCK_TIMESTAMP_BASE + 2;
    let expires_at = TEST_BLOCK_TIMESTAMP_BASE - SECONDS_PER_DAY;
    let expires_day = timestamp_to_date_key(expires_at);
    let expired_day = outbe_core_common::deadline_queue::deadline_day(expires_at).unwrap();
    let expired_capacity = U256::from(2_000_000u64);
    let stale_series = SeriesId::pack(20_240_101, *b"USD", b'U').unwrap();
    let stale_group = alloy_primitives::B256::repeat_byte(0x5c);

    struct TestExpiryQueue<'a, 's>(&'a GemFactoryContract<'s>);
    outbe_core_common::impl_deadline_queue!(TestExpiryQueue<u64> {
        root: expiry_tree_root,
        mid: expiry_tree_mid,
        leaf: expiry_tree_leaf,
        len: expiry_day_len,
        live: expiry_day_live,
        at: expiry_day_at,
        slot: expiry_entry_slot,
        deadline: expiry_deadline,
        sweep_day: expiry_sweep_day,
        cursor: expiry_cursor,
    });

    let mut state =
        state_with_active_validators_seeded(&[(proposer, dummy_pubkey(0xA2))], |storage| {
            seed_valid_tee_nodes(storage.clone(), &[proposer]);
            OracleContract::new(storage.clone())
                .utc_day_vwap_last_finalized
                .write(expires_day)
                .unwrap();
            // Seed IntexFactory call notice queue for OSIX (send_call_notices).
            let intex_factory = IntexFactoryContract::new(storage.clone());
            intex_factory.notify_head.write(0).unwrap();
            intex_factory.notify_tail.write(1).unwrap();
            intex_factory
                .notify_at
                .write(
                    &0,
                    outbe_intexfactory::call_notice::pack_call_notice(stale_series, expires_at),
                )
                .unwrap();
            // Seed the CredisFactory close queue in its close phase for OSCR (close_through).
            let credis = CredisContract::new(storage.clone());
            credis.call_sweep_day.write(expires_day).unwrap();
            credis.call_latest_day.write(expires_day).unwrap();
            credis.daily_phase.write(1).unwrap();
            outbe_core_common::deadline_queue::push_settlement(
                &CredisCloseQueue(&credis),
                stale_group,
                expires_at,
            )
            .unwrap();

            let gf = GemFactoryContract::new(storage);
            let pos = GemFactoryPosition {
                gem_factory_position_id: U256::from(1u64),
                owner: OWNER,
                source_series_id: stale_series,
                remaining_capacity_minor: expired_capacity,
                issued_at: expires_at - SECONDS_PER_DAY,
                expires_at,
            };
            gf.positions.create(&pos).unwrap();
            outbe_core_common::deadline_queue::push(
                &TestExpiryQueue(&gf),
                u64::from(expired_day) + 1,
                expires_at,
            )
            .unwrap();
            outbe_primitives::storage::indexed_list::IndexedList::new(
                gf.expiry_day_positions.list(&expired_day),
                gf.expiry_day_position_index.clone(),
            )
            .insert(pos.gem_factory_position_id)
            .unwrap();
            gf.expiry_day_capacity_minor
                .write(&expired_day, expired_capacity)
                .unwrap();
        });

    let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
    let mut ctx = execution_ctx(None, Bytes::new());
    ctx.execute_outbe_block_hooks = false;
    ctx.proposer_evm_address = Some(proposer);
    let mut executor = config.create_executor(evm, ctx);

    let read_ctx = BlockContext {
        block_gas_limit: 0,
        user_gas_used: 0,
        block_number: 2,
        timestamp: block_ts,
        chain_id: CHAIN_ID,
        genesis_hash: alloy_primitives::B256::ZERO,
        genesis_timestamp: block_ts,
        proposer,
        validators: vec![proposer],
    };

    // 1. OSND (NodFactory) executes first; GemFactory expired day is not yet swept.
    let nod_tx = config
        .build_end_system_tx(2, CHAIN_ID, proposer, SystemTx::EndBlock { step_index: 0 })
        .unwrap();
    executor.execute_transaction(nod_tx).unwrap();
    {
        let mut provider = outbe_primitives::storage::direct::DirectStorageProvider::new(
            executor.evm_mut().state_mut().overlay_db_mut(),
            read_ctx.clone(),
        );
        StorageHandle::enter(&mut provider, |storage| {
            let gf = GemFactoryContract::new(storage.clone());
            assert_eq!(
                gf.expiry_day_capacity_minor.read(&expired_day).unwrap(),
                expired_capacity,
                "after OSND alone, GemFactory expired day must not yet be swept"
            );
            assert_eq!(
                PromisLimitContract::new(storage).promis_limit().unwrap(),
                U256::ZERO
            );
        });
    }

    // 2. OSGM (GemFactory) executes second and runs phase 2 expire_through BEFORE OSIX and OSCR.
    let gem_tx = config
        .build_end_system_tx(2, CHAIN_ID, proposer, SystemTx::EndBlock { step_index: 1 })
        .unwrap();
    executor.execute_transaction(gem_tx).unwrap();
    assert_eq!(executor.fsm.end_cursor(), 2);
    {
        let mut provider = outbe_primitives::storage::direct::DirectStorageProvider::new(
            executor.evm_mut().state_mut().overlay_db_mut(),
            read_ctx.clone(),
        );
        StorageHandle::enter(&mut provider, |storage| {
            let gf = GemFactoryContract::new(storage.clone());
            assert_eq!(
                gf.expiry_day_capacity_minor.read(&expired_day).unwrap(),
                U256::ZERO,
                "immediately after OSGM (before OSIX and OSCR), GemFactory phase 2 expire_through must release expired day capacity"
            );
            assert_eq!(
                PromisLimitContract::new(storage).promis_limit().unwrap(),
                expired_capacity,
                "Promis reserve must receive released Gem capacity before OSIX and OSCR run"
            );
            assert!(
                gf.positions.get(U256::from(1u64)).unwrap().is_some(),
                "position deletion is deferred to OSGC (GemForfeit)"
            );
        });
    }

    // 3. OSIX (IntexFactory), OSCR (CredisFactory), and OSGC (GemForfeit) execute in order.
    for input in [
        SystemTx::EndBlock { step_index: 2 },
        SystemTx::EndBlock { step_index: 3 },
        SystemTx::EndBlock { step_index: 4 },
    ] {
        let tx = config
            .build_end_system_tx(2, CHAIN_ID, proposer, input)
            .unwrap();
        executor.execute_transaction(tx).unwrap();
    }
    assert_eq!(executor.fsm.stage(), BlockExecutionStage::Completed);
    assert_eq!(executor.receipts().len(), 5);
    assert!(executor
        .receipts()
        .iter()
        .all(|r| r.success && r.cumulative_gas_used == 0));
    {
        let mut provider = outbe_primitives::storage::direct::DirectStorageProvider::new(
            executor.evm_mut().state_mut().overlay_db_mut(),
            read_ctx,
        );
        StorageHandle::enter(&mut provider, |storage| {
            let intex_factory = IntexFactoryContract::new(storage.clone());
            assert_eq!(
                intex_factory.notify_tail.read().unwrap(),
                0,
                "OSIX (IntexFactory) must run send_call_notices and drain queued notices"
            );
            let credis = CredisContract::new(storage.clone());
            assert_eq!(
                credis.call_sweep_day.read().unwrap(),
                0,
                "OSCR (CredisFactory) must run close_through and finish the pinned sweep day"
            );
            assert_eq!(
                credis.called_group_slot.read(&stale_group).unwrap(),
                0,
                "OSCR (CredisFactory) close_through must drop the due close queue entry"
            );
            let gf = GemFactoryContract::new(storage);
            assert!(
                gf.positions.get(U256::from(1u64)).unwrap().is_none(),
                "OSGC (GemForfeit) must delete expired positions handed off by OSGM"
            );
        });
    }
}

#[test]
fn end_block_modules_and_detached_trace_observe_exact_mid_block_user_gas_snapshot() {
    let signer = test_evm_signer();
    let proposer = signer.address();
    let config = OutbeEvmConfig::new(
        test_chain_spec(),
        std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()),
    )
    .with_evm_signer(signer);
    let refund_contract = Address::with_last_byte(0xC9);
    // `PUSH1 0; PUSH1 0; SSTORE; STOP`: clearing non-zero slot 0 grants an SSTORE
    // gas refund (`refunded() > 0`), so `tx_gas_used() < total_gas_spent()`.
    let refund_code =
        Bytecode::new_legacy(Bytes::from_static(&[0x60, 0x00, 0x60, 0x00, 0x55, 0x00]));
    let seed_refund_contract = |state: &mut CacheDB<EmptyDB>| {
        state.insert_account_info(
            &refund_contract,
            AccountInfo {
                code_hash: refund_code.hash_slow(),
                code: Some(refund_code.clone()),
                ..Default::default()
            },
        );
        state.insert_account_storage(&refund_contract, &U256::ZERO, &U256::from(1));
    };
    let refund_tx = TxEip1559 {
        chain_id: CHAIN_ID,
        nonce: 0,
        gas_limit: 50_000,
        max_fee_per_gas: MIN_PROTOCOL_BASE_FEE as u128,
        max_priority_fee_per_gas: 0,
        to: TxKind::Call(refund_contract),
        value: U256::ZERO,
        input: Bytes::new(),
        access_list: Default::default(),
    }
    .into_signed(Signature::test_signature());
    let refund_tx: Recovered<TransactionSigned> = TransactionSigned::from(refund_tx)
        .try_into_recovered()
        .unwrap();
    let regular_tx = test_regular_tx().try_into_recovered().unwrap();

    for (tx, full_block, expect_refund) in [
        (regular_tx.clone(), false, false),
        (regular_tx, true, false),
        (refund_tx, false, true),
    ] {
        let mut state = state_with_active_proposer_and_funded_account(proposer, tx.signer());
        if expect_refund {
            seed_refund_contract(&mut state);
        }
        let evm = config.evm_with_env(&mut state, test_evm_env(2, REWARDS_ADDRESS));
        let mut ctx = execution_ctx(None, Bytes::new());
        ctx.execute_outbe_block_hooks = false;
        ctx.proposer_evm_address = Some(proposer);
        let mut executor = config.create_executor(evm, ctx);
        let block_gas_limit = executor.evm().block().gas_limit.saturating_to::<u64>();
        if full_block {
            executor.inner.inner.cumulative_gas_used = block_gas_limit - tx.gas_limit();
        }
        let gas_output = executor.execute_transaction(tx.clone()).unwrap();
        let expected_user_gas = executor.accounted_block_gas();
        if full_block {
            assert_eq!(expected_user_gas, block_gas_limit);
        } else if expect_refund {
            assert_eq!(expected_user_gas, gas_output.tx_gas_used());
        } else {
            assert_eq!(expected_user_gas, 21_000);
        }

        let _ = outbe_evm::executor::take_observed_runtime_block_contexts();
        executor.apply_end_block_phase().unwrap();
        let observed = outbe_evm::executor::take_observed_runtime_block_contexts();
        assert_eq!(
            observed.len(),
            5,
            "all 5 EndBlock modules must build a BlockRuntimeContext"
        );
        assert_end_block_contexts(&observed, block_gas_limit, expected_user_gas);
        drop(executor);

        // Also verify detached inspector replay freezes MidBlock user_gas_used across EndBlock txs.
        let mut trace_state = state_with_active_proposer_and_funded_account(proposer, tx.signer());
        if expect_refund {
            seed_refund_contract(&mut trace_state);
        }
        let parent_hash = B256::with_last_byte(0x52);
        let (preexec_ctx, _) =
            block_two_execution_ctx(Some(6), Bytes::new(), proposer, parent_hash);
        {
            let preexec_evm =
                config.evm_with_env(&mut trace_state, test_evm_env(2, REWARDS_ADDRESS));
            let mut temp_executor = config.create_executor(preexec_evm, preexec_ctx);
            super::with_phase1_verify_disabled(|| {
                temp_executor.apply_pre_execution_changes().unwrap();
            });
            let bundle = temp_executor.into_state();
            trace_state.commit_source(&BundleSource(&bundle));
        }
        if full_block {
            outbe_evm::executor::witness::record_detached_trace_user_gas(
                block_gas_limit - tx.gas_limit(),
            );
        }
        let mut trace_evm = config.evm_with_env(&mut trace_state, test_evm_env(2, REWARDS_ADDRESS));
        let user_tx_env = tx_env(&config, &tx);
        let traced_user = trace_evm
            .transact_with_inspector(&user_tx_env, &mut evm2::inspector::NoopInspector::default())
            .unwrap()
            .commit();
        assert!(traced_user.is_success());
        if expect_refund {
            assert!(
                traced_user.tx_gas_used() < traced_user.total_gas_spent,
                "post-refund tx_gas_used ({}) must be strictly less than gross total_gas_spent ({})",
                traced_user.tx_gas_used(),
                traced_user.total_gas_spent
            );
            assert_eq!(gas_output.tx_gas_used(), traced_user.tx_gas_used());
        }
        let _ = outbe_evm::executor::take_observed_runtime_block_contexts();
        for input in [
            SystemTx::EndBlock { step_index: 0 },
            SystemTx::EndBlock { step_index: 1 },
            SystemTx::EndBlock { step_index: 2 },
            SystemTx::EndBlock { step_index: 3 },
            SystemTx::EndBlock { step_index: 4 },
        ] {
            let end_tx = config
                .build_end_system_tx(2, CHAIN_ID, proposer, input)
                .unwrap();
            assert!(trace_evm
                .transact_with_inspector(
                    &tx_env(&config, &end_tx),
                    &mut evm2::inspector::NoopInspector::default(),
                )
                .unwrap()
                .commit()
                .is_success());
        }
        let traced_observed = outbe_evm::executor::take_observed_runtime_block_contexts();
        assert_eq!(traced_observed.len(), 5);
        assert_end_block_contexts(&traced_observed, block_gas_limit, expected_user_gas);
        if expect_refund {
            for observed_ctx in &traced_observed {
                assert_eq!(
                    observed_ctx.user_gas_used,
                    traced_user.tx_gas_used(),
                    "detached trace must record post-refund net tx_gas_used for EndBlock contexts"
                );
                assert!(
                    observed_ctx.user_gas_used < traced_user.total_gas_spent,
                    "detached trace must not record gross pre-refund total_gas_spent ({} vs {})",
                    observed_ctx.user_gas_used,
                    traced_user.total_gas_spent
                );
            }
        }
        outbe_evm::executor::witness::clear_detached_trace_witness();
    }
}

fn assert_end_block_contexts(
    observed: &[BlockContext],
    block_gas_limit: u64,
    expected_user_gas: u64,
) {
    for ctx in observed {
        assert_eq!(ctx.block_gas_limit, block_gas_limit);
        assert_eq!(ctx.user_gas_used, expected_user_gas);
        assert_eq!(
            ctx.remaining_block_gas(),
            block_gas_limit.saturating_sub(expected_user_gas)
        );
    }
}
