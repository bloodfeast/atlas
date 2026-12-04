//! #191: a running server hands its session to a staged binary between two
//! requests (the real `atlas` binary stands for the staged one), and falls
//! back to serving on the old one when the handover fails before its
//! commit point. The old server runs in this test process, so its answers
//! carry this process's id and the child's carry the child's.

mod common;

use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use atlas::hot_swap::{Relay, Swap, Target};
use atlas::json;
use atlas::json::Value;
use atlas::protocol::{TEST_INIT_STALL_ENV, TEST_PID_HOOK, TEST_PID_TOOL, TEST_SLOW_HOOK, TEST_WANT_SWAP};
use common::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A boundary's look for idle where a test needs that boundary to swap:
/// long enough for a store open or an after phase, never reached when idle.
const GLANCE: Duration = Duration::from_secs(20);

/// Reads what the test sends, until the sender is dropped (stdin's EOF).
struct ChanReader {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    at: usize,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.buf.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.buf = b;
                    self.at = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Sends what the server writes to the test.
struct ChanWriter(mpsc::Sender<Vec<u8>>);

impl Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let _ = self.0.send(b.to_vec());
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every line the client was sent, in order, read as it comes.
struct Lines {
    rx: mpsc::Receiver<Vec<u8>>,
    seen: String,
}

impl Lines {
    /// The index of the first whole line containing `needle`, waiting up to
    /// 30 s for it.
    fn find(&mut self, needle: &str) -> usize {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let whole = &self.seen[..self.seen.rfind('\n').map_or(0, |i| i + 1)];
            if let Some(i) = whole.lines().position(|l| l.contains(needle)) {
                return i;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let b = self.rx.recv_timeout(left).unwrap_or_else(|_| panic!("no line with {needle}; seen:\n{}", self.seen));
            self.seen.push_str(&String::from_utf8_lossy(&b));
        }
    }

    /// The answer line to request `id`.
    fn answer(&mut self, id: &str) -> String {
        let i = self.find(&format!("\"id\":\"{id}\""));
        self.seen.lines().nth(i).unwrap().to_string()
    }

    /// How many lines seen so far contain `needle`.
    fn count(&self, needle: &str) -> usize {
        self.seen.lines().filter(|l| l.contains(needle)).count()
    }
}

/// The process id a [`TEST_PID_TOOL`] answer names.
fn pid_of(line: &str) -> u32 {
    let v = json::parse(line).unwrap();
    v.pointer("/result/content/0/text").and_then(Value::as_str).unwrap_or_else(|| panic!("not a pid answer: {line}")).parse().unwrap()
}

fn send(tx: &mpsc::Sender<Vec<u8>>, v: Value) {
    tx.send(format!("{v}\n").into_bytes()).unwrap();
}

fn pid_call(id: &str, ms: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": TEST_PID_TOOL, "arguments": {"ms": ms, "tag": format!("hs-{id}")}}})
}

/// The real binary as the staged release, over its own one-note vault;
/// `env` is extra environment (a profile that changes the tool list).
fn child_target(dir: &Path, env: &[(&str, &str)]) -> Target {
    let root = dir.join("child");
    write(&root.join("vault").join("B.md"), "# B\n\nbravo\n");
    let cfg = root.join("atlas.json");
    write(
        &cfg,
        r#"{"db": "state/atlas.sqlite", "vaults": [{"name": "v", "path": "vault"}], "watch": false, "models": {"auto_download": false, "files": []}, "update": {"enabled": false}}"#,
    );
    // Children mark themselves under this test process, as under the
    // Claude Code above a real server ([`live_dir`]).
    let mut envs = vec![
        ("ATLAS_HOME".into(), root.join("home").into_os_string()),
        ("ATLAS_HOOK_BUDGET_OFF".into(), "1".into()),
        (atlas::server_check::TEST_OWNER_ENV.into(), atlas::restart::server_tag().into()),
    ];
    envs.extend(env.iter().map(|(k, v)| ((*k).into(), (*v).into())));
    Target { program: bin(), args: vec!["--config".into(), cfg.into_os_string()], envs, dir: Some(root), quiet: true }
}

/// A session on the old server.
struct Session {
    tx: mpsc::Sender<Vec<u8>>,
    lines: Lines,
    served: std::thread::JoinHandle<std::io::Result<()>>,
    swap: Swap,
}

impl Session {
    /// The old server, serving in this process past `initialize` (client
    /// `claude-code`, which picks the full profile, not the default), with
    /// hooks on its worker when `hooks`, and a hook socket at `socket`.
    fn start(dir: &Path, target: Target, hooks: bool, socket: Option<std::path::PathBuf>) -> Session {
        let swap = Swap::with_timing(target, Some(dir.join("update")), None, true, Duration::ZERO, atlas::hot_swap::HANDSHAKE_WAIT);
        Session::start_with(dir, swap, hooks, socket)
    }

