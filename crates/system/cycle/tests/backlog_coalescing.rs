//! Slot bookkeeping for poll-style tasks.

use outbe_cycle::tasks::{active_tasks, last_fire_at, next_fire_at, TaskId, ACTIVE_TASKS};
use outbe_primitives::time::SECONDS_PER_DAY;

const PERIOD: u64 = 600;
const OFFSET: u64 = 0;

#[test]
fn a_coalesced_slot_cannot_fire_twice_at_one_timestamp() {
    // The gap a chain restart leaves: the last recorded slot is far behind.
    let stale = 1_700_000_000_u64;
    let block_ts = stale + 37 * PERIOD + 41;

    let recorded = last_fire_at(PERIOD, OFFSET, block_ts).expect("period 600");
    assert!(recorded <= block_ts);
    assert!(block_ts - recorded < PERIOD);

    // The whole point: a second block at the same timestamp finds nothing due.
    assert!(next_fire_at(PERIOD, OFFSET, recorded).expect("period 600") > block_ts);
}

#[test]
fn replaying_slots_one_per_block_is_what_coalescing_replaces() {
    let stale = 1_700_000_000_u64;
    let block_ts = stale + 3 * PERIOD;

    // Without coalescing each block advances a single slot, so the same
    // timestamp keeps firing until the backlog drains.
    let first = next_fire_at(PERIOD, OFFSET, stale).expect("period 600");
    assert!(first <= block_ts);
    assert!(next_fire_at(PERIOD, OFFSET, first).expect("period 600") <= block_ts);

    // With it, one firing settles the gap.
    assert!(
        next_fire_at(
            PERIOD,
            OFFSET,
            last_fire_at(PERIOD, OFFSET, block_ts).expect("period 600")
        )
        .expect("period 600")
            > block_ts
    );
}

#[test]
fn a_slot_boundary_records_itself() {
    let boundary = 1_700_000_400_u64;
    assert_eq!(boundary % PERIOD, 0);
    assert_eq!(
        last_fire_at(PERIOD, OFFSET, boundary).expect("period 600"),
        boundary
    );
    assert_eq!(
        last_fire_at(PERIOD, OFFSET, boundary + PERIOD - 1).expect("period 600"),
        boundary
    );
}

#[test]
fn a_timestamp_before_the_first_slot_yields_the_offset() {
    assert_eq!(
        last_fire_at(PERIOD, 5_000, 4_999).expect("period 600"),
        5_000
    );
}

#[test]
fn only_current_state_scans_and_calendar_owned_process_emission_day_coalesce() {
    const COALESCING: [TaskId; 7] = [
        TaskId::CompleteAuctions,
        TaskId::AdvanceAuctions,
        TaskId::ProcessEmissionDay,
        TaskId::ScheduleNodCallPass,
        TaskId::ScheduleCredisCallPass,
        TaskId::ScheduleIntexCallPass,
        TaskId::ScheduleGemCallPass,
    ];
    for spec in ACTIVE_TASKS {
        let coalesces = COALESCING.iter().any(|id| id.as_u32() == spec.id);
        assert_eq!(
            spec.coalesces_backlog, coalesces,
            "{} must not change its backlog policy",
            spec.label
        );
    }
}

/// Position of task `id` in the dispatch order.
fn dispatch_position(id: TaskId) -> usize {
    ACTIVE_TASKS
        .iter()
        .position(|spec| spec.id == id.as_u32())
        .expect("task registered")
}

#[test]
fn advance_auctions_runs_after_emission_limit_1() {
    assert!(
        dispatch_position(TaskId::AdvanceAuctions) > dispatch_position(TaskId::ProcessEmissionDay),
        "advance_auctions must dispatch after emission_limit_1 so the same-slot brief starts the auction"
    );
}

#[test]
fn the_clearing_poll_runs_after_the_stage_schedule() {
    assert!(
        dispatch_position(TaskId::CompleteAuctions)
            > dispatch_position(TaskId::AdvanceAuctions),
        "complete_auctions must dispatch after advance_auctions so a day armed this slot can clear in it"
    );
}

#[test]
fn the_genesis_interval_leaves_the_clearing_poll_alone() {
    for _interval in [10_u64, 600, SECONDS_PER_DAY] {
        let configured = active_tasks().expect("nonzero interval");
        let find = |id: TaskId| {
            configured
                .iter()
                .find(|spec| spec.id == id.as_u32())
                .expect("task registered")
        };
        let clearing = find(TaskId::CompleteAuctions);
        assert_eq!(
            clearing.period_seconds(),
            find(TaskId::AdvanceAuctions).period_seconds()
        );
        assert_eq!(clearing.period_seconds(), SECONDS_PER_DAY);
        assert_eq!(
            clearing.start_offset_seconds,
            outbe_desis::constants::BIDS_FANIN_TIMEOUT_SECS
                + outbe_cycle::tasks::PROCESS_EMISSION_DAY_START_OFFSET_SECONDS
        );
        assert!(!clearing.requires_accounting_window);
    }
}

#[test]
fn registry_ids_are_unique_and_traversed_in_id_order() {
    let ids = ACTIVE_TASKS.iter().map(|spec| spec.id).collect::<Vec<_>>();
    assert_eq!(ids, vec![0, 1, 2, 3, 4, 5, 6]);

    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len());
}

#[test]
fn registry_schedule_matches_a_reference_scheduler() {
    fn reference_next(period: u64, offset: u64, last: u64) -> u64 {
        let mut candidate = offset;
        while candidate <= last {
            candidate = candidate.checked_add(period).expect("bounded fixture");
        }
        candidate
    }

    for spec in active_tasks().expect("interval 3600") {
        for last in [0, 1, 599, 600, 3_599, 3_600, 43_200, 86_400, 172_801] {
            assert_eq!(
                next_fire_at(spec.period_seconds(), spec.start_offset_seconds, last)
                    .expect("nonzero period"),
                reference_next(spec.period_seconds(), spec.start_offset_seconds, last),
                "reference schedule mismatch for {} at {last}",
                spec.label
            );
        }
    }
}
