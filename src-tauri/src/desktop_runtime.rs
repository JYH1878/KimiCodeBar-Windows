//! Bound the GUI's asynchronous workers on high-core hosts. The account
//! scheduler has four live slots. Scans, reports and exports continue using
//! Tokio's separate blocking pool with its default limit.
use std::sync::OnceLock;
use tokio::runtime::{Builder, Runtime};

const WORKERS: usize = 8;

fn desktop_pool(cores: usize, configured: bool) -> Option<Runtime> {
    if configured || cores <= WORKERS {
        return None;
    }
    Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .enable_all()
        .build()
        .ok()
}

// Called after both CLI exits, before the first Tauri builder or plugin.
// Tauri accepts a handle and needs its owner alive for the entire process.
pub(crate) fn install() {
    static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let cores = std::thread::available_parallelism().ok()?.get();
        let pool = desktop_pool(cores, std::env::var_os("TOKIO_WORKER_THREADS").is_some())?;
        tauri::async_runtime::set(pool.handle().clone());
        Some(pool)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_machines_and_explicit_configuration_keep_their_runtime() {
        for n in [1, 4, WORKERS] {
            assert!(desktop_pool(n, false).is_none());
        }
        assert!(desktop_pool(32, true).is_none());
    }

    #[test]
    fn blocking_work_does_not_consume_async_workers() {
        // A private runtime, never register a Tauri handle in the test process.
        let pool = desktop_pool(32, false).unwrap();
        assert_eq!(pool.metrics().num_workers(), WORKERS);
        pool.block_on(async {
            let (ready, mut started) = tokio::sync::mpsc::unbounded_channel();
            let mut releases = Vec::new();
            let mut tasks = Vec::new();
            for _ in 0..WORKERS {
                let (release, held) = std::sync::mpsc::channel();
                releases.push(release);
                let ready = ready.clone();
                tasks.push(tokio::task::spawn_blocking(move || {
                    ready.send(()).unwrap();
                    held.recv_timeout(std::time::Duration::from_secs(15))
                        .unwrap();
                }));
            }
            drop(ready);
            for _ in &tasks {
                started.recv().await.unwrap();
            }
            let mut polls = tokio::task::JoinSet::new();
            for _ in 0..4 {
                polls.spawn(async { tokio::task::yield_now().await });
            }
            for _ in 0..4 {
                polls.join_next().await.unwrap().unwrap();
            }
            for release in releases {
                release.send(()).unwrap();
            }
            for task in tasks {
                task.await.unwrap();
            }
        });
    }
}