    /// [`Session::start`] with its own `swap`.
    fn start_with(dir: &Path, swap: Swap, hooks: bool, socket: Option<std::path::PathBuf>) -> Session {
        std::env::set_var("ATLAS_HOOK_BUDGET_OFF", "1");
        let vault = dir.join("vault");
        write(&vault.join("A.md"), "# A\n\nalpha\n");
        let db = dir.join("state").join("vaults.sqlite");
        let mut server = server_with(&[("v".into(), vault)], &db);
        let settings = hooks.then(|| {
            let mut s = atlas::memory::settings::Settings::from_config(None, &dir.join("state").join("index.sqlite")).unwrap();
            s.snapshot_secs = 0;
            s
        });
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let input = BufReader::new(ChanReader { rx, buf: Vec::new(), at: 0 });
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
        let s2 = swap.clone();
        let served = std::thread::spawn(move || {
            atlas::protocol::serve_with_hooks_swap(
                &mut server,
                settings,
                None,
                input,
                ChanWriter(out_tx),
                Duration::from_secs(3600),
                socket,
                Some(s2),
            )
        });
        let mut lines = Lines { rx: out_rx, seen: String::new() };
        send(
            &tx,
            json!({"jsonrpc": "2.0", "id": "init", "method": "initialize", "params": {"protocolVersion": "2025-03-26", "clientInfo": {"name": "claude-code"}}}),
        );
        send(&tx, json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        let init = lines.answer("init");
        assert!(init.contains("\"listChanged\":true"), "{init}");
        Session { tx, lines, served, swap }
    }

    /// Closes stdin and returns the relay, once serving here ended.
    fn relay(self) -> (Relay, Lines) {
        let Session { tx, lines, served, swap } = self;
        served.join().unwrap().unwrap();
        let relay = swap.take_relay().expect("a committed handover leaves its relay");
        drop(tx);
        (relay, lines)
    }

    /// The relay, once serving here ended, with stdin still open.
    fn into_relay(self) -> (Relay, mpsc::Sender<Vec<u8>>, Lines, Swap) {
        let Session { tx, lines, served, swap } = self;
        served.join().unwrap().unwrap();
        let relay = swap.take_relay().expect("a committed handover leaves its relay");
        (relay, tx, lines, swap)
    }
}

fn tool_names(line: &str) -> Vec<String> {
    let v = json::parse(line).unwrap();
    v.pointer("/result/tools")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

#[test]
fn a_swap_keeps_buffered_input_and_handshake() {
    let t = Temp::new("hs-buffer");
    let mut s = Session::start(t.path(), child_target(t.path(), &[]), false, None);
    send(&s.tx, json!({"jsonrpc": "2.0", "id": "list0", "method": "tools/list"}));
    let before = tool_names(&s.lines.answer("list0"));
    s.swap.request(VERSION);
    // One read holds a whole request and half of the next.
    let b2 = format!("{}\n", pid_call("b2", 0));
    let (head, tail) = b2.split_at(b2.len() / 2);
    // The tail is the reader's next read, made only once its buffer (the
    // half after `b1`) is used up: it is still buffered at the boundary.
    s.tx.send(format!("{}\n{head}", pid_call("b1", 0)).into_bytes()).unwrap();
    s.tx.send(tail.as_bytes().to_vec()).unwrap();
    let me = std::process::id();
    let b1 = pid_of(&s.lines.answer("b1"));
    let b2 = pid_of(&s.lines.answer("b2"));
    assert_ne!(b1, me, "the buffered request was served by the child");
    assert_eq!(b1, b2, "the completed partial one too");
    send(&s.tx, json!({"jsonrpc": "2.0", "id": "list1", "method": "tools/list"}));
    assert_eq!(tool_names(&s.lines.answer("list1")), before, "the same profile (claude-code: full)");
    assert_eq!(s.lines.count("\"protocolVersion\""), 1, "no second initialize reply");
    let (relay, _) = s.relay();
    assert!(relay.wait().unwrap().success());
}

#[test]
fn a_handover_with_a_request_in_flight() {
    let t = Temp::new("hs-inflight");
    let mut s = Session::start(t.path(), child_target(t.path(), &[]), false, None);
    send(&s.tx, pid_call("r1", 800));
    // Asked for while r1 is being handled.
    atlas::protocol::test_wait_started("hs-r1");
    s.swap.request(VERSION);
    // A busy boundary: not yet, and the reader does not stall on it.
    send(&s.tx, pid_call("r2", 0));
    let r2 = pid_of(&s.lines.answer("r2"));
    let r1_at = s.lines.find("\"id\":\"r1\"");
    let r1 = pid_of(&s.lines.answer("r1"));
    // Idle now: this boundary may look long enough to see the last answer
    // (and any hook's after phase) finish.
    s.swap.set_glance(GLANCE);
    send(&s.tx, pid_call("r3", 0));
    let r3 = pid_of(&s.lines.answer("r3"));
    let changed = s.lines.find("notifications/tools/list_changed");
    assert_eq!(r1, std::process::id(), "the request in flight is answered by the old binary");
    assert_eq!(r2, r1, "so is one read while it was in flight");
    assert_ne!(r3, r1, "the next one at an idle boundary by the child");
    assert!(r1_at < changed, "the swap waited for that response");
    let (relay, _) = s.relay();
    assert!(relay.wait().unwrap().success());
}

#[test]
fn a_handover_waits_for_hooks_in_flight() {
    let t = Temp::new("hs-hooks");
    let mut s = Session::start(t.path(), child_target(t.path(), &[]), true, None);
    let ev = json!({"event": "PreToolUse", "session_id": "s1", "tool_name": TEST_SLOW_HOOK, "tool_input": {"tag": "hs-hook-h1"}, "tool_use_id": "u1"});
    send(&s.tx, json!({"jsonrpc": "2.0", "id": "h1", "method": "tools/call", "params": {"name": "hook", "arguments": ev}}));
    // Asked for while the hook is being worked.
    atlas::protocol::test_wait_started("hs-hook-h1");
    s.swap.request(VERSION);
    send(&s.tx, pid_call("r2", 0));
    assert_eq!(pid_of(&s.lines.answer("r2")), std::process::id(), "a boundary with a hook in flight is not the swap's");
    let h1_at = s.lines.find("\"id\":\"h1\"");
    // Idle now: this boundary may look long enough to see the last answer
    // (and any hook's after phase) finish.
    s.swap.set_glance(GLANCE);
    send(&s.tx, pid_call("r3", 0));
    let r3 = pid_of(&s.lines.answer("r3"));
    let changed = s.lines.find("notifications/tools/list_changed");
    assert_ne!(r3, std::process::id(), "the child serves after the hook");
    assert!(h1_at < changed, "the swap waited for the hook in flight");
    let (relay, lines) = s.relay();
    assert!(relay.wait().unwrap().success());
    assert_eq!(lines.count("\"id\":\"h1\""), 1, "the hook was answered once");
}

#[test]
fn a_handover_with_a_tool_shape_change_sends_list_changed() {
    let t = Temp::new("hs-shape");
    // The staged binary serves another tool list (the pull profile hides `hook`).
    let mut s = Session::start(t.path(), child_target(t.path(), &[("ATLAS_PROFILE", "pull")]), false, None);
    send(&s.tx, json!({"jsonrpc": "2.0", "id": "list0", "method": "tools/list"}));
    let before = tool_names(&s.lines.answer("list0"));
    assert!(before.iter().any(|n| n == "hook"), "{before:?}");
    s.swap.request(VERSION);
    send(&s.tx, pid_call("p1", 0));
    let p1 = s.lines.find("\"id\":\"p1\"");
    let changed = s.lines.find("notifications/tools/list_changed");
    assert!(changed < p1, "told before the child's first answer");
    send(&s.tx, json!({"jsonrpc": "2.0", "id": "list1", "method": "tools/list"}));
    let after = tool_names(&s.lines.answer("list1"));
    assert!(!after.iter().any(|n| n == "hook"), "the next tools/list is the new shape: {after:?}");
    let (relay, _) = s.relay();
    assert!(relay.wait().unwrap().success());
}

#[test]
fn a_parent_relays_stdio_to_the_new_child() {
    let t = Temp::new("hs-relay");
    let sock = t.path().join("h.sock");
    let mut s = Session::start(t.path(), child_target(t.path(), &[]), true, Some(sock.clone()));
    // The first boundary may come while the hook worker opens its store.
    s.swap.set_glance(GLANCE);
    s.swap.request(VERSION);
    send(&s.tx, pid_call("c0", 0));
    let child = pid_of(&s.lines.answer("c0"));
    assert_ne!(child, std::process::id());
    let Session { tx, mut lines, served, swap } = s;
    served.join().unwrap().unwrap();
    let relay = swap.take_relay().expect("committed");
    assert_eq!(relay.pid(), child);
    eprintln!("hotswap pause ms={}", relay.pause.as_millis());
    // The old process's hook socket is gone: a hook that connects now
    // finds no server there (the `ask` miss path) and tries the next marker.
    assert!(atlas::hook_socket::ask(&sock, b"{}", Duration::from_secs(1)).is_none(), "the old socket takes no hook after the commit");
    for i in 1..=5 {
        send(&tx, pid_call(&format!("c{i}"), 0));
        assert_eq!(pid_of(&lines.answer(&format!("c{i}"))), child, "request {i} went through the relay");
    }
    drop(tx);
    let st = relay.wait().unwrap();
    assert!(st.success(), "the relay ends with the child's exit code: {st:?}");
}

#[test]
fn a_failed_handover_keeps_serving_on_the_old_binary() {
    let t = Temp::new("hs-fail");
    let me = std::process::id();
    // Before the commit point, each way: no binary, a child that exits
    // before its reply, and a reply that does not match (another version).
    let cases: [(Target, &str, &str); 3] = [
        // Distinct versions: the reconnect notice is told once per version
        // in a process.
        (Target { program: t.path().join("no-such-binary"), ..child_target(t.path(), &[]) }, "997.0.0", "spawn"),
        (Target { args: vec!["--version".into()], ..child_target(t.path(), &[]) }, "998.0.0", "reply"),
        (child_target(t.path(), &[]), "999.0.0", "mismatch"),
    ];
    for (n, (target, to, step)) in cases.into_iter().enumerate() {
        let dir = t.path().join(format!("case{n}"));
        let mut s = Session::start(&dir, target, false, None);
        s.swap.request(to);
        for i in 0..atlas::hot_swap::MAX_TRIES + 1 {
            let id = format!("k{i}");
            send(&s.tx, pid_call(&id, 0));
            assert_eq!(pid_of(&s.lines.answer(&id)), me, "{step}: request {i} served by the old binary");
        }
        assert_eq!(s.swap.pending(), None, "{step}: given up after {} tries", atlas::hot_swap::MAX_TRIES);
        assert_eq!(s.lines.count("list_changed"), 0, "{step}");
        let log = std::fs::read_to_string(dir.join("update").join(atlas::update::SWAP_LOG)).unwrap();
        assert_eq!(
            log.lines().filter(|l| l.contains(&format!("fell-back {step} {to}"))).count() as u32,
            atlas::hot_swap::MAX_TRIES,
            "{step}: {log}"
        );
        assert!(log.lines().any(|l| l.ends_with(&format!("blocked {to}"))), "{step}: {log}");
        assert!(log.lines().any(|l| l.ends_with(&format!("told {to}"))), "{step}: the reconnect notice stands: {log}");
        let Session { tx, served, swap, .. } = s;
        drop(tx);
        served.join().unwrap().unwrap();
        assert!(swap.take_relay().is_none());
    }
}

/// The handover pause (boundary to first client byte at the child), over
/// several handovers. Run alone: `--ignored handover_pause_timings`.
#[test]
#[ignore]
fn handover_pause_timings() {
    let t = Temp::new("hs-timing");
    let (mut ms, mut chained) = (Vec::new(), Vec::new());
    for n in 0..7 {
        let dir = t.path().join(format!("run{n}"));
        let s = Session::start(&dir, child_target(&dir, &[]), true, None);
        s.swap.set_glance(GLANCE);
        s.swap.request(VERSION);
        send(&s.tx, pid_call("x", 0));
        let (relay, tx, mut lines, swap) = s.into_relay();
        // Two chained swaps, done by the relay.
        for i in 0..2 {
            swap.request(VERSION);
            send(&tx, pid_call(&format!("y{i}"), 0));
            lines.answer(&format!("y{i}"));
        }
        let p: Vec<f64> = relay.pauses().iter().map(|d| d.as_secs_f64() * 1e3).collect();
        ms.push(p[0]);
        chained.extend_from_slice(&p[1..]);
        drop(tx);
        relay.wait().unwrap();
    }
    for (what, v) in [("first", &mut ms), ("chained", &mut chained)] {
        v.sort_by(f64::total_cmp);
        eprintln!("hotswap pause ms ({what}, n={}): p50={:.1} max={:.1} all={v:?}", v.len(), v[v.len() / 2], v[v.len() - 1]);
    }
}

// ------------------------------------------------- fix round 1 (review of #492)

/// The live folder the children of [`child_target`] in `dir` mark in.
fn live_dir(dir: &Path) -> PathBuf {
    dir.join("child").join("home").join(atlas::server_check::LIVE_DIR)
}

/// The process ids of the children's markers in `dir`'s live folder (every
/// marker but this process's own).
fn child_markers(dir: &Path) -> Vec<u32> {
    let me = std::process::id();
    let Ok(rd) = std::fs::read_dir(live_dir(dir)) else { return Vec::new() };
    let mut pids: Vec<u32> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (_, server) = name.split_once('.')?;
            server.split('-').next()?.parse().ok()
        })
        .filter(|p| *p != me)
        .collect();
    pids.sort_unstable();
    pids
}

/// A swap with its own handshake wait, notify flag and time between tries.
fn swap_for(dir: &Path, target: Target, notify: bool, retry: Duration, wait: Duration) -> Swap {
    Swap::with_timing(target, Some(dir.join("update")), None, notify, retry, wait)
}

fn swap_log(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("update").join(atlas::update::SWAP_LOG)).unwrap_or_default()
}

