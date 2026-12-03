use super::*;

#[test]
fn cleanup_progress_does_not_change_the_next_auctions_gas_quote() {
    with_storage(|s| {
        open_clearing(&s, 100);
        relay_bids(&s, SRC_CHAIN, 100, 200);
        clear(&s);
        let before = runtime::clearing_run_gas(&s, NEXT_EMISSION_DAY, SRC_CHAIN).unwrap();
        assert!(holds_bids(&s, SRC_CHAIN, 100));
        crate::run_cleanup(s.clone()).unwrap();
        assert!(!holds_bids(&s, SRC_CHAIN, 100));
        assert_eq!(
            runtime::clearing_run_gas(&s, NEXT_EMISSION_DAY, SRC_CHAIN).unwrap(),
            before
        );
    });
}

#[test]
fn any_account_cleans_up_and_the_queue_view_counts_down() {
    use crate::precompile::{dispatch, IDesis};
    let anyone = Address::repeat_byte(0x5c);
    let queue = |s: &StorageHandle| {
        let answer = dispatch(
            s.clone(),
            &IDesis::desisCleanupQueueCall {}.abi_encode(),
            anyone,
            U256::ZERO,
        )
        .unwrap();
        let queue = IDesis::desisCleanupQueueCall::abi_decode_returns(&answer).unwrap();
        (queue.queuedDays, queue.nextDay)
    };
    with_storage(|s| {
        assert_eq!(queue(&s), (0, 0));
        open_clearing(&s, 100);
        relay_bids(&s, SRC_CHAIN, 100, 200);
        clear(&s);
        assert_eq!(queue(&s), (1, EMISSION_DAY.value()));
        dispatch(
            s.clone(),
            &IDesis::cleanupCall {}.abi_encode(),
            anyone,
            U256::ZERO,
        )
        .unwrap();
        assert!(!holds_bids(&s, SRC_CHAIN, 100));
        assert_eq!(queue(&s), (0, 0));
    });
}
