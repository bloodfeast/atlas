//! atlas's hooks as command hooks that hand their event to the session's
//! server over a Unix socket, or on Windows a named pipe.
//! One framing serves both (a 4-byte length, then the JSON), and the
//! server checks each connection's process id before it takes an event
//! ([`Peer`]).
//!
//! Claude Code runs each hook as `atlas --hook`, a short process that reads
//! the event on stdin. That process finds the server its own Claude Code
//! started by the server's marker ([`crate::server_check`]), sends it the
//! event on the server's socket (`<server pid>.sock` beside the marker) and
//! prints the answer. The server works the event on its hook worker, as it
//! worked an `mcp_tool` hook's call before, so what it keeps between events
//! (a session's caps, its pending launches, what it already said) stays in
//! one process. A command hook keeps working when Claude Code loses the MCP
//! server, which an `mcp_tool` hook does not: it then says so instead of
//! failing unseen.
//!
//! Where the hook goes:
//!
//! - SessionStart and SessionEnd run in the hook's own process, as before:
//!   they run before a server is marked and after it is gone.
//! - A running server's socket takes every other event. Its answer is due
//!   by the event's budget ([`crate::hook_budget`]); the server answers a
//!   late one as the stdio watchdog does, and the worker's own answer is
//!   then lost ([`crate::hooks::Hooks::answer_lost`]).
//! - When every server of this session is gone, the hook does nothing, and
//!   UserPromptSubmit says the once-per-loss notice ([`crate::server_check`]).
//! - When nothing can be said of the servers, or no running server's socket
//!   answers (one started before its marker, or an older binary with no
//!   socket), the hook runs in its own process.
//! - Only a plain `atlas --hook` goes to the server. One with its own
//!   `--config`, `--db`, `--project` or `--client` picks a configuration or
//!   a client the server may not have, so it runs in its own process.
//! - A server that cannot answer (the connection is refused, the input is
//!   bad, or it is stopping) says nothing, and the hook prints nothing: it
//!   fails open on every event, as a failing `mcp_tool` hook does. With the
//!   budget off the server still answers by the longest budget, so an
//!   overrunning launch is refused as with it on.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::json::Value;

/// How long the hook waits for the server's answer: past the server's
/// latest deadline (the longest budget, [`crate::hook_budget::MAX_MS`], and
/// its grace) by [`CLIENT_MARGIN`], and inside the shipped hooks' 15 s
/// timeout. The server answers first, so a hook it answers late is never
/// also given the worker's answer.
pub const CLIENT_WAIT: Duration = Duration::from_millis(crate::hook_budget::MAX_MS + 1_000);

/// How much later than the server's latest deadline the hook gives up.
pub const CLIENT_MARGIN: Duration = Duration::from_millis(500);

/// The most a hook's input may be: a PostToolUse carries the tool's whole
/// output.
pub const MAX_INPUT: u64 = 64 << 20;

/// One hook for the worker: its arguments, when it was read, and where its
/// answer goes.
pub struct Job {
    /// The hook's input, with `event` set.
    pub args: Value,
    /// When it was read.
    pub arrived: Instant,
    /// Where its answer goes.
    pub reply: Reply,
}

/// Where a hook's answer goes.
pub enum Reply {
    /// The JSON-RPC response to this request id, on stdout.
    Rpc(Value),
    /// The waiting socket connection, keyed for the gate's reason
    /// ([`crate::hook_gate::why`]).
    Socket(String, Arc<Answer>),
}

impl Reply {
    /// The key [`crate::hook_gate`] names this hook by; a JSON-RPC id is
    /// prefixed by its server's `scope` ([`rpc_scope`]).
    pub fn key(&self, scope: &str) -> String {
        match self {
            Reply::Rpc(id) => format!("{scope}{id}"),
            Reply::Socket(key, _) => key.clone(),
        }
    }
}

/// A prefix for one server's [`Reply::Rpc`] keys. JSON-RPC ids repeat across
/// servers, and the gate's records are process-wide: a process can run
/// several servers (the test binary does), and one server's counted caps
/// must not admit another's launch with the same id.
pub fn rpc_scope() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!("rpc{}:", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)
}

/// A socket hook's answer, given by the worker or, once its deadline has
/// passed, given up on by the connection (which then answers it itself).
#[derive(Default)]
pub struct Answer {
    slot: Mutex<Slot>,
    ready: Condvar,
}

#[derive(Default)]
enum Slot {
    #[default]
    Waiting,
    Given(String),
    Late,
}

