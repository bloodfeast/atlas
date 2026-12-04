//! Hot swap (#191): after the live check stages a newer release on disk
//! (#190), the running server hands its session to the new binary between
//! two requests, so the client needs no `/mcp` reconnect.
//!
//! One design on every OS, a relay: at a message boundary the reader thread
//! (the only thread that knows where the boundary in its buffer is), with
//! the main loop and the hook worker idle, starts the staged binary with
//! piped stdin and stdout, replays the client's `initialize` and
//! `notifications/initialized`, and swallows the child's `initialize`
//! reply. A busy boundary is "not yet": no try is spent and the next
//! boundary looks again (Q1 "Keep old, retry"). Until the child's reply is
//! checked every failure falls back: the child is killed and this process
//! keeps serving with its state intact. The commit point is the first byte
//! written to the child after its reply: the commit line, then the client's.
//!
//! From then on this process is the session's relay: it copies the client's
//! lines to the child and the child's back, and does every later swap itself
//! (ruling b, 2026-12-03): a child that stages a release asks the relay, and
//! at a boundary with no client request in flight the relay starts the next
//! child the same way, commits, and reaps the one it replaced (its stdin
//! closed, its exit waited for, its marker and socket removed). One relay
//! and one child remain however many swaps a session sees.
//!
//! The relay and its child speak control lines, JSON-RPC notifications
//! under [`CTL_PREFIX`] that never reach the client: [`CTL_COMMIT`] (the
//! child marks itself and takes hooks on its socket only from here, so no
//! hook reaches a child that may still be killed), [`CTL_STATE`] (a later
//! swap's outcome, for the child's status line and notice), [`CTL_WANT`]
//! (the child staged a release) and [`CTL_MARKED`] (the marker and socket
//! the relay removes when it reaps the child).
//!
//! [`HANDOVER_ENV`] and `ATLAS_UPDATED` are inherited by whatever a child
//! starts; nothing below a server reads them.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::json::Value;
use crate::update::SwapState;

/// Set in a child started by a handover: the handover protocol's version.
pub const HANDOVER_ENV: &str = "ATLAS_HANDOVER";

/// This binary's handover protocol: what it replays and what it expects.
pub const HANDOVER_VERSION: &str = "1";

/// The exit code of a child whose handover protocol differs ("relay
/// changed"): the swap cannot happen, so it is not tried again.
pub const EXIT_RELAY_CHANGED: u8 = 75;

/// Failed tries of one staged version before the swap is given up (the
/// user is then told to reconnect, as before #191). A busy boundary is no
/// try.
pub const MAX_TRIES: u32 = 3;

/// The least time between two failed tries.
pub const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long the child has to answer the replayed `initialize`.
pub const HANDSHAKE_WAIT: Duration = Duration::from_secs(30);

/// How long a boundary looks for the main loop and the hook worker to go
/// idle before it is "not yet" (a message just handed on is finished in
/// this time; a call in flight is not waited for).
pub const IDLE_GLANCE: Duration = Duration::from_millis(20);

/// How long a replaced child has to exit once its stdin closed; then it is
/// killed.
pub const REAP_WAIT: Duration = Duration::from_secs(30);

/// How long an ended child's output pump has to finish before it is left
/// running (a grandchild may hold the child's stdout open).
pub const PUMP_WAIT: Duration = Duration::from_secs(2);

/// The method prefix of the control lines between a relay and its child.
pub const CTL_PREFIX: &str = "atlas/handover/";

/// Relay to child: the commit point passed; mark and take hooks.
pub const CTL_COMMIT: &str = "atlas/handover/commit";

/// Relay to child: where a later swap stands (`params.state`, `params.to`).
pub const CTL_STATE: &str = "atlas/handover/state";

/// Child to relay: a release is staged (`params.to`); swap to it.
pub const CTL_WANT: &str = "atlas/handover/want";

/// Child to relay: the files to remove when it is reaped (`params.paths`).
pub const CTL_MARKED: &str = "atlas/handover/marked";

/// The binary a handover starts and how.
#[derive(Debug, Clone)]
pub struct Target {
    /// The staged binary.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Extra environment.
    pub envs: Vec<(OsString, OsString)>,
    /// Its working folder (`None`: this process's).
    pub dir: Option<PathBuf>,
    /// Its stderr goes nowhere (tests); else it is this process's.
    pub quiet: bool,
}

impl Target {
    /// `exe` with this process's arguments.
    pub fn this_process(exe: PathBuf) -> Target {
        Target { program: exe, args: std::env::args_os().skip(1).collect(), envs: Vec::new(), dir: None, quiet: false }
    }
}

/// Whether this process was started by a handover: it marks itself and
/// takes hooks only at the commit, and its swaps are done by the relay.
pub fn handed_over() -> bool {
    std::env::var_os(HANDOVER_ENV).is_some()
}