/// A child whose `initialize` stalls ([`TEST_INIT_STALL_ENV`]) and the
/// hook socket its handshake sends one event to when it starts (a local
/// socket or pipe: the server code has no network code, tests/protocol.rs).
/// The receiver gets each handshake's start event; the child stalls until it
/// is answered ([`release`]), or until the listener's own deadline (the
/// longest hook budget). Keep the listener alive.
fn stalled_child(dir: &Path) -> (Target, atlas::hook_socket::Listener, mpsc::Receiver<atlas::hook_socket::Job>) {
    let stall = dir.join("stall");
    std::fs::create_dir_all(&stall).unwrap();
    let sock = stall.join(format!("{}.sock", std::process::id()));
    let (tx, rx) = mpsc::channel::<Option<atlas::hook_socket::Job>>();
    let (heard, started) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(Some(job)) = rx.recv() {
            let _ = heard.send(job);
        }
    });
    let l = atlas::hook_socket::listen(
        &sock,
        tx,
        atlas::tools::dedup::Announcer::default(),
        Some(Duration::from_millis(atlas::hook_budget::MAX_MS)),
        Duration::from_millis(100),
        atlas::hook_socket::any_peer(),
    )
    .unwrap();
    (child_target(dir, &[(TEST_INIT_STALL_ENV, &sock.to_string_lossy())]), l, started)
}

