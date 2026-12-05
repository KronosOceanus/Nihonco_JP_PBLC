use super::*;

fn status(prefix: bool, restart: bool, pending: usize) -> MemoryWorkStatus {
    MemoryWorkStatus {
        summary_privacy_revision: 0,
        prefix_summary_due: prefix,
        restart_summary_due: restart,
        auto_extract_pending: pending,
        extraction_in_flight: false,
        dropped_memory_turns: 0,
        generation: 0,
        auto_extract_epoch: 0,
    }
}

#[test]
fn prioritizes_foreground_and_triggers_prefix_and_auto_thresholds() {
    let now = Instant::now();
    let mut schedule = Schedule::default();
    let ready = status(true, true, 4);
    assert_eq!(schedule.next(&ready, None, now), Next::WaitForChange);
    assert_eq!(
        schedule.next(&ready, Some(now), now),
        Next::Run(Job::Prefix)
    );
    let mut auto = status(false, false, 4);
    assert_eq!(
        schedule.next(&auto, Some(now), now),
        Next::Run(Job::AutoExtract)
    );
    auto.extraction_in_flight = true;
    assert_eq!(schedule.next(&auto, Some(now), now), Next::WaitForChange);
    assert_eq!(
        schedule.next(&status(false, false, 0), Some(now), now),
        Next::WaitForChange
    );
}

fn model_error() -> ExtractionResult {
    Err(CoreError::Llm("mock unavailable".into()).into())
}

// Drive the production policy with a controlled clock and a mock model. Each dispatch
// completes before the next call. A repeated attempt at the same time fails the test.
fn dispatch_ready(
    schedule: &mut Schedule,
    status: &mut MemoryWorkStatus,
    idle: Instant,
    now: Instant,
    mut mock: impl FnMut(Job, &mut MemoryWorkStatus) -> ExtractionResult,
) -> Next {
    for _ in 0..4 {
        match schedule.next(status, Some(idle), now) {
            Next::Run(job) => {
                let result = mock(job, status);
                schedule.finish(job, &result, now);
            }
            waiting => return waiting,
        }
    }
    panic!("readmitted an unchanged job at the same instant");
}

#[test]
fn prefix_failures_allow_auto_at_threshold_and_restart_at_idle() {
    let idle = Instant::now();
    let mut schedule = Schedule::default();
    let mut state = status(true, true, 4);
    let mut calls = Vec::new();
    let mut mock = |job, state: &mut MemoryWorkStatus| {
        calls.push(job);
        match job {
            Job::Prefix => return model_error(),
            Job::Restart => state.restart_summary_due = false,
            Job::AutoExtract => state.auto_extract_pending = 0,
        }
        Ok(Outcome::Applied)
    };
    for (t, next) in [
        (0, 30),
        (30, 60),
        (59, 60),
        (60, 150),
        (150, 450),
        (450, 750),
    ] {
        assert_eq!(
            dispatch_ready(
                &mut schedule,
                &mut state,
                idle,
                idle + Duration::from_secs(t),
                &mut mock
            ),
            Next::WaitUntil(idle + Duration::from_secs(next))
        );
    }
    assert_eq!(
        calls,
        [
            Job::Prefix,
            Job::AutoExtract,
            Job::Prefix,
            Job::Restart,
            Job::Prefix,
            Job::Prefix
        ]
    );
}

#[test]
fn one_failing_idle_job_does_not_hold_the_tail_and_success_resets_only_itself() {
    let idle = Instant::now();
    let mut schedule = Schedule::default();
    let mut state = status(false, true, 2);
    let first = idle + IDLE_DELAY;
    assert_eq!(
        schedule.next(&state, Some(idle), idle),
        Next::WaitUntil(first)
    );
    let mut calls = Vec::new();
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, first, |job, _| {
            calls.push(job);
            model_error()
        }),
        Next::WaitUntil(first + RETRY_DELAYS[0])
    );
    let second = first + RETRY_DELAYS[0];
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, second, |job, state| {
            calls.push(job);
            if job == Job::Restart {
                state.restart_summary_due = false;
                Ok(Outcome::Applied)
            } else {
                model_error()
            }
        }),
        Next::WaitUntil(second + RETRY_DELAYS[1])
    );
    state.restart_summary_due = true;
    state.auto_extract_pending = 4;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, second, |job, _| {
            calls.push(job);
            model_error()
        }),
        Next::WaitUntil(second + RETRY_DELAYS[0])
    );
    assert_eq!(
        calls,
        [
            Job::Restart,
            Job::AutoExtract,
            Job::Restart,
            Job::AutoExtract,
            Job::Restart
        ]
    );
}