/// In a child started by a handover: the exit code to stop with when the
/// parent speaks another handover protocol.
pub fn child_refusal() -> Option<u8> {
    match std::env::var(HANDOVER_ENV) {
        Ok(v) if v != HANDOVER_VERSION => Some(EXIT_RELAY_CHANGED),
        _ => None,
    }
}

/// Where a handover failed (before its commit point).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The staged binary could not be started or written to.
    Spawn,
    /// The child exited or stopped before its `initialize` reply, or did
    /// not give it within the handshake wait.
    Reply,
    /// The child's reply did not match this session.
    Mismatch,
    /// The child speaks another handover protocol.
    RelayChanged,
}

impl Step {
    /// Its name in the swap log.
    pub fn name(self) -> &'static str {
        match self {
            Step::Spawn => "spawn",
            Step::Reply => "reply",
            Step::Mismatch => "mismatch",
            Step::RelayChanged => "relay-changed",
        }
    }
}

/// A startup job: started once the first live check said no swap is due.
pub type Job = Box<dyn FnOnce() + Send>;

/// Writes a control line up to the relay (a relayed child's stdout).
pub type Upstream = Box<dyn FnMut(&Value) -> io::Result<()> + Send>;

/// The swap asked for: the staged version, failed tries, the next try.
struct Want {
    to: String,
    tries: u32,
    next: Instant,
}

/// The startup jobs held back, and whether the first check is done.
#[derive(Default)]
struct Jobs {
    held: Vec<Job>,
    checked: bool,
}

/// A child's stdin, shared by the relay's reader and the state lines;
/// `None` once closed.
type Stdin = Arc<Mutex<Option<ChildStdin>>>;

struct Inner {
    /// `None` in a relayed child: its relay starts the binaries.
    target: Option<Target>,
    state_dir: Option<PathBuf>,
    plugin: Option<String>,
    notify: bool,
    retry_after: Duration,
    wait: Duration,
    want: Mutex<Option<Want>>,
    /// Signalled when a swap is asked for ([`Swap::wait_pending`]).
    want_cv: Condvar,
    blocked: Mutex<Vec<String>>,
    relay: Mutex<Option<Relay>>,
    /// Relaying: the serving child's stdin, for [`CTL_STATE`] lines.
    down: Mutex<Option<Stdin>>,
    /// A relayed child: its stdout, for [`CTL_WANT`] lines.
    up: Mutex<Option<Upstream>>,
    jobs: Mutex<Jobs>,
    /// How long a boundary looks for idle, in ms ([`IDLE_GLANCE`]).
    glance_ms: std::sync::atomic::AtomicU64,
}

/// This server's hot swap: asked for by the live check, done by the
/// reader (or, once relaying, the relay) at a boundary. Clones share it.
#[derive(Clone)]
pub struct Swap(Arc<Inner>);

impl std::fmt::Debug for Swap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Swap").field("target", &self.0.target).finish_non_exhaustive()
    }
}

impl Swap {
    /// A swap that starts `target`; `state_dir` (the update state folder)
    /// takes the swap log and the reconnect notice, `plugin` is the
    /// installed plugin's version, `notify` whether the user is told to
    /// reconnect when a swap is given up.
    pub fn new(target: Target, state_dir: Option<PathBuf>, plugin: Option<String>, notify: bool) -> Swap {
        Swap::with_timing(target, state_dir, plugin, notify, RETRY_AFTER, HANDSHAKE_WAIT)
    }

    /// [`Swap::new`] with its own time between failed tries and handshake
    /// wait (tests).
    pub fn with_timing(
        target: Target,
        state_dir: Option<PathBuf>,
        plugin: Option<String>,
        notify: bool,
        retry_after: Duration,
        wait: Duration,
    ) -> Swap {
        Swap::make(Some(target), state_dir, plugin, notify, retry_after, wait)
    }

    /// The swap of a child a handover started: a staged release is asked of
    /// the relay ([`Swap::set_upstream`]), which tells how it went.
    pub fn relayed(state_dir: Option<PathBuf>, plugin: Option<String>, notify: bool) -> Swap {
        Swap::make(None, state_dir, plugin, notify, RETRY_AFTER, HANDSHAKE_WAIT)
    }

    fn make(
        target: Option<Target>,
        state_dir: Option<PathBuf>,
        plugin: Option<String>,
        notify: bool,
        retry_after: Duration,
        wait: Duration,
    ) -> Swap {
        Swap(Arc::new(Inner {
            target,
            state_dir,
            plugin,
            notify,
            retry_after,
            wait,
            want: Mutex::new(None),
            want_cv: Condvar::new(),
            blocked: Mutex::new(Vec::new()),
            relay: Mutex::new(None),
            down: Mutex::new(None),
            up: Mutex::new(None),
            jobs: Mutex::new(Jobs::default()),
            glance_ms: std::sync::atomic::AtomicU64::new(IDLE_GLANCE.as_millis() as u64),
        }))
    }