/// Ends a stalled child ([`stalled_child`]) in its handshake.
fn release(start: &atlas::hook_socket::Job) {
    if let atlas::hook_socket::Reply::Socket(_, a) = &start.reply {
        a.give(atlas::protocol::TEST_INIT_EXIT.into());
    }
}

/// M1: a child neither marks itself nor takes hooks before the commit
/// point, so a command hook sent during its handshake goes to the old
/// server, which answers it after the swap falls back.
#[test]
fn a_hook_during_the_handshake_is_answered_by_the_old_server() {
    let t = Temp::new("hs-m1");
    let me = std::process::id();
    let tag = atlas::restart::server_tag();
    let live = live_dir(t.path());
    // The old server marks under this process, as its children do.
    atlas::server_check::mark_in(&live, &tag, &tag).unwrap();
    let sock = atlas::server_check::socket_in(&live, &tag);
    let (target, _stall, started) = stalled_child(t.path());
    // A wait no loaded machine's child start outlasts: the child stalls in
    // its handshake until the test ends it, so the start event always comes
    // (a short wait raced the child's start and hung the test, #492 on Linux).
    let swap = swap_for(t.path(), target, true, Duration::from_secs(3600), Duration::from_secs(60));
    swap.set_glance(GLANCE);
    let mut s = Session::start_with(t.path(), swap, true, Some(sock));
    s.swap.request(VERSION);
    send(&s.tx, pid_call("k0", 0));
    // The child is in its handshake.
    let start = started.recv().unwrap();
    assert_eq!(child_markers(t.path()), Vec::<u32>::new(), "no child marker before the commit point");
    let hook = json!({"hook_event_name": "PreToolUse", "session_id": "s1", "tool_name": TEST_PID_HOOK, "tool_input": {}});
    let route = atlas::hook_socket::relay_in(&live, &tag, hook.to_string().as_bytes(), Duration::from_secs(20));
    assert_eq!(route, atlas::hook_socket::Route::Answered(me.to_string()), "the old server answered the hook");
    // The child dies in its handshake: the swap falls back.
    release(&start);
    assert_eq!(pid_of(&s.lines.answer("k0")), me, "the swap fell back");
    assert!(swap_log(t.path()).contains(&format!("fell-back reply {VERSION}")), "{}", swap_log(t.path()));
    let Session { tx, served, .. } = s;
    drop(tx);
    served.join().unwrap().unwrap();
}