impl Answer {
    /// Gives the worker's answer: false when the connection gave up on it
    /// already (the answer is lost).
    pub fn give(&self, text: String) -> bool {
        let Ok(mut s) = self.slot.lock() else { return false };
        if !matches!(*s, Slot::Waiting) {
            return false;
        }
        *s = Slot::Given(text);
        self.ready.notify_all();
        true
    }

    /// Whether the connection gave up on it already.
    pub fn late(&self) -> bool {
        self.slot.lock().map(|s| matches!(*s, Slot::Late)).unwrap_or(true)
    }

    /// The worker's answer, given by `until`; else `None`, and the answer
    /// is marked late, so the worker's [`Answer::give`] fails.
    pub fn wait(&self, until: Instant) -> Option<String> {
        let Ok(mut s) = self.slot.lock() else { return None };
        loop {
            if matches!(*s, Slot::Given(_)) {
                if let Slot::Given(t) = std::mem::take(&mut *s) {
                    return Some(t);
                }
            }
            let now = Instant::now();
            if now >= until {
                *s = Slot::Late;
                return None;
            }
            s = match self.ready.wait_timeout(s, until - now) {
                Ok((g, _)) => g,
                Err(_) => return None,
            };
        }
    }
}

/// A hook's input as the worker takes it: `event` set from Claude Code's
/// `hook_event_name` (the reader and [`crate::tools::dedup::Announcer`] read
/// `event`), and marked as a hook, never a model's tool call (whatever the
/// input says).
pub fn job_args(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        if m.get("event").and_then(Value::as_str).is_none_or(str::is_empty) {
            if let Some(e) = m.get("hook_event_name").cloned() {
                m.insert("event".into(), e);
            }
        }
    }
    crate::hooks::mark_tool_use(&v, None)
}

/// Whether a hook of `event` goes to the server. SessionStart comes before
/// the server is marked and SessionEnd after it is gone, so both run in the
/// hook's own process.
pub fn goes_to_server(event: &str) -> bool {
    !matches!(event, "SessionStart" | "SessionEnd" | "")
}

/// What the server takes from its socket: [`job_args`] of an event that
/// [`goes_to_server`], `None` for any other. The hook never sends one, so
/// one arriving was written to the socket by something else, and is
/// dropped.
pub fn socket_job(v: Value) -> Option<Value> {
    let args = job_args(v);
    goes_to_server(&crate::hooks::HookEvent::from_value(&args).event).then_some(args)
}

/// Where a command hook's event went.
#[derive(Debug, PartialEq)]
pub enum Route {
    /// The server answered (printed as it is; empty says nothing).
    Answered(String),
    /// A server took it and did not answer within [`CLIENT_WAIT`].
    Late,
    /// Every server of this session is gone.
    Gone,
    /// To be run in the hook's own process, and why.
    InProcess(String),
}

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(windows)]
pub use windows::pipe_name;

pub use sys::{dial, Stream};

use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;

/// One connection of the hook socket, from either end.
pub trait Conn: Read + Write + Send + 'static {
    /// Limits how long one read and one write wait (`None`: forever).
    fn set_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>);
    /// The process id of the other end, when the system tells it.
    fn peer_pid(&self) -> Option<u32>;
}

/// Whether a connection's peer (its process id, `None` when unknown) may
/// send events: `Err` with why not. The server asks it of every connection.
pub type Peer = Arc<dyn Fn(Option<u32>) -> Result<(), String> + Send + Sync>;

/// A [`Peer`] that takes every connection: for a server that is not a
/// Claude Code session's (a test).
pub fn any_peer() -> Peer {
    Arc::new(|_| Ok(()))
}

/// Writes `bytes` as one frame: its length (4 bytes, big endian), then it.
/// Both directions use it, on both systems: a pipe has no half-close to end
/// an input with.
pub fn write_frame(w: &mut impl Write, bytes: &[u8]) -> std::io::Result<()> {
    let n = u32::try_from(bytes.len()).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "frame too long"))?;
    let mut f = Vec::with_capacity(bytes.len() + 4);
    f.extend_from_slice(&n.to_be_bytes());
    f.extend_from_slice(bytes);
    w.write_all(&f)
}