    /// How long a boundary looks for the server to go idle.
    pub fn glance(&self) -> Duration {
        Duration::from_millis(self.0.glance_ms.load(Ordering::Relaxed))
    }

    /// Sets [`Swap::glance`] (tests: a first boundary that must swap while
    /// the hook worker opens its store).
    pub fn set_glance(&self, d: Duration) {
        self.0.glance_ms.store(d.as_millis() as u64, Ordering::Relaxed);
    }

    /// Whether this is a relayed child's swap ([`Swap::relayed`]).
    pub fn is_relayed(&self) -> bool {
        self.0.target.is_none()
    }

    /// A relayed child's way up to its relay; a release asked for before
    /// it was set is asked now.
    pub fn set_upstream(&self, mut up: Upstream) {
        if let Some(to) = self.pending() {
            let _ = up(&want_line(&to));
        }
        *lock(&self.0.up) = Some(up);
    }

    /// Asks for a swap to release `to`, now on disk: done at the next idle
    /// boundary. A version this server gave up on is told as a reconnect.
    pub fn request(&self, to: &str) {
        if lock(&self.0.blocked).iter().any(|b| b == to) {
            self.report(SwapState::Blocked, to);
            return;
        }
        *lock(&self.0.want) = Some(Want { to: to.to_string(), tries: 0, next: Instant::now() });
        self.0.want_cv.notify_all();
        if self.is_relayed() {
            crate::update::note_swap(SwapState::Pending, to);
            if let Some(up) = lock(&self.0.up).as_mut() {
                let _ = up(&want_line(to));
            }
            return;
        }
        self.report(SwapState::Pending, to);
    }

    /// The version a swap is asked for, if any.
    pub fn pending(&self) -> Option<String> {
        lock(&self.0.want).as_ref().map(|w| w.to.clone())
    }

    /// [`Swap::pending`], waiting up to `within` for a swap to be asked for
    /// (tests: a child's ask reaching its relay).
    pub fn wait_pending(&self, within: Duration) -> Option<String> {
        let g = lock(&self.0.want);
        let (g, _) = self.0.want_cv.wait_timeout_while(g, within, |w| w.is_none()).unwrap_or_else(|p| p.into_inner());
        g.as_ref().map(|w| w.to.clone())
    }

    /// The version to swap to now, when one is asked for and its next try
    /// is due (never in a relayed child: its relay swaps).
    pub(crate) fn due(&self) -> Option<String> {
        if self.is_relayed() {
            return None;
        }
        lock(&self.0.want).as_ref().filter(|w| Instant::now() >= w.next).map(|w| w.to.clone())
    }

    /// A try at `to` failed at `step`: tried again later, or given up.
    pub(crate) fn failed(&self, to: &str, step: Step) {
        let mut g = lock(&self.0.want);
        let Some(w) = g.as_mut().filter(|w| w.to == to) else { return };
        w.tries += 1;
        w.next = Instant::now() + self.0.retry_after;
        let give_up = step == Step::RelayChanged || w.tries >= MAX_TRIES;
        if give_up {
            *g = None;
        }
        drop(g);
        self.log(&format!("fell-back {} {to}", step.name()));
        if give_up {
            lock(&self.0.blocked).push(to.to_string());
            self.log(&format!("blocked {to}"));
            self.report(SwapState::Blocked, to);
            self.run_held_jobs();
        } else {
            self.report(SwapState::Retrying, to);
        }
    }

    /// The swap to `to` committed after `pause`; the first one leaves
    /// `relay`, which serves on.
    pub(crate) fn committed(&self, to: &str, pause: Duration, relay: Option<Relay>) {
        {
            let mut w = lock(&self.0.want);
            if w.as_ref().is_some_and(|w| w.to == to) {
                *w = None;
            }
        }
        // The child runs its own: none starts in the relay.
        lock(&self.0.jobs).held.clear();
        if let Some(r) = relay {
            *lock(&self.0.relay) = Some(r);
        }
        crate::update::note_swap(SwapState::Live, to);
        self.log(&format!("committed {to} {}", pause.as_millis()));
    }

    /// In a relayed child: a [`CTL_STATE`] line from the relay.
    pub(crate) fn relay_said(&self, m: &Value) {
        let st = m.pointer("/params/state").and_then(Value::as_str).and_then(SwapState::parse);
        let Some(to) = m.pointer("/params/to").and_then(Value::as_str) else { return };
        match st {
            Some(SwapState::Blocked) => {
                {
                    let mut w = lock(&self.0.want);
                    if w.as_ref().is_some_and(|w| w.to == to) {
                        *w = None;
                    }
                }
                let mut b = lock(&self.0.blocked);
                if !b.iter().any(|x| x == to) {
                    b.push(to.to_string());
                }
                drop(b);
                crate::update::note_swap(SwapState::Blocked, to);
                self.tell(to);
                self.run_held_jobs();
            }
            Some(s) => crate::update::note_swap(s, to),
            None => {}
        }
    }