/// A child that does not answer the replayed `initialize` within the
/// handshake wait is ended, and the old server serves on.
#[test]
fn a_child_that_times_out_falls_back() {
    let t = Temp::new("hs-timeout");
    let me = std::process::id();
    let (target, _stall, _started) = stalled_child(t.path());
    // The wait ends well before the stall does. Whether the child is still
    // starting or already stalled in its handshake when it ends, it has not
    // answered: the test does not wait on the start event, which a slow
    // child start never sends (that wait hung the test, #492 on Linux).
    let swap = swap_for(t.path(), target, true, Duration::from_secs(3600), Duration::from_millis(500));
    let mut s = Session::start_with(t.path(), swap, false, None);
    s.swap.request(VERSION);
    send(&s.tx, pid_call("k0", 0));
    assert_eq!(pid_of(&s.lines.answer("k0")), me, "served by the old binary");
    let log = swap_log(t.path());
    assert!(log.contains(&format!("fell-back reply {VERSION}")), "{log}");
    assert_eq!(s.swap.pending().as_deref(), Some(VERSION), "a timeout is a failed try, not the end: {log}");
    assert_eq!(s.lines.count("list_changed"), 0);
    let Session { tx, served, .. } = s;
    drop(tx);
    served.join().unwrap().unwrap();
}

