//! The re-index of an edited Markdown file, off the hook worker.
//!
//! A new memory file rescans its source and rebuilds the memory tree, which
//! takes seconds; run on the worker that answers hooks, it held every hook
//! queued behind it. [`Reindexer`] owns a thread with its own index store,
//! fed paths through a channel: a path sent twice before the thread gets to
//! it is indexed once, and an answer never waits on it. A failure comes back
//! through [`Reindexer::errors`] for the hook state to report. The thread
//! starts with the server (opening its store and loading the tree encoder
//! behind a panic guard), and dropping the [`Reindexer`] drains what is
//! queued and owed, then joins it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::hooks::StoreOpener;
use crate::store::Store;

/// How long a path another writer's lock refused waits before the next try.
const RETRY: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 500 });
/// How long `settle` waits for progress before it gives up.
const SETTLE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 2_000 } else { 60_000 });
/// Tries before a locked path is reported.
const TRIES: u32 = 20;

/// Paths sent and not yet done (a path owed a retry is not done), with a
/// condvar for [`Reindexer::settle`].
type Open = Arc<(Mutex<usize>, Condvar)>;

/// What the thread does for a path.
pub type Job = Box<dyn Fn(&mut Store, &str) -> Result<()> + Send>;

/// A thread that re-indexes the Markdown files it is sent.
pub struct Reindexer {
    tx: Option<Sender<String>>,
    errors: Receiver<(String, Error)>,
    open: Open,
    thread: Option<JoinHandle<()>>,
}

impl Reindexer {
    /// Starts the thread. It opens its store with `opener` and loads the
    /// memory tree's encoder at once, so the first write finds both ready.
    pub fn spawn(opener: StoreOpener) -> Reindexer {
        Reindexer::spawn_with(opener, Box::new(reindex))
    }

    /// [`Reindexer::spawn`] with another job per path (tests).
    #[doc(hidden)]
    pub fn spawn_with(opener: StoreOpener, job: Job) -> Reindexer {
        let (tx, rx) = channel::<String>();
        let (etx, errors) = channel();
        let open: Open = Arc::new((Mutex::new(0), Condvar::new()));
        let done = open.clone();
        let spawned = std::thread::Builder::new().name("atlas-reindex".into()).stack_size(16 << 20).spawn(move || run(&opener, &job, &rx, &etx, &done));
        let thread = match spawned {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("atlas reindex thread: {e}");
                None
            }
        };
        Reindexer { tx: Some(tx), errors, open, thread }
    }

    /// Queues `path`. Never blocks.
    pub fn send(&self, path: &str) {
        if let Ok(mut n) = self.open.0.lock() {
            *n += 1;
        }
        if self.tx.as_ref().is_none_or(|tx| tx.send(path.to_string()).is_err()) {
            finish(&self.open, 1);
        }
    }

    /// The failures since the last call, as (path, error).
    pub fn errors(&self) -> Vec<(String, Error)> {
        self.errors.try_iter().collect()
    }

    /// Waits until everything sent is indexed, retries owed included (tests).
    /// False when it gave up: a minute in all (2 s in tests), or a poisoned lock.
    /// One bounded wait, so no mutation of its result can turn it into a
    /// wait without end (a loop on "no progress" could).
    pub fn settle(&self) -> bool {
        let (m, cv) = &*self.open;
        let Ok(n) = m.lock() else { return false };
        cv.wait_timeout_while(n, SETTLE_WAIT, |n| *n > 0).is_ok_and(|(n, _)| *n == 0)
    }
}