    /// The relay, once a swap committed: the caller drops its server and
    /// waits on it.
    pub fn take_relay(&self) -> Option<Relay> {
        lock(&self.0.relay).take()
    }

    /// Holds the startup jobs until the first live check ([`Swap::start_jobs`]):
    /// a swap it asks for leaves them to the child, so none runs in a
    /// process that becomes a relay.
    pub fn defer_start(&self, jobs: Vec<Job>) {
        let mut j = lock(&self.0.jobs);
        j.held.extend(jobs);
        if j.checked {
            drop(j);
            self.start_jobs();
        }
    }

    /// The first live check is done (or none is due yet): the held jobs
    /// start, unless a swap is asked for (then they wait for its end: given
    /// up, they start here; committed, they are the child's).
    pub fn start_jobs(&self) {
        lock(&self.0.jobs).checked = true;
        if self.pending().is_none() && lock(&self.0.relay).is_none() {
            self.run_held_jobs();
        }
    }

    fn run_held_jobs(&self) {
        let mut j = lock(&self.0.jobs);
        if !j.checked {
            return;
        }
        let held = std::mem::take(&mut j.held);
        drop(j);
        for job in held {
            job();
        }
    }

    /// Where a swap to `to` stands: told to the serving child when
    /// relaying (its status line and notice are its own), else recorded
    /// here, and told as a reconnect when given up.
    fn report(&self, st: SwapState, to: &str) {
        if let Some(d) = lock(&self.0.down).as_ref() {
            write_ctl(d, &crate::json!({"jsonrpc": "2.0", "method": CTL_STATE, "params": {"state": st.word(), "to": to}}));
            return;
        }
        crate::update::note_swap(st, to);
        if st == SwapState::Blocked {
            self.tell(to);
        }
    }

    fn set_down(&self, stdin: Stdin) {
        *lock(&self.0.down) = Some(stdin);
    }

    fn tell(&self, to: &str) {
        if !self.0.notify {
            return;
        }
        if let Some(d) = &self.0.state_dir {
            crate::update::tell_reconnect(d, to, self.0.plugin.as_deref());
        }
    }

    fn log(&self, what: &str) {
        if let Some(d) = &self.0.state_dir {
            crate::update::log_swap(d, what);
        }
    }
}

