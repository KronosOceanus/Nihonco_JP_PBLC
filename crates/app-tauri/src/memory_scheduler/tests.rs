use super::*;

fn status(prefix: bool, restart: bool, pending: usize) -> MemoryWorkStatus {
    MemoryWorkStatus {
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
    let retry = Retry::default();
    let ready = status(true, true, 4);
    assert_eq!(next_job(&ready, None, &retry, now), Next::WaitForChange);
    assert_eq!(
        next_job(&ready, Some(now), &retry, now),
        Next::Run(Job::Prefix)
    );
    let mut auto = status(false, false, 4);
    assert_eq!(
        next_job(&auto, Some(now), &retry, now),
        Next::Run(Job::AutoExtract)
    );
    auto.extraction_in_flight = true;
    assert_eq!(next_job(&auto, Some(now), &retry, now), Next::WaitForChange);
    assert_eq!(
        next_job(&status(false, false, 0), Some(now), &retry, now),
        Next::WaitForChange
    );
}

#[test]
fn waits_sixty_seconds_for_restart_and_tail_and_backs_off_after_failures() {
    let last_chat = Instant::now();
    let mut retry = Retry::default();
    let restart = status(false, true, 1);
    let tail = status(false, false, 3);
    let deadline = last_chat + Duration::from_secs(60);
    for due in [&restart, &tail] {
        assert_eq!(
            next_job(
                due,
                Some(last_chat),
                &retry,
                deadline - Duration::from_secs(1)
            ),
            Next::WaitUntil(deadline)
        );
    }
    assert_eq!(
        next_job(&restart, Some(last_chat), &retry, deadline),
        Next::Run(Job::Restart)
    );
    assert_eq!(
        next_job(&tail, Some(last_chat), &retry, deadline),
        Next::Run(Job::AutoExtract)
    );

    let mut now = deadline;
    for seconds in [30, 120, 300, 300] {
        retry.fail(now);
        let until = now + Duration::from_secs(seconds);
        assert_eq!(
            next_job(&status(true, true, 6), Some(now), &retry, now),
            Next::WaitUntil(until)
        );
        assert_eq!(
            next_job(&status(true, true, 6), Some(now), &retry, until),
            Next::Run(Job::Prefix)
        );
        now = until;
    }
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