impl Drop for Reindexer {
    /// A clean shutdown: the thread finishes what is queued and owed (a tree
    /// rebuild is not cut off mid-write), then is joined.
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn finish(open: &Open, n: usize) {
    if let Ok(mut c) = open.0.lock() {
        *c = c.saturating_sub(n);
        open.1.notify_all();
    }
}

/// A path not yet done: the sends it stands for, and the tries a lock refused.
#[derive(Default)]
struct Due {
    sends: usize,
    tries: u32,
}

fn run(opener: &StoreOpener, job: &Job, rx: &Receiver<String>, etx: &Sender<(String, Error)>, done: &Open) {
    // Opened and warmed before the first message; a panic there leaves the
    // store to be opened again per path.
    let mut store: Option<Store> = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        opener().ok().map(|mut s| {
            s.warm_memory_tree();
            s
        })
    }))
    .unwrap_or_else(|_| {
        eprintln!("atlas reindex: start-up panicked");
        None
    });
    let mut due: BTreeMap<String, Due> = BTreeMap::new();
    let mut closed = false;
    loop {
        if due.is_empty() {
            if closed {
                return;
            }
            match rx.recv() {
                Ok(p) => due.entry(p).or_default().sends += 1,
                Err(_) => return,
            }
        } else if closed {
            std::thread::sleep(RETRY);
        } else {
            match rx.recv_timeout(RETRY) {
                Ok(p) => due.entry(p).or_default().sends += 1,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => closed = true,
            }
        }
        // A path owed again and sent again is one.
        for p in rx.try_iter() {
            due.entry(p).or_default().sends += 1;
        }
        for (path, mut d) in std::mem::take(&mut due) {
            if store.is_none() {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(opener)).unwrap_or_else(|_| Err(Error::Db("re-index store open panicked".into()))) {
                    Ok(s) => store = Some(s),
                    Err(e) => {
                        let _ = etx.send((path, e));
                        finish(done, d.sends);
                        continue;
                    }
                }
            }
            let Some(s) = store.as_mut() else { continue };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(s, &path))).unwrap_or_else(|_| Err(Error::Db("re-index panicked".into())));
            match result {
                Err(e) if e.is_busy() && d.tries + 1 < TRIES => {
                    d.tries += 1;
                    due.insert(path, d);
                }
                Err(e) => {
                    let _ = etx.send((path, e));
                    finish(done, d.sends);
                }
                Ok(()) => finish(done, d.sends),
            }
        }
    }
}