/// Reads one frame of at most `max` bytes.
pub fn read_frame(r: &mut impl Read, max: u64) -> std::io::Result<Vec<u8>> {
    let mut head = [0u8; 4];
    r.read_exact(&mut head)?;
    let n = u64::from(u32::from_be_bytes(head));
    if n > max {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too long"));
    }
    // Read, not allocated up front: the length is the sender's word.
    let mut out = Vec::new();
    r.take(n).read_to_end(&mut out)?;
    if out.len() as u64 != n {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(out)
}

/// The most connections served at once: a process that opens more is
/// dropped (a local nuisance, not a hook).
pub const MAX_CONNECTIONS: usize = 64;

/// The worker's queue, shared with the connections; taken when the server
/// stops, so the worker's queue can end.
type Queue = Arc<Mutex<Option<Sender<Option<Job>>>>>;

/// A server's hook socket. Dropping it stops taking hooks and removes the
/// socket; the thread that accepts ends with the process.
pub struct Listener {
    queue: Queue,
    stop: Option<Box<dyn FnOnce() + Send>>,
    /// The accepting thread: ended with the listener on Windows (a pipe has
    /// no file whose removal says it stopped); on Unix it ends with the
    /// process.
    #[cfg_attr(unix, allow(dead_code))]
    accepting: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Ok(mut q) = self.queue.lock() {
            *q = None;
        }
        if let Some(stop) = self.stop.take() {
            stop();
        }
        #[cfg(windows)]
        if let Some(t) = self.accepting.take() {
            let _ = t.join();
        }
    }
}

/// When a hook read at `arrived` is answered for the worker: `budget` is
/// the hooks' configured one, `None` when it is off (the longest budget
/// then: the stdio path has no watchdog with the budget off, but a hook
/// that waits on a socket must be answered before its own timeout, and an
/// overrun launch is refused as with the budget on). Always before the hook
/// gives up waiting ([`CLIENT_WAIT`]).
pub fn deadline(ev: &str, arrived: Instant, budget: Option<Duration>, grace: Duration) -> Instant {
    arrived + crate::hook_budget::for_event(budget.unwrap_or(MAX_BUDGET), ev).min(MAX_BUDGET) + grace
}

/// The longest budget.
const MAX_BUDGET: Duration = Duration::from_millis(crate::hook_budget::MAX_MS);

/// Listens for this session's hooks at `path` (a Unix socket, replacing a
/// stale one there; on Windows the named pipe that path names), sending each
/// to the worker on `tx` and answering it on its connection. `budget` (`None`:
/// off) and `grace` time the answer as the stdio watchdog does; `announcer`
/// notes each hook before its answer can let a call it announces through;
/// `peer` says which processes may send.
///
/// # Errors
///
/// The socket cannot be made.
pub fn listen(
    path: &Path,
    tx: Sender<Option<Job>>,
    announcer: crate::tools::dedup::Announcer,
    budget: Option<Duration>,
    grace: Duration,
    peer: Peer,
) -> std::io::Result<Listener> {
    let (mut acceptor, stop_accepting) = sys::bind(path)?;
    // Set before the acceptor is told to stop: an accept that keeps failing
    // (no pipe instance can be made) still sees the stop and ends, so the
    // listener's drop does not wait on it forever.
    let halted = Arc::new(AtomicBool::new(false));
    let halted_in = halted.clone();
    let stop: Box<dyn FnOnce() + Send> = Box::new(move || {
        halted.store(true, Ordering::Release);
        stop_accepting();
    });
    let queue: Queue = Arc::new(Mutex::new(Some(tx)));
    let q = queue.clone();
    let accepting = std::thread::Builder::new().name("atlas-hook-socket".into()).spawn(move || {
        // Keys are unique in the process, not per listener: the gate's
        // records (`crate::hook_gate`) are process-wide, and a process can
        // run several servers (the test binary does).
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let live = Arc::new(AtomicUsize::new(0));
        loop {
            let Some(conn) = next_conn(|| acceptor.accept(), &halted_in) else { return };
            if live.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                live.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let n = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
            let (q, a, peer, counted) = (q.clone(), announcer.clone(), peer.clone(), live.clone());
            let key = format!("sock:{n}");
            let spawned = std::thread::Builder::new().name("atlas-hook-conn".into()).spawn(move || {
                serve_one(conn, key, &q, &a, budget, grace, &peer);
                counted.fetch_sub(1, Ordering::AcqRel);
            });
            if spawned.is_err() {
                live.fetch_sub(1, Ordering::AcqRel);
            }
        }
    })?;
    Ok(Listener { queue, stop: Some(stop), accepting: Some(accepting) })
}

