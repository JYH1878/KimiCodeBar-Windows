//! Only the disposable dashboard's reads participate. Each new report
//! invalidates the previous report and its pages. The export and retention
//! paths never register a connection or acquire a permit here.
use super::{Choices, Dimension, Error, Filter, Overview, Page, Read, Result, Snapshot};
use chrono::Local;
use rusqlite::InterruptHandle;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{watch, Semaphore};

#[cfg(test)]
mod tests;

/// Leave room for a new report while its predecessor winds down. The five
/// independent selectors and the calls table can all page concurrently.
static REPORTS: Semaphore = Semaphore::const_new(2);
static PAGES: Semaphore = Semaphore::const_new(6);

type Handle = Mutex<Option<InterruptHandle>>;

struct Report {
    id: u64,
    end: watch::Sender<()>,
    readers: Vec<Weak<Handle>>,
}

impl Drop for Report {
    fn drop(&mut self) {
        // Wake tasks waiting for a permit before interrupting running SQL.
        self.end.send_replace(());
        for slot in self.readers.iter().filter_map(Weak::upgrade) {
            if let Some(handle) = &*slot.lock().unwrap() {
                handle.interrupt();
            }
        }
    }
}

#[derive(Default)]
struct State {
    current: Option<Report>,
    closed: bool,
}

#[derive(Default)]
pub struct Interactive(Mutex<State>);

struct Request {
    end: watch::Receiver<()>,
    handle: Arc<Handle>,
}

fn current(end: &watch::Receiver<()>) -> Result<()> {
    match end.has_changed() {
        Ok(false) => Ok(()),
        _ => Err(Error::Stale),
    }
}

impl Read<'_> {
    #[inline]
    pub(super) fn check(&self) -> Result<()> {
        self.end.as_ref().map_or(Ok(()), current)
    }
}

impl Interactive {
    pub fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.closed = true;
        state.current = None;
    }

    pub fn reload(&self) {
        self.0.lock().unwrap().current = None;
    }

    fn request(&self, id: u64, new_report: bool) -> Result<Request> {
        let mut state = self.0.lock().unwrap();
        if state.closed || id == 0 {
            return Err(Error::Stale);
        }
        if new_report {
            // IPC tasks can start in a different order than they were sent.
            if state.current.as_ref().is_some_and(|r| r.id >= id) {
                return Err(Error::Stale);
            }
            state.current = Some(Report {
                id,
                end: watch::channel(()).0,
                readers: Vec::new(),
            });
        }
        let report = state
            .current
            .as_mut()
            .filter(|r| r.id == id)
            .ok_or(Error::Stale)?;
        let handle = Arc::new(Mutex::new(None));
        report.readers.retain(|r| r.strong_count() != 0);
        report.readers.push(Arc::downgrade(&handle));
        Ok(Request {
            end: report.end.subscribe(),
            handle,
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        id: u64,
        filter: Filter,
        snapshot: Option<Snapshot>,
        work: impl FnOnce(Read<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let mut request = self.request(id, snapshot.is_none())?;
        let slots = if snapshot.is_none() { &REPORTS } else { &PAGES };
        let permit = tokio::select! {
            biased;
            _ = request.end.changed() => return Err(Error::Stale),
            available = slots.acquire() => available.map_err(|_| Error::Unavailable)?,
        };
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let result = (|| {
                current(&request.end)?;
                let path = super::super::state_file_path();
                let mut read = Read::new(&path, &filter, Local::now(), snapshot.as_ref())?;
                // The handle is for this read-only connection alone. Register
                // before checking again to close the cancel-before-attach race.
                *request.handle.lock().unwrap() = Some(read.db.get_interrupt_handle());
                read.end = Some(request.end.clone());
                read.check()?;
                work(read)
            })();
            current(&request.end)?;
            result
        })
        .await
        .map_err(|_| Error::Unavailable)?
    }

    pub async fn overview(&self, id: u64, filter: Filter) -> Result<Overview> {
        self.run(id, filter, None, |read| read.overview()).await
    }

    pub async fn page(
        &self,
        id: u64,
        filter: Filter,
        snapshot: Snapshot,
        offset: u32,
    ) -> Result<Page> {
        self.run(id, filter, Some(snapshot), move |read| read.page(offset))
            .await
    }

    pub async fn choices(
        &self,
        id: u64,
        filter: Filter,
        snapshot: Snapshot,
        dimension: Dimension,
        offset: u32,
    ) -> Result<Choices> {
        self.run(id, filter, Some(snapshot), move |read| {
            read.choices(dimension, offset)
        })
        .await
    }
}