/// M2 (Q1 "Keep old, retry"): a boundary with a call in flight longer than
/// the old drain bound is "not yet": no try is spent, the reader does not
/// wait, and the swap happens at the next idle boundary even though failed
/// tries wait an hour.
#[test]
fn a_busy_boundary_spends_no_try() {
    let t = Temp::new("hs-busy");
    let me = std::process::id();
    let swap = swap_for(t.path(), child_target(t.path(), &[]), true, Duration::from_secs(3600), atlas::hot_swap::HANDSHAKE_WAIT);
    let mut s = Session::start_with(t.path(), swap, false, None);
    // Longer than the hook budget's ceiling and the watchdog's grace.
    let busy = atlas::hook_budget::MAX_MS + 600;
    // Tags of their own: the started list is this process's, shared by
    // every test in it.
    send(&s.tx, pid_call("busy1", busy));
    atlas::protocol::test_wait_started("hs-busy1");
    s.swap.request(VERSION);
    send(&s.tx, pid_call("busy2", 0));
    assert_eq!(pid_of(&s.lines.answer("busy2")), me, "a busy boundary keeps the old binary");
    assert_eq!(pid_of(&s.lines.answer("busy1")), me);
    // Idle now: this boundary may look long enough to see the last answer
    // finish.
    s.swap.set_glance(GLANCE);
    send(&s.tx, pid_call("busy3", 0));
    assert_ne!(pid_of(&s.lines.answer("busy3")), me, "swapped at the next idle boundary");
    let log = swap_log(t.path());
    assert!(!log.contains("fell-back"), "no try was spent: {log}");
    let (relay, _) = s.relay();
    assert!(relay.wait().unwrap().success());
}

/// A child speaking another handover protocol refuses at once (exit 75):
/// the swap is given up on the first try.
#[test]
fn a_relay_changed_child_blocks_the_swap_at_once() {
    let t = Temp::new("hs-changed");
    let me = std::process::id();
    let target = child_target(t.path(), &[(atlas::hot_swap::HANDOVER_ENV, "0")]);
    let mut s = Session::start(t.path(), target, false, None);
    s.swap.request(VERSION);
    send(&s.tx, pid_call("k0", 0));
    assert_eq!(pid_of(&s.lines.answer("k0")), me);
    let log = swap_log(t.path());
    assert_eq!(log.matches("fell-back relay-changed").count(), 1, "{log}");
    assert!(log.contains(&format!("blocked {VERSION}")), "{log}");
    assert_eq!(s.swap.pending(), None);
    let Session { tx, served, .. } = s;
    drop(tx);
    served.join().unwrap().unwrap();
}

/// The binary started under another handover protocol refuses before it
/// reads anything, writes nothing to stdout and leaves no marker.
#[test]
fn a_foreign_handover_protocol_is_refused() {
    let t = Temp::new("hs-foreign");
    let target = child_target(t.path(), &[(atlas::hot_swap::HANDOVER_ENV, "0")]);
    let mut cmd = std::process::Command::new(&target.program);
    cmd.args(&target.args).envs(target.envs.iter().map(|(k, v)| (k, v))).current_dir(target.dir.as_ref().unwrap());
    let out = cmd.stdin(std::process::Stdio::null()).output().unwrap();
    assert_eq!(out.status.code(), Some(i32::from(atlas::hot_swap::EXIT_RELAY_CHANGED)), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty(), "{}", String::from_utf8_lossy(&out.stdout));
    assert_eq!(child_markers(t.path()), Vec::<u32>::new());
}

/// S1: with the notice off, a swap given up on is logged, not told.
#[test]
fn a_blocked_swap_with_notify_off_tells_nothing() {
    let t = Temp::new("hs-quiet");
    let me = std::process::id();
    let target = Target { program: t.path().join("no-such-binary"), ..child_target(t.path(), &[]) };
    let swap = swap_for(t.path(), target, false, Duration::ZERO, atlas::hot_swap::HANDSHAKE_WAIT);
    let mut s = Session::start_with(t.path(), swap, false, None);
    s.swap.request("996.0.0");
    for i in 0..atlas::hot_swap::MAX_TRIES {
        let id = format!("k{i}");
        send(&s.tx, pid_call(&id, 0));
        assert_eq!(pid_of(&s.lines.answer(&id)), me);
    }
    let log = swap_log(t.path());
    assert!(log.contains("blocked 996.0.0"), "{log}");
    assert!(!log.contains("told"), "notify off: no reconnect notice: {log}");
    let Session { tx, served, .. } = s;
    drop(tx);
    served.join().unwrap().unwrap();
}

