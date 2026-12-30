//! 阻塞型来源的隔离执行：独立线程 + 时间预算 + 同标签单飞。
//!
//! 额外扫描目录是 UNC 阻塞 IO、无超时——服务器睡眠/断网时 `exists()` / 目录枚举 / 读文件
//! 都可能卡住几十秒到几分钟。v1.12.0 把它们放在主扫描线程里，一个不可达目录就拖住
//! 全部本地来源，进而拖住刷新广播。现在每个这样的来源在独立线程里跑：
//! - 预算内完成 → 结果照常采用；
//! - 超预算 → 本轮按「超时」上报，该来源的既有游标原样保留（下轮从旧偏移续扫）；
//! - 迟到的线程结果**直接丢弃**（接收端已离开）：它属于上一轮，不得写进任何一轮的
//!   状态——这就是扫描侧的代次约束；
//! - 上一个同标签线程还没结束时不再启动新的：连续刷新不会积压阻塞任务。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

#[cfg(test)]
mod preparation_tests;

/// 同标签在飞登记表：标签 → 完成标志
static IN_FLIGHT: Mutex<Option<HashMap<String, Arc<AtomicBool>>>> = Mutex::new(None);

fn registry() -> std::sync::MutexGuard<'static, Option<HashMap<String, Arc<AtomicBool>>>> {
    IN_FLIGHT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 等待一个已启动任务的结局
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Isolated<T> {
    /// 预算内完成
    Done(T),
    /// 到点没结果：线程仍在跑（留待自然结束，结果丢弃）或已异常退出
    TimedOut,
}

/// 线程退出时清登记（panic 也保证执行）
struct ClearOnExit {
    label: String,
    flag: Arc<AtomicBool>,
}

impl Drop for ClearOnExit {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::SeqCst);
        // 仅当登记表里仍是本次条目时移除（防误删后继任务）
        let mut guard = registry();
        if let Some(map) = guard.as_mut() {
            if map
                .get(&self.label)
                .is_some_and(|registered| Arc::ptr_eq(registered, &self.flag))
            {
                map.remove(&self.label);
            }
        }
    }
}

/// 启动失败的原因
#[derive(Debug, PartialEq, Eq)]
pub(super) enum StartError {
    /// 上一个同标签任务仍在途（还没结束）：本轮不再启动新任务
    AlreadyRunning,
    /// 线程启动失败
    SpawnFailed,
}

/// 已启动、尚未等待的隔离任务。多个来源可以先全部启动、再共用一个截止时间等：
/// 整轮最多等一个预算，不随来源个数累加
pub(super) struct Pending<T> {
    rx: mpsc::Receiver<T>,
}

/// 在独立线程启动可能阻塞的 `job`，不等待
#[cfg(test)]
pub(super) fn start<T: Send + 'static>(
    label: &str,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<Pending<T>, StartError> {
    start_prepared(label, || job)
}

/// 先认领目录，再在调用线程准备游标。准备期间不持登记锁；
/// 只有独立的切片随任务进入可能超时的线程。
pub(super) fn start_prepared<T: Send + 'static, F: FnOnce() -> T + Send + 'static>(
    label: &str,
    prepare: impl FnOnce() -> F,
) -> Result<Pending<T>, StartError> {
    let flag = {
        let mut guard = registry();
        let map = guard.get_or_insert_with(HashMap::new);
        if map
            .get(label)
            .is_some_and(|running| !running.load(Ordering::SeqCst))
        {
            return Err(StartError::AlreadyRunning);
        }
        let flag = Arc::new(AtomicBool::new(false));
        map.insert(label.to_string(), flag.clone());
        flag
    };
    let (tx, rx) = mpsc::channel();
    let clear = ClearOnExit {
        label: label.to_string(),
        flag,
    };
    let job = prepare();
    let spawned = std::thread::Builder::new()
        .name("kcb-scan-isolated".to_string())
        .spawn(move || {
            let _clear = clear;
            let output = job();
            // 接收端可能已超时离开：发送失败 = 迟到结果，按代次约束丢弃
            let _ = tx.send(output);
        });
    match spawned {
        // JoinHandle 刻意丢弃：线程不join，结果只经通道送达，迟到即丢
        Ok(_) => Ok(Pending { rx }),
        // 闭包随启动失败被丢弃，其中的 ClearOnExit 会清掉登记
        Err(_) => Err(StartError::SpawnFailed),
    }
}

impl<T> Pending<T> {
    /// 等到 `deadline`：拿到结果 → Done；到点没结果（线程仍在跑）或线程提前退出
    /// （panic）→ TimedOut。迟到的结果随接收端一起丢弃
    pub(super) fn wait_until(self, deadline: Instant) -> Isolated<T> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(remaining) {
            Ok(output) => Isolated::Done(output),
            Err(_) => Isolated::TimedOut,
        }
    }
}

/// 测试探针：标签以 `prefix` 开头、仍在飞的任务数（并发跑的别的用例也占用登记表，
/// 只数自己的标签）
#[cfg(test)]
pub(super) fn in_flight_count_matching(prefix: &str) -> usize {
    registry().as_ref().map_or(0, |map| {
        map.iter()
            .filter(|(label, flag)| label.starts_with(prefix) && !flag.load(Ordering::SeqCst))
            .count()
    })
}
