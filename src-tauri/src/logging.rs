//! 文件日志初始化（tracing）：`{config_dir}/logs/` 下按天滚动
//! `kimicodebar.log.YYYY-MM-DD`，最多保留最近 7 个文件。
//!
//! 默认 info 级，可用 `RUST_LOG` 环境变量覆盖（如 `RUST_LOG=debug`）。
//! 任何一步初始化失败都只退回 stderr，绝不 panic（日志不是关键路径）。

use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tracing_subscriber::EnvFilter;

#[cfg(test)]
mod queue_tests;

// 容量和原日志队列相同。待写入的行无需扩容，Box<[u8]> 只存地址和长度。
// None 排在已接收的行之后，只有释放守护时才入队。
const CAPACITY: usize = tracing_appender::non_blocking::DEFAULT_BUFFERED_LINES_LIMIT;
type Message = Option<Box<[u8]>>;

struct LogWriter(mpsc::SyncSender<Message>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = &'a Self;

    fn make_writer(&'a self) -> Self::Writer {
        self
    }
}

impl Write for &LogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        // 保留原有满载策略，调用方不等待磁盘和空位。
        let _ = self.0.try_send(Some(bytes.into()));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct LogGuard {
    stop: mpsc::SyncSender<Message>,
    drained: Mutex<mpsc::Receiver<()>>,
}

impl Drop for LogGuard {
    fn drop(&mut self) {
        // 仅守护销毁路径有界等待。与原线程一样，提交最多等 100 ms，排空最多等 1 s。
        let start = Instant::now();
        while let Err(error) = self.stop.try_send(None) {
            if !matches!(error, mpsc::TrySendError::Full(_))
                || start.elapsed() >= Duration::from_millis(100)
            {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Ok(done) = self.drained.get_mut() {
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
    }
}

fn queued(mut file: impl Write + Send + 'static) -> io::Result<(LogWriter, LogGuard)> {
    let (tx, rx) = mpsc::sync_channel::<Message>(CAPACITY);
    let (finished, drained) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("tracing-appender".to_owned())
        .spawn(move || {
            // 空闲时阻塞等待，有积压时逐条保序写入。每批结束刷写，单条失败仍继续。
            let mut next = rx.recv();
            while let Ok(Some(bytes)) = next {
                let written = file.write_all(&bytes).is_ok();
                drop(bytes);
                next = match rx.try_recv() {
                    Ok(msg) => Ok(msg),
                    Err(_) => {
                        if written {
                            let _ = file.flush();
                        }
                        rx.recv()
                    }
                };
            }
            // 退出时的瞬时刷写故障再试一次。永久故障不能循环占用线程。
            if file.flush().or_else(|_| file.flush()).is_ok() {
                let _ = finished.send(());
            } else {
                let _ = writeln!(io::stderr(), "Could not flush the log file");
            }
        })?;
    let guard = LogGuard {
        stop: tx.clone(),
        drained: Mutex::new(drained),
    };
    Ok((LogWriter(tx), guard))
}

/// 日志目录名（配置目录下）
const LOG_DIR_NAME: &str = "logs";
/// 日志文件名前缀（按天滚动后形如 kimicodebar.log.2026-07-26）
const LOG_FILE_PREFIX: &str = "kimicodebar.log";
/// 滚动文件保留个数（超出后最旧的被清理）
const MAX_LOG_FILES: usize = 7;

/// 让工作线程与进程同寿命。进程全局静态变量退出时不自动执行 Drop。
static LOG_GUARD: OnceLock<LogGuard> = OnceLock::new();

/// 初始化全局日志订阅者：文件按天滚动；失败时退回 stderr。
/// 进程内只应调用一次（setup 最先执行）。
pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    match file_writer() {
        Ok((writer, guard)) => {
            let _ = LOG_GUARD.set(guard);
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(writer)
                // 文件里不需要 ANSI 颜色转义
                .with_ansi(false)
                .init();
        }
        Err(e) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .init();
            tracing::warn!("日志文件初始化失败，退回 stderr: {e}");
        }
    }
}

/// 日志目录：`{config_dir}/logs`（config_dir 支持 KIMICODEBAR_CONFIG_DIR 覆盖）
pub fn log_dir() -> PathBuf {
    kimicodebar::storage::config_dir().join(LOG_DIR_NAME)
}

/// 构建按天滚动的文件 writer（保留最近 MAX_LOG_FILES 个）
fn file_writer() -> Result<(LogWriter, LogGuard), String> {
    let dir = log_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建日志目录失败: {e}"))?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .max_log_files(MAX_LOG_FILES)
        .build(&dir)
        .map_err(|e| format!("创建滚动日志文件失败: {e}"))?;
    queued(appender).map_err(|e| format!("启动日志写入线程失败: {e}"))
}