fn want_line(to: &str) -> Value {
    crate::json!({"jsonrpc": "2.0", "method": CTL_WANT, "params": {"to": to}})
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Writes `v` as one line to a child's stdin, if still open.
fn write_ctl(stdin: &Mutex<Option<ChildStdin>>, v: &Value) {
    if let Some(s) = lock(stdin).as_mut() {
        let _ = s.write_all(format!("{v}\n").as_bytes()).and_then(|_| s.flush());
    }
}

/// What the relay counts of its children.
#[derive(Debug, Default)]
struct Shared {
    /// The serving child.
    pid: AtomicU32,
    /// The children replaced and reaped, in order.
    reaped: Mutex<Vec<u32>>,
    cv: Condvar,
    /// Each committed swap's pause, the first one's first.
    pauses: Mutex<Vec<Duration>>,
    /// The serving child, for [`Relay::wait`] when its output closes.
    serving: Mutex<Option<Arc<Mutex<Child>>>>,
    /// How the session is ending, signalled on `end_cv`.
    end: Mutex<End>,
    end_cv: Condvar,
    /// The reaper threads not yet joined.
    reapers: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

/// How a relayed session is ending.
#[derive(Debug, Default)]
struct End {
    /// The relay thread ended (client EOF, or a failed write to the child).
    done: bool,
    /// The client closed stdin: the serving child's exit is the normal end,
    /// and the relay thread (not the waiter) reaps it (M1 of the third review).
    eof: bool,
    /// The child whose output closed while it served (it exited or crashed).
    gone: Option<u32>,
}

impl Shared {
    fn signal(&self, f: impl FnOnce(&mut End)) {
        f(&mut lock(&self.end));
        self.end_cv.notify_all();
    }

    /// Joins the reaper threads that finished (N1 of the second review: one
    /// OS thread handle per swap is not kept for the session).
    fn prune_reapers(&self) {
        let mut r = lock(&self.reapers);
        let (done, left): (Vec<_>, Vec<_>) = std::mem::take(&mut *r).into_iter().partition(|h| h.is_finished());
        *r = left;
        drop(r);
        for h in done {
            let _ = h.join();
        }
    }

    /// Joins every reaper thread (each is bounded by [`REAP_WAIT`] and
    /// [`PUMP_WAIT`]).
    fn join_reapers(&self) {
        let all = std::mem::take(&mut *lock(&self.reapers));
        for h in all {
            let _ = h.join();
        }
    }
}

/// Signals the end of the relay thread, even when it panics.
struct DoneGuard(Arc<Shared>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.signal(|e| e.done = true);
    }
}

/// Joins `h` if it ends within `within`; otherwise leaves it running
/// (S2 of the second review: a grandchild that inherited a child's stdout
/// keeps its pump reading past the child's exit).
fn join_within<T>(h: std::thread::JoinHandle<T>, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while !h.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = h.join();
    true
}

/// The exit of `child`, killed when it has not exited within `within`.
fn exit_within(child: &Mutex<Child>, within: Duration) -> io::Result<ExitStatus> {
    let deadline = Instant::now() + within;
    loop {
        let mut c = lock(child);
        match c.try_wait()? {
            Some(st) => return Ok(st),
            None if Instant::now() < deadline => {}
            None => {
                let _ = c.kill();
                return c.wait();
            }
        }
        drop(c);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A committed handover: this process relays the session to its child and
/// does every later swap.
#[derive(Debug)]
pub struct Relay {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<io::Result<ExitStatus>>>,
    /// From the first swap's boundary to the commit.
    pub pause: Duration,
}

impl Relay {
    /// The serving child's process id.
    pub fn pid(&self) -> u32 {
        self.shared.pid.load(Ordering::Acquire)
    }

    /// Every committed swap's pause, the first one's first.
    pub fn pauses(&self) -> Vec<Duration> {
        lock(&self.shared.pauses).clone()
    }

    /// The children replaced and reaped so far (exited, their marker and
    /// socket removed), waiting up to `within` for `n` of them.
    pub fn reaped(&self, n: usize, within: Duration) -> Vec<u32> {
        let g = lock(&self.shared.reaped);
        let (g, _) = self.shared.cv.wait_timeout_while(g, within, |r| r.len() < n).unwrap_or_else(|p| p.into_inner());
        g.clone()
    }

    /// Waits for the session to end: the client's stdin closed and the last
    /// child exited, its output copied and every replaced child reaped; or
    /// the serving child's output closed (it exited or crashed) with the
    /// client still connected. Its exit status is the relay's.
    ///
    /// # Errors
    ///
    /// An I/O error waiting for the child, or the relay thread did not start.
    pub fn wait(mut self) -> io::Result<ExitStatus> {
        let Some(t) = self.thread.take() else { return Err(io::Error::other("the relay thread did not start")) };
        let sh = &self.shared;
        // The serving child's process exit is the signal (S2 of the third
        // review: a grandchild can hold its stdout open); the pipe's EOF is
        // the fast path, and `eof` leaves a normal client EOF to the relay
        // thread (M1).
        let mut g = lock(&sh.end);
        let child = loop {
            if g.done {
                drop(g);
                return t.join().unwrap_or_else(|_| Err(io::Error::other("relay thread panicked")));
            }
            if !g.eof {
                // S1: judge the child serving now, not one that was replaced.
                if let Some(c) = lock(&sh.serving).clone() {
                    let (pid, exited) = {
                        let mut ch = lock(&c);
                        (ch.id(), ch.try_wait().map(|s| s.is_some()).unwrap_or(false))
                    };
                    if g.gone == Some(pid) || exited {
                        break c;
                    }
                }
            }
            g = sh.end_cv.wait_timeout(g, Duration::from_millis(200)).unwrap_or_else(|p| p.into_inner()).0;
        };
        drop(g);
        // M1 of the second review: the serving child is gone while the relay
        // thread still waits on the client's next line. Its exit ends the
        // session now; the relay thread is left blocked on the client's
        // stdin, which the process exit closes.
        let st = exit_within(&child, REAP_WAIT);
        sh.join_reapers();
        st
    }
}

/// What the reader knows of the session's handshake.
#[derive(Debug, Default, Clone)]
pub(crate) struct Handshake {
    /// The client's `initialize` request.
    pub init: Option<Value>,
    /// The protocol version this server answered it with.
    pub version: String,
    /// The client sent `notifications/initialized`.
    pub initialized: bool,
}

/// Writes one line of the child's output to the client.
pub(crate) type Sink = Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>;

/// Makes a [`Sink`]: one per child.
pub(crate) type Sinks = Arc<dyn Fn() -> Sink + Send + Sync>;

/// The client's requests a child has not answered (ids as JSON text).
type Pending = Arc<Mutex<HashSet<String>>>;

/// The head of a client line: what the relay tracks.
#[derive(Debug, Default)]
struct Head {
    method: Option<String>,
    id: Option<String>,
    cancels: Option<String>,
}

impl Head {
    fn of(line: &[u8]) -> Head {
        let Some(v) = std::str::from_utf8(line).ok().and_then(|l| crate::json::parse(l.trim()).ok()) else { return Head::default() };
        let method = v.get("method").and_then(Value::as_str).map(str::to_string);
        let cancels = match method.as_deref() {
            Some("notifications/cancelled") => v.pointer("/params/requestId").map(Value::to_string),
            _ => None,
        };
        Head { id: v.get("id").map(Value::to_string), method, cancels }
    }

    /// A boundary a swap may take: not inside the handshake (N1 of the
    /// review: the replay already sends `notifications/initialized`).
    fn swappable(&self) -> bool {
        !matches!(self.method.as_deref(), Some("initialize" | "notifications/initialized"))
    }

    /// Notes a request as awaiting its answer, or a cancel as ending one.
    fn track(&self, pending: &Pending) {
        let mut p = lock(pending);
        if let (Some(_), Some(id)) = (&self.method, &self.id) {
            p.insert(id.clone());
        }
        if let Some(id) = &self.cancels {
            p.remove(id);
        }
    }

    fn untrack(&self, pending: &Pending) {
        if let (Some(_), Some(id)) = (&self.method, &self.id) {
            lock(pending).remove(id);
        }
    }
}

/// A child started and past its handshake, before the commit point.
struct Started {
    child: Child,
    stdin: ChildStdin,
    pump: std::thread::JoinHandle<()>,
    go: mpsc::Sender<Sink>,
    marks: Arc<Mutex<Vec<PathBuf>>>,
}

impl Started {
    /// Ends a child that did not take the session.
    fn abort(self) {
        let Started { mut child, stdin, pump, go, .. } = self;
        drop(go);
        drop(stdin);
        stop(&mut child);
        join_within(pump, PUMP_WAIT);
    }
}

/// A child serving the session through the relay.
struct Live {
    child: Arc<Mutex<Child>>,
    pid: u32,
    stdin: Stdin,
    pump: std::thread::JoinHandle<()>,
    marks: Arc<Mutex<Vec<PathBuf>>>,
}

/// What a child's output pump does besides copying: control lines and
/// answered requests.
struct Ctl {
    swap: Swap,
    pending: Pending,
    marks: Arc<Mutex<Vec<PathBuf>>>,
    shared: Arc<Shared>,
    /// This pump's child.
    pid: u32,
}

impl Ctl {
    /// The child's output closed after its commit: when it is the serving
    /// child, the relay's waiter is told (M1 of the second review).
    fn closed(&self) {
        if self.shared.pid.load(Ordering::Acquire) == self.pid {
            self.shared.signal(|e| e.gone = Some(self.pid));
        }
    }

    /// Handles `line` when it is a control line (never copied).
    fn control(&self, line: &[u8]) -> bool {
        if !line.windows(CTL_PREFIX.len()).any(|w| w == CTL_PREFIX.as_bytes()) {
            return false;
        }
        let Some(v) = std::str::from_utf8(line).ok().and_then(|l| crate::json::parse(l.trim()).ok()) else { return false };
        let Some(m) = v.get("method").and_then(Value::as_str).filter(|m| m.starts_with(CTL_PREFIX)) else { return false };
        match m {
            CTL_WANT => {
                if let Some(to) = v.pointer("/params/to").and_then(Value::as_str) {
                    self.swap.request(to);
                }
            }
            CTL_MARKED => {
                let paths = v.pointer("/params/paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
                lock(&self.marks).extend(paths.map(PathBuf::from));
            }
            _ => {}
        }
        true
    }

    /// Notes the answer `line` gives, if any.
    fn answered(&self, line: &[u8]) {
        let mut p = lock(&self.pending);
        if p.is_empty() {
            return;
        }
        let Some(v) = std::str::from_utf8(line).ok().and_then(|l| crate::json::parse(l.trim()).ok()) else { return };
        if v.get("method").is_none() {
            if let Some(id) = v.get("id") {
                p.remove(&id.to_string());
            }
        }
    }
}

/// Starts the staged binary for `to` and replays the handshake: the child
/// is past its `initialize` reply, which matched, and nothing of the
/// client's has reached it.
fn start(swap: &Swap, to: &str, hs: &Handshake, pending: &Pending, shared: &Arc<Shared>) -> Result<Started, Step> {
    let Some(t) = swap.0.target.as_ref() else { return Err(Step::Spawn) };
    let Some(init) = hs.init.as_ref() else { return Err(Step::Reply) };
    let Some(init_id) = init.get("id").cloned() else { return Err(Step::Reply) };
    let mut cmd = Command::new(&t.program);
    cmd.args(&t.args)
        .env(crate::update::UPDATED_ENV, "1")
        .env(HANDOVER_ENV, HANDOVER_VERSION)
        .envs(t.envs.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if t.quiet { Stdio::null() } else { Stdio::inherit() });
    if let Some(d) = &t.dir {
        cmd.current_dir(d);
    }
    let Ok(mut child) = cmd.spawn() else { return Err(Step::Spawn) };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        stop(&mut child);
        return Err(Step::Spawn);
    };
    let (reply_tx, reply_rx) = mpsc::channel::<Value>();
    let (go, go_rx) = mpsc::channel::<Sink>();
    let marks = Arc::new(Mutex::new(Vec::new()));
    let ctl = Ctl { swap: swap.clone(), pending: pending.clone(), marks: marks.clone(), shared: shared.clone(), pid: child.id() };
    let pump = std::thread::Builder::new().name("atlas-relay-out".into()).spawn(move || pump(stdout, init_id, reply_tx, go_rx, ctl));
    let Ok(pump) = pump else {
        stop(&mut child);
        return Err(Step::Spawn);
    };
    let st = Started { child, stdin, pump, go, marks };
    // The handshake replayed: the same params pick the same profile and
    // protocol version.
    let mut replay = format!("{init}\n");
    if hs.initialized {
        replay.push_str("{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n");
    }
    let mut st = st;
    if st.stdin.write_all(replay.as_bytes()).and_then(|_| st.stdin.flush()).is_err() {
        st.abort();
        return Err(Step::Spawn);
    }
    let reply = match reply_rx.recv_timeout(swap.0.wait) {
        Ok(r) => r,
        Err(_) => {
            stop(&mut st.child);
            let changed = st.child.try_wait().ok().flatten().and_then(|s| s.code()) == Some(i32::from(EXIT_RELAY_CHANGED));
            st.abort();
            return Err(if changed { Step::RelayChanged } else { Step::Reply });
        }
    };
    let matches = reply.pointer("/result/protocolVersion").and_then(Value::as_str) == Some(hs.version.as_str())
        && reply.pointer("/result/serverInfo/version").and_then(Value::as_str) == Some(to)
        && reply.pointer("/result/capabilities/tools/listChanged").and_then(Value::as_bool) == Some(true);
    if !matches {
        st.abort();
        return Err(Step::Mismatch);
    }
    Ok(st)
}

/// The commit point: the commit line, then `line` (the client's, read at
/// the boundary), are the first bytes the child gets past its handshake.
/// The client is told the tool list changed before any of the child's
/// output.
fn commit(st: Started, line: &[u8], sinks: &Sinks, shared: &Shared) -> Result<Live, Step> {
    let mut first = format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{CTL_COMMIT}\"}}\n").into_bytes();
    first.extend_from_slice(line);
    if !first.ends_with(b"\n") {
        first.push(b'\n');
    }
    let mut st = st;
    if st.stdin.write_all(&first).and_then(|_| st.stdin.flush()).is_err() {
        st.abort();
        return Err(Step::Spawn);
    }
    let Started { child, stdin, pump, go, marks } = st;
    let _ = sinks()(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n");
    let pid = child.id();
    let child = Arc::new(Mutex::new(child));
    // Serving from here: set before the pump copies, so its end is seen.
    shared.pid.store(pid, Ordering::Release);
    *lock(&shared.serving) = Some(child.clone());
    let _ = go.send(sinks());
    Ok(Live { child, pid, stdin: Arc::new(Mutex::new(Some(stdin))), pump, marks })
}

/// The child's stdout: its `initialize` reply is handed back and
/// swallowed; once committed, every line goes to the client (any it wrote
/// before the reply first), but control lines.
fn pump(stdout: ChildStdout, want: Value, reply_tx: mpsc::Sender<Value>, go: mpsc::Receiver<Sink>, ctl: Ctl) {
    let mut out = BufReader::new(stdout);
    let mut early: Vec<Vec<u8>> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match out.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if ctl.control(&line) {
            continue;
        }
        let reply = std::str::from_utf8(&line).ok().and_then(|l| crate::json::parse(l.trim()).ok()).filter(|v| v.get("id") == Some(&want));
        match reply {
            Some(v) => {
                let _ = reply_tx.send(v);
                break;
            }
            None => early.push(line.clone()),
        }
    }
    let Ok(mut sink) = go.recv() else { return };
    for l in early {
        ctl.answered(&l);
        if sink(&l).is_err() {
            return;
        }
    }
    loop {
        line.clear();
        match out.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return ctl.closed(),
            Ok(_) => {}
        }
        if ctl.control(&line) {
            continue;
        }
        ctl.answered(&line);
        if sink(&line).is_err() {
            return;
        }
    }
}

/// Tries a handover to `to` at the boundary before `line` (read, not yet
/// routed), with `input` holding what was read past it.
///
/// `idle` says whether the main loop and the hook worker are idle, looking
/// no longer than [`IDLE_GLANCE`]; `sinks` makes the writers of the
/// children's output. On success `input` has gone to the relay; otherwise it
/// is handed back, with the step that failed, or `None` for a busy boundary
/// (not yet: no try is spent).
pub(crate) fn handover<R: BufRead + Send + 'static>(
    swap: &Swap,
    to: &str,
    hs: &Handshake,
    line: &[u8],
    input: R,
    idle: impl FnOnce() -> bool,
    sinks: Sinks,
) -> Result<(), (R, Option<Step>)> {
    let t0 = Instant::now();
    if !idle() {
        return Err((input, None));
    }
    let pending: Pending = Arc::new(Mutex::new(HashSet::new()));
    let shared = Arc::new(Shared::default());
    let st = match start(swap, to, hs, &pending, &shared) {
        Ok(s) => s,
        Err(step) => return Err((input, Some(step))),
    };
    let head = Head::of(line);
    head.track(&pending);
    let live = match commit(st, line, &sinks, &shared) {
        Ok(l) => l,
        Err(step) => return Err((input, Some(step))),
    };
    let pause = t0.elapsed();
    lock(&shared.pauses).push(pause);
    swap.set_down(live.stdin.clone());
    let mut hs = hs.clone();
    if head.method.as_deref() == Some("notifications/initialized") {
        hs.initialized = true;
    }
    let (sw, sh) = (swap.clone(), shared.clone());
    let thread = std::thread::Builder::new().name("atlas-relay-in".into()).spawn(move || relay(sw, input, hs, live, pending, sinks, sh));
    let thread = match thread {
        Ok(t) => Some(t),
        Err(e) => {
            // Past the commit: the client's stdin went with it.
            eprintln!("atlas: hot swap: the relay thread did not start: {e}");
            None
        }
    };
    swap.committed(to, pause, Some(Relay { shared, thread, pause }));
    Ok(())
}