#[test]
fn stale_summary_is_parked_across_notifications_and_consent_changes_until_clear() {
    let idle = Instant::now();
    let mut now = idle + IDLE_DELAY;
    let mut schedule = Schedule::default();
    let mut state = status(false, true, 4);
    let mut calls = Vec::new();
    let mut mock = |job, state: &mut MemoryWorkStatus| {
        calls.push(job);
        match job {
            Job::Restart => Ok(Outcome::Invalidated),
            Job::AutoExtract => {
                state.auto_extract_pending = 0;
                Ok(Outcome::Applied)
            }
            Job::Prefix => {
                state.prefix_summary_due = false;
                Ok(Outcome::Applied)
            }
        }
    };
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, now, &mut mock),
        Next::WaitForChange
    );
    for _ in 0..100 {
        now += Duration::from_secs(60);
        assert_eq!(
            dispatch_ready(&mut schedule, &mut state, now - IDLE_DELAY, now, &mut mock),
            Next::WaitForChange
        );
    }
    state.auto_extract_epoch += 1;
    state.auto_extract_pending = 4;
    state.prefix_summary_due = true;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, now, &mut mock),
        Next::WaitForChange
    );
    state.generation += 1;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, idle, now, &mut mock),
        Next::WaitForChange
    );
    assert_eq!(
        calls,
        [
            Job::AutoExtract,
            Job::Restart,
            Job::Prefix,
            Job::AutoExtract,
            Job::Restart
        ]
    );
}

#[test]
fn epoch_resets_only_auto_and_clear_resets_all_backoffs() {
    let now = Instant::now();
    let mut schedule = Schedule::default();
    let mut state = status(true, false, 4);
    let mut calls = Vec::new();
    let mut fail = |job, _: &mut MemoryWorkStatus| {
        calls.push(job);
        model_error()
    };
    let wait = Next::WaitUntil(now + RETRY_DELAYS[0]);
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, now, now, &mut fail),
        wait
    );
    state.auto_extract_epoch += 1;
    state.auto_extract_pending = 0;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, now, now, &mut fail),
        wait
    );
    state.auto_extract_pending = 4;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, now, now, &mut fail),
        wait
    );
    state.generation += 1;
    assert_eq!(
        dispatch_ready(&mut schedule, &mut state, now, now, &mut fail),
        wait
    );
    assert_eq!(
        calls,
        [
            Job::Prefix,
            Job::AutoExtract,
            Job::AutoExtract,
            Job::Prefix,
            Job::AutoExtract
        ]
    );
}

#[test]
fn long_running_jobs_still_give_every_ready_kind_a_turn() {
    let idle = Instant::now();
    let mut now = idle + IDLE_DELAY;
    let mut schedule = Schedule::default();
    let state = status(true, true, 4);
    let mut calls = Vec::new();
    for _ in 0..6 {
        assert_eq!(schedule.next(&state, None, now), Next::WaitForChange);
        let Next::Run(job) = schedule.next(&state, Some(idle), now) else {
            panic!("expected a ready job")
        };
        calls.push(job);
        now += Duration::from_secs(301);
        schedule.finish(job, &model_error(), now);
    }
    assert_eq!(
        calls,
        [
            Job::Prefix,
            Job::AutoExtract,
            Job::Restart,
            Job::Prefix,
            Job::AutoExtract,
            Job::Restart
        ]
    );
}

#[test]
fn foreground_chat_during_slow_memory_request_keeps_its_own_admission() {
    tauri::async_runtime::block_on(async {
        let scheduler = Arc::new(MemoryScheduler::default());
        let initial_idle = scheduler.idle_since().unwrap();
        let (started, entered) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = scheduler.clone();
        let task = tauri::async_runtime::spawn(async move {
            worker
                .network_worker(move || {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(Some(()))
                })
                .await
                .unwrap()
        });
        entered.await.unwrap();
        let first = scheduler.foreground_chat();
        let second = scheduler.foreground_chat();
        assert!(!scheduler.admits_request(Some(initial_idle)));
        drop(first);
        assert!(scheduler.idle_since().is_none());
        drop(second);
        assert!(scheduler.idle_since().is_some());
        release.send(()).unwrap();
        assert_eq!(task.await.unwrap(), Some(()));
    });
}

#[test]
fn manual_click_waits_for_the_flight_then_owns_its_own_reservation() {
    tauri::async_runtime::block_on(async {
        let scheduler = MemoryScheduler::default();
        let automatic = scheduler.acquire_extraction(false).await.unwrap();
        let manual = scheduler.acquire_extraction(true);
        tokio::pin!(manual);
        tokio::select! {
            biased;
            _ = &mut manual => panic!("manual ran while automatic held the reservation"),
            _ = std::future::ready(()) => {},
        }
        drop(automatic);
        let leader = tokio::time::timeout(Duration::from_secs(1), manual).await.unwrap().unwrap();
        let background = scheduler.acquire_extraction(false);
        tokio::pin!(background);
        tokio::select! {
            biased;
            _ = &mut background => panic!("background overlapped the manual remainder"),
            _ = std::future::ready(()) => {},
        }
        drop(leader);
        assert!(tokio::time::timeout(Duration::from_secs(1), background).await.unwrap().is_none());
    });
}

#[test]
fn shutdown_discards_offline_result_without_waiting_for_network() {
    tauri::async_runtime::block_on(async {
        let scheduler = Arc::new(MemoryScheduler::default());
        let (started, entered) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let worker = scheduler.clone();
        let task = tauri::async_runtime::spawn(async move {
            worker
                .network_worker(move || {
                    started.send(()).unwrap();
                    wait.recv().unwrap();
                    Ok(Some(42))
                })
                .await
                .unwrap()
        });
        entered.await.unwrap();
        scheduler.shutdown();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap(),
            None
        );
        assert!(scheduler
            .network_worker::<()>(|| panic!("no request after exit"))
            .await
            .unwrap()
            .is_none());
        release.send(()).unwrap();
    });
}