/// Chained swaps (ruling b): the first relay does every later swap itself,
/// asked by the child (as its live check does) or directly, and reaps each
/// child it replaces: the process has exited and its marker and socket are
/// gone. One relay and one child remain.
#[test]
fn a_second_and_third_swap_reap_the_old_children() {
    let t = Temp::new("hs-chain");
    let me = std::process::id();
    let s = Session::start(t.path(), child_target(t.path(), &[]), false, None);
    s.swap.request(VERSION);
    send(&s.tx, pid_call("c1", 0));
    let mut s = s;
    let first = pid_of(&s.lines.answer("c1"));
    assert_ne!(first, me);
    let (relay, tx, mut lines, swap) = s.into_relay();
    // The child asks for the next release; its next answer comes after the
    // ask on its stdout, so the relay has it by then.
    send(&tx, json!({"jsonrpc": "2.0", "method": TEST_WANT_SWAP, "params": {"to": VERSION}}));
    send(&tx, pid_call("w1", 0));
    assert_eq!(pid_of(&lines.answer("w1")), first);
    assert_eq!(swap.pending().as_deref(), Some(VERSION), "the child's ask reached the relay");
    send(&tx, pid_call("c2", 0));
    let second = pid_of(&lines.answer("c2"));
    assert_ne!(second, first, "a second swap in the session");
    assert_eq!(relay.reaped(1, Duration::from_secs(30)), vec![first], "the first child reaped");
    swap.request(VERSION);
    send(&tx, pid_call("c3", 0));
    let third = pid_of(&lines.answer("c3"));
    assert_ne!(third, second, "a third swap");
    assert_eq!(relay.reaped(2, Duration::from_secs(30)), vec![first, second]);
    assert_eq!(relay.pid(), third);
    for p in [first, second] {
        assert_eq!(atlas::restart::server_live(&format!("{p} -")), Some(false), "child {p} exited");
    }
    assert_eq!(child_markers(t.path()), vec![third], "only the serving child's marker is left");
    #[cfg(unix)]
    for p in [first, second] {
        assert!(!live_dir(t.path()).join(format!("{p}.sock")).exists(), "child {p}'s socket removed");
    }
    assert_eq!(lines.count("notifications/tools/list_changed"), 3, "one per swap");
    assert_eq!(swap_log(t.path()).matches("committed").count(), 3, "{}", swap_log(t.path()));
    send(&tx, pid_call("c4", 0));
    assert_eq!(pid_of(&lines.answer("c4")), third);
    drop(tx);
    assert!(relay.wait().unwrap().success());
}

/// S4: startup jobs (models fetch, first index check, calibration) wait for
/// the first live check; a swap it asks for leaves them to the child, so
/// none runs in the process that becomes the relay. Given up, they run here.
#[test]
fn startup_jobs_are_left_to_the_child_of_an_early_swap() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    let t = Temp::new("hs-jobs");
    let ran = Arc::new(AtomicUsize::new(0));
    let job = |r: &Arc<AtomicUsize>| -> Box<dyn FnOnce() + Send> {
        let r = r.clone();
        Box::new(move || {
            r.fetch_add(1, Ordering::SeqCst);
        })
    };
    // The first check staged a release: the jobs wait for the swap.
    let swap = swap_for(t.path(), child_target(t.path(), &[]), true, Duration::ZERO, atlas::hot_swap::HANDSHAKE_WAIT);
    swap.defer_start(vec![job(&ran), job(&ran)]);
    swap.request(VERSION);
    swap.start_jobs();
    assert_eq!(ran.load(Ordering::SeqCst), 0, "a swap is due: the jobs wait");
    // No release: they run after the first check.
    let quiet = swap_for(t.path(), child_target(t.path(), &[]), true, Duration::ZERO, atlas::hot_swap::HANDSHAKE_WAIT);
    quiet.defer_start(vec![job(&ran)]);
    assert_eq!(ran.load(Ordering::SeqCst), 0, "not before the first check");
    quiet.start_jobs();
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

/// A session past its first swap, relayed to `first` with the client's
/// stdin still open.
fn relayed(dir: &Path) -> (Relay, mpsc::Sender<Vec<u8>>, Lines, Swap, u32) {
    let s = Session::start(dir, child_target(dir, &[]), false, None);
    s.swap.request(VERSION);
    send(&s.tx, pid_call("c1", 0));
    let mut s = s;
    let first = pid_of(&s.lines.answer("c1"));
    assert_ne!(first, std::process::id());
    let (relay, tx, lines, swap) = s.into_relay();
    (relay, tx, lines, swap, first)
}

