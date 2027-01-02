//! What a running job tells the program that started it, and how that stops it.

use crate::error::{Result, bail};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Something that happened. The library never prints; install a handler with
/// [`Events::new`] to see these.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Event<'a> {
    /// Something needs attention, but the job goes on.
    Warning(&'a str),
    /// What is being done, and with which tools.
    Info(&'a str),
    /// A backup was removed or, in a dry run, would be.
    Removed(&'a str),
    /// Bytes read from the database, or written to it, a few times per second.
    Progress { bytes: u64, elapsed: Duration },
}

type Handler = dyn Fn(Event<'_>) + Send + Sync;

/// An optional [`Event`] handler; the default ignores everything.
///
/// The handler is called from several threads and should return quickly.
#[derive(Clone, Default)]
pub struct Events(Option<Arc<Handler>>);

impl Events {
    pub fn new(handler: impl Fn(Event<'_>) + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(handler)))
    }

    pub(crate) fn emit(&self, event: Event<'_>) {
        if let Some(handler) = &self.0 {
            handler(event);
        }
    }
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() {
            "Events(set)"
        } else {
            "Events(none)"
        })
    }
}

/// Stops a job from another thread. Clones stop the same job.
#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The job ends soon, with [`ErrorKind::Cancelled`](crate::ErrorKind::Cancelled),
    /// and leaves no unfinished backup.
    pub fn cancel(&self) {
        self.0.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Relaxed)
    }
}

/// What every part of a running job needs.
#[derive(Clone, Debug)]
pub(crate) struct Ctx {
    pub events: Events,
    pub cancel: Cancel,
    /// Nobody waits for the result any more.
    pub dropped: Cancel,
    pub deadline: Option<Instant>,
    progress: Arc<Meter>,
}

#[derive(Debug)]
struct Meter {
    start: Instant,
    bytes: AtomicU64,
    /// Milliseconds since `start`.
    last: AtomicU64,
}

impl Ctx {
    pub fn new(events: Events, cancel: Cancel, timeout: Option<Duration>) -> Self {
        let start = Instant::now();
        Self {
            events,
            cancel,
            dropped: Cancel::new(),
            deadline: timeout.map(|t| start + t),
            progress: Arc::new(Meter {
                start,
                bytes: AtomicU64::new(0),
                last: AtomicU64::new(0),
            }),
        }
    }

    pub fn warn(&self, text: impl AsRef<str>) {
        self.events.emit(Event::Warning(text.as_ref()));
    }

    pub fn info(&self, text: impl AsRef<str>) {
        self.events.emit(Event::Info(text.as_ref()));
    }

    pub fn elapsed(&self) -> Duration {
        self.progress.start.elapsed()
    }

    /// Fails if the job has to stop.
    pub fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() || self.dropped.is_cancelled() {
            bail!(Cancelled, "stopped");
        }
        if self.deadline.is_some_and(|d| Instant::now() > d) {
            bail!(Cancelled, "it took longer than the timeout");
        }
        Ok(())
    }

    /// Waits, unless the job has to stop.
    pub fn pause(&self, time: Duration) -> Result<()> {
        let until = Instant::now() + time;
        loop {
            self.check()?;
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(100)));
        }
    }

    /// Counts bytes, and fails if the job has to stop.
    pub fn advance(&self, bytes: usize) -> Result<()> {
        let done = self.progress.bytes.fetch_add(bytes as u64, Relaxed) + bytes as u64;
        let elapsed = self.elapsed();
        let now = elapsed.as_millis() as u64;
        let last = self.progress.last.load(Relaxed);
        if now >= last + 200 && self.progress.last.swap(now, Relaxed) == last {
            self.events.emit(Event::Progress {
                bytes: done,
                elapsed,
            });
        }
        self.check()
    }
}