/// Re-indexes one Markdown file: a vault holding it is rescanned, and a
/// source holding it.
///
/// # Errors
///
/// As [`Store::rescan`] and [`Store::rescan_sources`].
pub fn reindex(store: &mut Store, path: &str) -> Result<()> {
    // Compared canonical: a root may be stored in another spelling
    // (`\\?\`, case, separators, a link) than the tool wrote the path in.
    let p = crate::project::path_key(Path::new(path));
    let under = |root: &Path| crate::project::key_within(&p, &crate::project::path_key(root));
    if store.vaults().all().iter().any(|v| under(&v.root)) {
        store.rescan()?;
    }
    let names: Vec<String> = store.sources().iter().filter(|s| under(&s.root)).map(|s| s.name.clone()).collect();
    if !names.is_empty() {
        let only: Vec<&str> = names.iter().map(String::as_str).collect();
        store.rescan_sources(Some(&only))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn opener(dir: &Path) -> StoreOpener {
        let db = dir.join("i.sqlite");
        let v = dir.to_path_buf();
        Box::new(move || Store::open(&db, crate::paths::Vaults::new(&[("v".to_string(), v.clone())])?))
    }

    fn temp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("atlas-reindex-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_job_in_progress_never_blocks_the_sender_and_repeated_paths_coalesce() {
        let d = temp("coalesce");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        // The job waits for the test's go: a sender that waited on it would hang here.
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let job: Job = Box::new(move |_, _| {
            r2.fetch_add(1, Ordering::SeqCst);
            let _ = gate.lock().map(|g| g.recv());
            Ok(())
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        for _ in 0..6 {
            r.send("a.md");
        }
        drop(go);
        assert!(r.settle(), "settle gave up");
        let n = runs.load(Ordering::SeqCst);
        assert!((1..=2).contains(&n), "six sends of one path ran {n} times");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failing_job_is_reported() {
        let d = temp("fail");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        let job: Job = Box::new(move |_, p| {
            r2.fetch_add(1, Ordering::SeqCst);
            Err(Error::Db(format!("boom {p}")))
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("b.md");
        assert!(r.settle(), "settle gave up");
        assert_eq!(runs.load(Ordering::SeqCst), 1, "an error that is not a lock is not retried");
        let e = r.errors();
        assert_eq!(e.len(), 1);
        assert!(e[0].0 == "b.md" && e[0].1.to_string().contains("boom b.md"), "{e:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn queued_retries_are_not_dropped_at_shutdown() {
        let d = temp("drain");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        // The first try finds another writer's lock; the retry is owed when the owner goes.
        let job: Job = Box::new(move |_, _| if r2.fetch_add(1, Ordering::SeqCst) == 0 { Err(Error::Db("database is locked".into())) } else { Ok(()) });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("c.md");
        drop(r);
        assert_eq!(runs.load(Ordering::SeqCst), 2, "the owed retry was dropped");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn settle_waits_for_an_owed_retry() {
        let d = temp("settle-owed");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        let job: Job = Box::new(move |_, _| if r2.fetch_add(1, Ordering::SeqCst) == 0 { Err(Error::Db("database is locked".into())) } else { Ok(()) });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("d.md");
        assert!(r.settle(), "settle gave up");
        assert_eq!(runs.load(Ordering::SeqCst), 2, "settle returned with a retry owed");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Stack the job uses: 64 frames of 64 KiB, 4 MiB in all.
    fn deep(n: usize) -> u8 {
        let buf = std::hint::black_box([n as u8; 64 << 10]);
        if n == 0 { buf[7] } else { deep(n - 1).wrapping_add(std::hint::black_box(buf[n % 1024])) }
    }

    /// the_job_runs_on_a_deep_stack: a tree rebuild recurses deeply, so the
    /// thread gets 16 MiB, not the platform's minimum (a smaller stack
    /// overflows here and aborts the test binary).
    #[test]
    fn the_job_runs_on_a_deep_stack() {
        let d = temp("stack");
        let ran = Arc::new(AtomicUsize::new(0));
        let r2 = ran.clone();
        let job: Job = Box::new(move |_, _| {
            std::hint::black_box(deep(64));
            r2.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("s.md");
        assert!(r.settle(), "settle gave up");
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// settle_gives_up_when_nothing_progresses: a job that does not return
    /// leaves settle false after its wait, not waiting on.
    #[test]
    fn settle_gives_up_when_nothing_progresses() {
        let d = temp("stuck");
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let job: Job = Box::new(move |_, _| {
            let _ = gate.lock().map(|g| g.recv());
            Ok(())
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        // Bound after `r`, so it drops first: a failed assertion below
        // releases the job before the drop joins its thread.
        let go = go;
        r.send("g.md");
        assert!(!r.settle(), "settle returned true with a job still running");
        go.send(()).unwrap();
        assert!(r.settle(), "settle gave up after the job was released");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// a_lock_that_never_clears_is_tried_tries_times_then_reported.
    #[test]
    fn a_lock_that_never_clears_is_tried_tries_times_then_reported() {
        let d = temp("busy");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        let job: Job = Box::new(move |_, _| {
            r2.fetch_add(1, Ordering::SeqCst);
            Err(Error::Db("database is locked".into()))
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("e.md");
        assert!(r.settle(), "settle gave up");
        assert_eq!(runs.load(Ordering::SeqCst), TRIES as usize);
        let e = r.errors();
        assert!(e.len() == 1 && e[0].0 == "e.md" && e[0].1.is_busy(), "{e:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// sends_during_a_retry_join_the_owed_path: two sends of a path owed a
    /// retry (one taken by the retry wait, one after it) are done with it.
    #[test]
    fn sends_during_a_retry_join_the_owed_path() {
        let d = temp("join");
        let runs = Arc::new(AtomicUsize::new(0));
        let r2 = runs.clone();
        let (at, first) = std::sync::mpsc::channel::<()>();
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let (at, gate) = (Mutex::new(at), Mutex::new(gate));
        let job: Job = Box::new(move |_, _| {
            if r2.fetch_add(1, Ordering::SeqCst) > 0 {
                return Ok(());
            }
            // The first try: the test sends twice while it runs, then it finds a lock.
            let _ = at.lock().map(|t| t.send(()));
            let _ = gate.lock().map(|g| g.recv());
            Err(Error::Db("database is locked".into()))
        });
        let r = Reindexer::spawn_with(opener(&d), job);
        r.send("f.md");
        first.recv().unwrap();
        r.send("f.md");
        r.send("f.md");
        go.send(()).unwrap();
        assert!(r.settle(), "settle gave up: a send was lost from the count");
        assert_eq!(runs.load(Ordering::SeqCst), 2, "the retry and both sends are one run");
        let _ = std::fs::remove_dir_all(&d);
    }
}