/// The serving child crashes with `call` in flight and the client idle: the
/// relay ends at once, with the child's code (M1 of the second review).
fn crash_ends_the_relay(relay: Relay, tx: &mpsc::Sender<Vec<u8>>, call: &str) {
    // `relay.wait()`'s end comes as a line, so [`Lines::find`]'s bound turns
    // a relay that waits on the client into a failure, not a hang.
    let (end_tx, end_rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let st = relay.wait();
        let _ = end_tx.send(format!("relay ended code={:?}\n", st.map(|s| s.code())).into_bytes());
    });
    let tag = format!("hs-{call}");
    send(tx, json!({"jsonrpc": "2.0", "id": call, "method": "tools/call", "params": {"name": TEST_PID_TOOL, "arguments": {"ms": 0, "tag": tag, "exit": 7}}}));
    let mut end = Lines { rx: end_rx, seen: String::new() };
    end.find("relay ended");
    assert!(end.seen.contains("relay ended code=Ok(Some(7))"), "the crashed child's code: {}", end.seen);
}

#[test]
fn a_serving_child_that_crashes_ends_the_relay() {
    let t = Temp::new("hs-crash1");
    let (relay, tx, _lines, _swap, _) = relayed(t.path());
    crash_ends_the_relay(relay, &tx, "x1");
    drop(tx);
}

#[test]
fn a_chained_child_that_crashes_ends_the_relay() {
    let t = Temp::new("hs-crash2");
    let (relay, tx, mut lines, swap, first) = relayed(t.path());
    swap.request(VERSION);
    send(&tx, pid_call("c2", 0));
    assert_ne!(pid_of(&lines.answer("c2")), first, "a chained swap");
    crash_ends_the_relay(relay, &tx, "x2");
    drop(tx);
}

/// The serving child asks for a swap while it works a slow call: its stdin
/// reader handles the ask, so once the relay has it, the relay has read
/// (and tracks) the slow call sent before. A child answers calls one at a
/// time, so a fast call's answer would only come after the slow one's.
fn want_while_busy(tx: &mpsc::Sender<Vec<u8>>, swap: &Swap) {
    send(tx, json!({"jsonrpc": "2.0", "method": TEST_WANT_SWAP, "params": {"to": VERSION}}));
    assert_eq!(swap.wait_pending(Duration::from_secs(10)).as_deref(), Some(VERSION), "the child's ask reached the relay");
}

/// S1 of the second review: a chained boundary with a request in flight
/// stays on the serving child; the swap waits for an idle boundary.
#[test]
fn a_chained_swap_waits_for_a_request_in_flight() {
    let t = Temp::new("hs-chain-busy");
    let (relay, tx, mut lines, swap, first) = relayed(t.path());
    send(&tx, pid_call("s1", 3000));
    want_while_busy(&tx, &swap);
    send(&tx, pid_call("n1", 0));
    let n1 = pid_of(&lines.answer("n1"));
    let s1 = pid_of(&lines.answer("s1"));
    assert_eq!(s1, first);
    assert_eq!(n1, first, "a boundary with s1 in flight is not the swap's");
    assert_eq!(lines.count("notifications/tools/list_changed"), 1, "no second swap yet");
    send(&tx, pid_call("n2", 0));
    assert_ne!(pid_of(&lines.answer("n2")), first, "the next idle boundary swaps");
    drop(tx);
    assert!(relay.wait().unwrap().success());
}

/// S1 of the second review: a cancel ends the request in flight, so the
/// next boundary may swap before its answer.
#[test]
fn a_cancel_clears_the_request_in_flight_for_a_chained_swap() {
    let t = Temp::new("hs-chain-cancel");
    let (relay, tx, mut lines, swap, first) = relayed(t.path());
    send(&tx, pid_call("s1", 5000));
    want_while_busy(&tx, &swap);
    send(&tx, json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "s1"}}));
    send(&tx, pid_call("n1", 0));
    assert_ne!(pid_of(&lines.answer("n1")), first, "the cancel cleared s1: the swap went through");
    assert_eq!(lines.count("\"id\":\"s1\""), 0, "before any answer to s1");
    drop(tx);
    assert!(relay.wait().unwrap().success());
    // M1 of the third review: the relay returned only once the old child (still in its 5 s call) was reaped.
    assert!(!child_markers(t.path()).contains(&first), "the old child's marker is removed");
    assert!(!live_dir(t.path()).join(format!("{first}.sock")).exists(), "the old child's socket is removed");
}