/// The relay: copies the client's lines to the serving child, and at a
/// boundary with no request in flight swaps to a release asked for, then
/// reaps the child it replaced. Ends when the client closes stdin, with the
/// last child's exit.
fn relay<R: BufRead>(
    swap: Swap,
    mut input: R,
    mut hs: Handshake,
    mut cur: Live,
    pending: Pending,
    sinks: Sinks,
    shared: Arc<Shared>,
) -> io::Result<ExitStatus> {
    let _done = DoneGuard(shared.clone());
    let mut line = Vec::new();
    // Whether the next read starts a line (a longer line goes on in parts).
    let mut boundary = true;
    loop {
        line.clear();
        let n = (&mut input).take(crate::protocol::MAX_MESSAGE + 1).read_until(b'\n', &mut line).unwrap_or(0);
        if n == 0 {
            break;
        }
        let whole = boundary && line.ends_with(b"\n");
        let head = if whole { Head::of(&line) } else { Head::default() };
        if head.method.as_deref() == Some("notifications/initialized") {
            hs.initialized = true;
        }
        let due = swap.due().filter(|_| whole && head.swappable() && lock(&pending).is_empty());
        if let Some(to) = due {
            let t0 = Instant::now();
            let next = start(&swap, &to, &hs, &pending, &shared).and_then(|st| {
                head.track(&pending);
                commit(st, &line, &sinks, &shared).inspect_err(|_| head.untrack(&pending))
            });
            match next {
                Ok(new) => {
                    let pause = t0.elapsed();
                    lock(&shared.pauses).push(pause);
                    swap.set_down(new.stdin.clone());
                    let old = std::mem::replace(&mut cur, new);
                    swap.committed(&to, pause, None);
                    shared.prune_reapers();
                    if let Some(r) = reap(old, shared.clone()) {
                        lock(&shared.reapers).push(r);
                    }
                    boundary = line.ends_with(b"\n");
                    continue;
                }
                Err(step) => swap.failed(&to, step),
            }
        }
        head.track(&pending);
        let sent = match lock(&cur.stdin).as_mut() {
            Some(s) => s.write_all(&line).and_then(|_| s.flush()).is_ok(),
            None => false,
        };
        if !sent {
            // The child is gone: its exit ends the session.
            break;
        }
        boundary = line.ends_with(b"\n");
    }
    // The client closed stdin: so does the child's. `eof` is set first, so
    // the child's exit is not taken for a crash.
    shared.signal(|e| e.eof = true);
    lock(&cur.stdin).take();
    let st = exit_within(&cur.child, REAP_WAIT);
    join_within(cur.pump, PUMP_WAIT);
    shared.join_reapers();
    st
}

/// Reaps a replaced child on its own thread: its stdin closed, it ends
/// (killed past [`REAP_WAIT`]), its output is copied out, and the marker
/// and socket it named are removed.
fn reap(old: Live, shared: Arc<Shared>) -> Option<std::thread::JoinHandle<()>> {
    let t = std::thread::Builder::new().name("atlas-relay-reap".into()).spawn(move || {
        let Live { child, pid, stdin, pump, marks } = old;
        lock(&stdin).take();
        if exit_within(&child, REAP_WAIT).is_err() {
            stop(&mut lock(&child));
        }
        join_within(pump, PUMP_WAIT);
        for p in lock(&marks).drain(..) {
            let _ = std::fs::remove_file(p);
        }
        drop(child);
        lock(&shared.reaped).push(pid);
        shared.cv.notify_all();
    });
    match t {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("atlas: hot swap: a replaced child is left to exit alone: {e}");
            None
        }
    }
}

/// Ends a child that did not take the session.
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
