use super::*;
use std::time::Duration;

#[test]
fn ten_slow_sources_keep_their_deadline_and_skip_repeated_slices() {
    let prefix = format!("prepare-{}-", uuid::Uuid::new_v4());
    let mut releases = Vec::new();
    let mut pending = Vec::new();
    let mut prepared = 0;
    for n in 0..10 {
        let (tx, rx) = mpsc::channel::<()>();
        releases.push(tx);
        pending.push(
            start_prepared(&format!("{prefix}{n}"), || {
                prepared += 1;
                // Preparation is not under the registry mutex.
                assert_eq!(in_flight_count_matching(&prefix), n + 1);
                move || rx.recv_timeout(Duration::from_secs(10))
            })
            .unwrap(),
        );
    }
    let deadline = Instant::now() + Duration::from_millis(10);
    for job in pending {
        assert_eq!(job.wait_until(deadline), Isolated::TimedOut);
    }
    for n in 0..10 {
        let attempt = start_prepared(&format!("{prefix}{n}"), || {
            prepared += 1;
            || ()
        });
        assert_eq!(attempt.err(), Some(StartError::AlreadyRunning));
    }
    assert_eq!(prepared, 10);
    assert_eq!(in_flight_count_matching(&prefix), 10);
    for tx in releases {
        tx.send(()).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while in_flight_count_matching(&prefix) != 0 && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(in_flight_count_matching(&prefix), 0);
    let retry = start_prepared(&format!("{prefix}4"), || || 42).unwrap();
    assert_eq!(
        retry.wait_until(Instant::now() + Duration::from_secs(3)),
        Isolated::Done(42)
    );
}

#[test]
fn aborted_preparation_does_not_block_a_retry() {
    let label = format!("failed-{}", uuid::Uuid::new_v4());
    let failed = std::panic::catch_unwind(|| {
        let _ = start_prepared::<(), fn()>(&label, || panic!("synthetic preparation failure"));
    });
    assert!(failed.is_err());
    assert_eq!(in_flight_count_matching(&label), 0);
}
