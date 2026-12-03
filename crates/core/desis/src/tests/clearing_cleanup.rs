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
