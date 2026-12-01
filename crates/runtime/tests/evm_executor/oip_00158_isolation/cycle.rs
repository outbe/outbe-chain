use super::*;
use outbe_desis::{AuctionStage, DesisContract};
use outbe_system_common::time::EmissionDate;

#[test]
fn desis_cleanup_runs_in_a_success_receipt_but_corrupt_cleanup_rejects_block() {
    let day = EmissionDate::new(20_231_113);
    for corrupt in [false, true] {
        let config = config(Failure::None);
        let mut state = seeded(|storage| {
            let desis = DesisContract::new(storage);
            if corrupt {
                desis.cleanup_tail.write(20_240_101).unwrap();
            } else {
                desis
                    .auction_stage
                    .write(&day, AuctionStage::Completed as u8)
                    .unwrap();
                desis.queue_intake_cleanup(day).unwrap();
            }
        });
        let (ctx, begin) = context(&config);
        let evm = config.evm_with_env(&mut state, test_evm_env(BLOCK, REWARDS_ADDRESS));
        let mut executor = config.create_executor(evm, ctx);
        with_phase1_verify_disabled(|| executor.apply_pre_execution_changes()).unwrap();
        let read_ctx = executor.block_context(
            BLOCK,
            TEST_BLOCK_TIMESTAMP_BASE + BLOCK,
            test_evm_signer().address(),
        );
        for tx in begin {
            let phase = SystemTx::decode(tx.tx().input().as_ref()).unwrap();
            let desis = outbe_runtime::BLOCK_ORDER.step_name_or_stage(&phase) == "desis_outbox";
            let before = executor.receipts().len();
            let outcome = executor.execute_transaction(tx);
            if desis && corrupt {
                let error = outcome.expect_err("InvalidCleanupState must reject block");
                assert!(
                    error.to_string().contains("invalid intake cleanup state"),
                    "{error}"
                );
                assert_eq!(executor.receipts().len(), before);
                break;
            }
            outcome.unwrap();
            if desis {
                let receipt = &executor.receipts()[before];
                assert!(receipt.success);
                assert_eq!(receipt.cumulative_gas_used, 0);
            }
        }
        if !corrupt {
            executor.apply_end_block_phase().unwrap();
            finalize_executor_header_artifacts(&mut executor, 0).unwrap();
            let output = executor.finish().unwrap();
            state.commit_source(&BundleSource(&output.state));
        } else {
            drop(executor);
        }
        let mut provider = DirectStorageProvider::new(&mut state, read_ctx);
        StorageHandle::enter(&mut provider, |storage| {
            let desis = DesisContract::new(storage);
            assert_eq!(desis.cleanup_head.read().unwrap(), 0);
            if corrupt {
                assert_eq!(desis.cleanup_tail.read().unwrap(), 20_240_101);
            } else {
                assert_eq!(desis.cleanup_tail.read().unwrap(), 0);
                assert_eq!(desis.cleanup_pending.read(&day).unwrap(), 2);
            }
        });
    }
}