/// The next connection `accept` gives, retrying a failed accept after a
/// pause, or `None` once the listener stopped: `accept` said so
/// (`Interrupted`) or `halted` is set (checked after each failure, so an
/// accept that fails every time does not outlive the listener).
fn next_conn<C>(mut accept: impl FnMut() -> std::io::Result<C>, halted: &AtomicBool) -> Option<C> {
    loop {
        match accept() {
            Ok(c) => return Some(c),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return None,
            Err(_) if halted.load(Ordering::Acquire) => return None,
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// One hook: read, checked against `peer`, sent to the worker, answered by
/// its deadline (else with [`crate::hooks::overrun_answer`]). An event that
/// cannot be answered (a refused peer, bad input, a stopping server) gets no
/// answer at all, which the hook prints as nothing: it fails open, as a
/// failing `mcp_tool` hook does.
fn serve_one(mut conn: impl Conn, key: String, queue: &Queue, announcer: &crate::tools::dedup::Announcer, budget: Option<Duration>, grace: Duration, peer: &Peer) {
    if let Err(why) = peer(conn.peer_pid()) {
        eprintln!("atlas hook socket: an event was refused: {why}");
        return;
    }
    conn.set_timeouts(Some(Duration::from_secs(2)), Some(Duration::from_secs(2)));
    let Ok(bytes) = read_frame(&mut conn, MAX_INPUT) else { return };
    let arrived = Instant::now();
    let Some(args) = std::str::from_utf8(&bytes).ok().and_then(|t| crate::json::parse(t).ok()).and_then(socket_job) else { return };
    let ev = crate::hooks::HookEvent::from_value(&args);
    let answer = Arc::new(Answer::default());
    let job = Job { args: args.clone(), arrived, reply: Reply::Socket(key.clone(), answer.clone()) };
    let sent = match queue.lock() {
        Ok(q) => q.as_ref().is_some_and(|tx| tx.send(Some(job)).is_ok()),
        Err(_) => false,
    };
    if !sent {
        // The server is stopping: nothing to say.
        return;
    }
    // Noted once sent, as the stdio reader notes it: a call it announces
    // comes only after this answer.
    announcer.hook(&args);
    let text = answer.wait(deadline(&ev.event, arrived, budget, grace)).unwrap_or_else(|| {
        let limit = crate::hook_budget::for_event(budget.unwrap_or(MAX_BUDGET), &ev.event).min(MAX_BUDGET);
        crate::hooks::overrun_answer_for(&ev, limit, &key, arrived)
    });
    let _ = write_frame(&mut conn, text.as_bytes());
}

/// Hands `input` (a command hook's stdin) to a running server of the
/// Claude Code tagged `owner`, by its marker in `dir`, waiting `wait`
/// for the answer.
pub fn relay_in(dir: &Path, owner: &str, input: &[u8], wait: Duration) -> Route {
    use crate::server_check::{markers, socket_of_marker, verdict, Verdict};
    let found = match markers(dir, owner) {
        Ok(m) => m,
        Err(e) => return Route::InProcess(e),
    };
    match verdict(&found.iter().map(|(_, live)| *live).collect::<Vec<_>>()) {
        Verdict::Gone(_) => return Route::Gone,
        Verdict::Unknown(why) => return Route::InProcess(why),
        Verdict::Running => {}
    }
    // Every running one is tried, the last by name first.
    for (name, _) in found.iter().rev().filter(|(_, live)| *live == Some(true)) {
        let Some(sock) = socket_of_marker(dir, name) else { continue };
        if let Some(route) = ask(&sock, input, wait) {
            return route;
        }
    }
    Route::InProcess("no running server's socket answers".into())
}

/// Sends `input` to the server at the socket `sock` and waits `wait` for its
/// answer; `None` when no server takes the connection.
pub fn ask(sock: &Path, input: &[u8], wait: Duration) -> Option<Route> {
    let mut conn = sys::dial(sock).ok()?;
    Some(exchange(&mut conn, input, wait))
}

/// Sends `input` as a frame and reads the answer's.
fn exchange(conn: &mut impl Conn, input: &[u8], wait: Duration) -> Route {
    conn.set_timeouts(Some(wait), Some(Duration::from_secs(2)));
    if write_frame(conn, input).is_err() {
        return Route::InProcess("the server's socket took no input".into());
    }
    match read_frame(conn, MAX_INPUT) {
        Ok(b) => Route::Answered(String::from_utf8_lossy(&b).into_owned()),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Route::Late,
        // The server went away mid-answer, or refused the event: it said
        // nothing.
        Err(_) => Route::Answered(String::new()),
    }
}

/// What `atlas --hook` prints for `input` (its stdin), or `None` to run the
/// hook in this process. See the module's text for where each event goes.
pub fn command_hook(input: &str) -> Option<String> {
    let v = crate::json::parse(input).ok()?;
    let ev = crate::hooks::HookEvent::from_value(&v);
    if !goes_to_server(&ev.event) {
        return None;
    }
    let dir = crate::server_check::live_dir()?;
    let owner = crate::server_check::owner_here().ok()?;
    match relay_in(&dir, &owner, input.as_bytes(), CLIENT_WAIT) {
        Route::Answered(t) => Some(t),
        Route::Late => Some(crate::hooks::overrun_answer(&ev, CLIENT_WAIT, "no answer from this session's atlas server")),
        Route::Gone if crate::hooks::takes_live_notice(&ev) => {
            let (verdict, say) = crate::server_check::check_once_in(&dir, &owner);
            Some(crate::server_check::hook_output(&verdict).filter(|_| say).unwrap_or_default())
        }
        Route::Gone => Some(String::new()),
        Route::InProcess(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server answers a hook, its worker's answer or the late one, before
    /// the hook stops waiting, for every event, with the budget on at its
    /// longest or off: a hook the server answered late is never given the
    /// worker's answer too (for a launch, a deny the worker had admitted).
    #[test]
    fn the_server_answers_before_the_hook_stops_waiting() {
        let t = Instant::now();
        let longest = Duration::from_millis(crate::hook_budget::MAX_MS);
        for ev in ["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "SubagentStart", "SubagentStop", "Stop", "PreCompact", "SessionEnd"] {
            for budget in [Some(longest), Some(Duration::from_millis(1)), None] {
                let d = deadline(ev, t, budget, crate::protocol::WATCH_GRACE);
                assert!(d + CLIENT_MARGIN <= t + CLIENT_WAIT, "{ev} {budget:?}");
            }
        }
        // Inside the shipped hooks' shortest timeout once the hook started.
        assert!(CLIENT_WAIT + Duration::from_secs(2) <= Duration::from_secs(15));
    }

    /// An accept that fails every time (no pipe instance can be made) ends
    /// once the listener stopped, so the listener's drop does not wait on
    /// the accepting thread forever (#446 review N-a); before the stop it is
    /// retried, and a stop the acceptor reports ends it at once.
    #[test]
    fn a_failing_accept_ends_once_the_listener_stopped() {
        let halted = AtomicBool::new(true);
        let mut calls = 0;
        let got: Option<()> = next_conn(
            || {
                calls += 1;
                assert!(calls < 3, "the accept was retried after the listener stopped");
                Err(std::io::Error::other("no instance"))
            },
            &halted,
        );
        assert_eq!((got, calls), (None, 1));
        let running = AtomicBool::new(false);
        let mut tries = 0;
        let got = next_conn(
            || {
                tries += 1;
                if tries < 2 { Err(std::io::Error::other("busy")) } else { Ok(7) }
            },
            &running,
        );
        assert_eq!((got, tries), (Some(7), 2));
        let stopped: Option<()> = next_conn(|| Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped")), &running);
        assert_eq!(stopped, None);
    }

    #[test]
    fn an_answer_given_in_time_is_taken_and_a_late_one_is_lost() {
        let a = Answer::default();
        assert!(a.give("x".into()));
        assert_eq!(a.wait(Instant::now()).as_deref(), Some("x"));
        let late = Answer::default();
        assert_eq!(late.wait(Instant::now()), None);
        assert!(late.late());
        assert!(!late.give("y".into()), "the connection answered it already");
    }

    #[test]
    fn a_command_hooks_input_is_named_by_its_event_and_marked_a_hook() {
        let v = crate::json::parse(r#"{"hook_event_name":"PreToolUse","tool_name":"Read","_tool_use":true}"#).unwrap();
        let a = job_args(v);
        assert_eq!(a.get("event").and_then(Value::as_str), Some("PreToolUse"));
        assert_eq!(a.get(crate::hooks::TOOL_USE_ARG), Some(&Value::Bool(false)));
    }

    #[test]
    fn the_server_drops_an_event_the_hook_never_sends_it() {
        let job = |t: &str| socket_job(crate::json::parse(t).unwrap());
        for e in ["SessionStart", "SessionEnd"] {
            assert_eq!(job(&format!(r#"{{"hook_event_name":"{e}"}}"#)), None, "{e}");
        }
        assert_eq!(job(r#"{"prompt":"hi"}"#), None, "no event");
        assert!(job(r#"{"hook_event_name":"Stop"}"#).is_some());
    }
}
