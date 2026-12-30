// 使用实际日志队列。内存接收端可以独立制造阻塞、短写和错误。
use super::queued;
use std::io::{self, Write};
use std::sync::mpsc;
use std::time::Duration;
use tracing_subscriber::fmt::MakeWriter;

const WAIT: Duration = Duration::from_secs(5);

#[test]
fn preserves_original_capacity_order_and_shutdown() {
    struct Gate {
        ready: mpsc::Sender<()>,
        resume: mpsc::Receiver<()>,
        done: mpsc::Sender<usize>,
        count: usize,
    }

    impl Write for Gate {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.count == 0 {
                self.ready.send(()).unwrap();
                self.resume.recv_timeout(WAIT).unwrap();
            }
            assert_eq!(bytes, self.count.to_le_bytes());
            self.count += 1;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.done.send(self.count).unwrap();
            Ok(())
        }
    }

    let (ready, entered) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let (done, flushed) = mpsc::channel();
    let (writer, guard) = queued(Gate {
        ready,
        resume,
        done,
        count: 0,
    })
    .unwrap();
    let mut out = writer.make_writer();
    out.write_all(&0usize.to_le_bytes()).unwrap();
    entered.recv_timeout(WAIT).unwrap();
    // One in the sink, exactly the original limit waiting, then one excess.
    let capacity = tracing_appender::non_blocking::DEFAULT_BUFFERED_LINES_LIMIT;
    for i in 1..=capacity + 1 {
        out.write_all(&i.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
    assert!(flushed.try_recv().is_err());
    release.send(()).unwrap();
    drop(guard);
    assert_eq!(flushed.try_recv().unwrap(), capacity + 1);
}

#[test]
fn handles_partial_writes_and_resumes_after_io_errors() {
    struct Intermittent(mpsc::Sender<Vec<u8>>, Vec<u8>, bool);

    impl Write for Intermittent {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes == b"rejected" {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let count = 2.min(bytes.len());
            self.1.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            let _ = self.0.send(std::mem::take(&mut self.1));
            if !std::mem::replace(&mut self.2, true) {
                return Err(io::ErrorKind::Other.into());
            }
            Ok(())
        }
    }

    let (tx, rx) = mpsc::channel();
    let (writer, guard) = queued(Intermittent(tx, Vec::new(), false)).unwrap();
    let mut out = writer.make_writer();
    out.write_all(b"rejected").unwrap();
    out.write_all(b"first").unwrap();
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), b"first");
    out.write_all(b"next").unwrap();
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), b"next");
    drop(guard);
}

#[test]
fn retries_a_transient_final_flush_before_signalling_completion() {
    struct Interrupted(mpsc::Sender<usize>, usize);

    impl Write for Interrupted {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.1 += 1;
            if self.1 == 1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.0.send(self.1).unwrap();
            Ok(())
        }
    }

    let (tx, rx) = mpsc::channel();
    let (writer, guard) = queued(Interrupted(tx, 0)).unwrap();
    drop(writer);
    drop(guard);
    assert_eq!(rx.try_recv().unwrap(), 2);
}
