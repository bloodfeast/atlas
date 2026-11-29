//! The hook socket on both systems (a Unix socket, a named pipe on
//! Windows): where a command hook's event goes, who may send on it, and its
//! framing. Nothing here is Unix-only.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use atlas::clients::Client;
use atlas::hook_socket::{any_peer, ask, dial, listen, read_frame, relay_in, write_frame, Conn, Job, Listener, Peer, Reply, Route};
use atlas::json::Value;
use atlas::server_check::{mark_in, peer_refusal, refusal_for, socket_in, HookRunner, Origin};
use common::*;

const WAIT: Duration = Duration::from_secs(10);

/// A process that has exited: its tag names no running process.
fn dead_tag() -> String {
    let mut c = std::process::Command::new(std::env::current_exe().unwrap());
    let child = c.arg("--list").stdout(std::process::Stdio::null()).spawn().unwrap();
    let pid = child.id();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    format!("{pid} -")
}

fn event(prompt: &str) -> Vec<u8> {
    format!(r#"{{"hook_event_name":"UserPromptSubmit","prompt":"{prompt}"}}"#).into_bytes()
}

/// A server on `sock` whose worker answers `echo:<prompt>`, and holds the
/// prompt `hold` without answering.
fn serve(sock: &Path, peer: Peer) -> Listener {
    let (tx, rx) = mpsc::channel::<Option<Job>>();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok(Some(job)) = rx.recv() {
            let prompt = job.args.get("prompt").and_then(Value::as_str).unwrap_or("").to_string();
            if prompt == "hold" {
                held.push(job);
            } else if let Reply::Socket(_, a) = &job.reply {
                a.give(format!("echo:{prompt}"));
            }
        }
    });
    listen(sock, tx, atlas::tools::dedup::Announcer::default(), Some(Duration::from_secs(5)), Duration::from_millis(100), peer).unwrap_or_else(|e| panic!("{}: {e}", sock.display()))
}

/// The socket path of a server with this process's pid, in a fresh folder.
fn own_socket(t: &Temp) -> (PathBuf, PathBuf, String) {
    let dir = t.path().join("live-servers");
    std::fs::create_dir_all(&dir).unwrap();
    let me = atlas::restart::server_tag();
    let sock = socket_in(&dir, &me);
    (dir, sock, me)
}

/// Where a command hook's event goes, by this session's markers: with none,
/// or a running server with no socket, it runs in the hook's own process; with
/// only stopped servers it is gone; a running server's socket answers it, and
/// one that takes it and says nothing in time is late.
#[test]
fn a_hook_goes_to_the_running_servers_socket_or_runs_here() {
    let t = Temp::new("relay");
    let (dir, sock, me) = own_socket(&t);
    let input = event("hi");
    assert!(matches!(relay_in(&t.path().join("none"), &me, &input, WAIT), Route::InProcess(_)), "no folder");
    mark_in(&dir, &me, &dead_tag()).unwrap();
    assert_eq!(relay_in(&dir, &me, &input, WAIT), Route::Gone);
    mark_in(&dir, &me, &me).unwrap();
    assert!(matches!(relay_in(&dir, &me, &input, WAIT), Route::InProcess(_)), "a running server with no socket");

    let server = serve(&sock, any_peer());
    assert_eq!(relay_in(&dir, &me, &input, WAIT), Route::Answered("echo:hi".into()));
    // Taken and never answered in time: late.
    assert_eq!(relay_in(&dir, &me, &event("hold"), Duration::from_millis(300)), Route::Late);
    // Many events in a row, as a session sends them.
    for i in 0..20 {
        assert_eq!(ask(&sock, &event(&format!("n{i}")), WAIT), Some(Route::Answered(format!("echo:n{i}"))));
    }
    drop(server);
}

/// A hook's connection says who it is: the server reads the pid of the
/// process at the other end (the kernel's word on Unix, the pipe client's
/// process id on Windows), and a peer it refuses gets no answer, so its
/// event is dropped and the hook prints nothing.
#[test]
fn the_server_reads_the_peers_pid_and_drops_a_refused_peers_event() {
    let t = Temp::new("peer");
    let (_, sock, _) = own_socket(&t);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    let verdicts: Peer = Arc::new(move |pid| {
        s.lock().unwrap().push(pid);
        if s.lock().unwrap().len() == 1 {
            Ok(())
        } else {
            Err("not this one".into())
        }
    });
    let server = serve(&sock, verdicts);
    assert_eq!(ask(&sock, &event("a"), WAIT), Some(Route::Answered("echo:a".into())));
    assert_eq!(ask(&sock, &event("b"), WAIT), Some(Route::Answered(String::new())), "a refused peer's event is dropped");
    assert_eq!(*seen.lock().unwrap(), vec![Some(std::process::id()); 2]);
    drop(server);
}

/// Bytes that are not a hook's frame, or an event the hook never sends, get
/// no answer and change nothing: the next hook is answered.
#[test]
fn bad_input_is_dropped_and_the_next_hook_is_answered() {
    let t = Temp::new("bad");
    let (_, sock, _) = own_socket(&t);
    let server = serve(&sock, any_peer());
    let raw = |bytes: &[u8]| {
        let mut c = dial(&sock).unwrap();
        c.set_timeouts(Some(Duration::from_secs(5)), Some(Duration::from_secs(5)));
        std::io::Write::write_all(&mut c, bytes).unwrap();
        read_frame(&mut c, 1 << 20).ok()
    };
    // A length over the cap; text that is not JSON; an event a hook never sends.
    assert_eq!(raw(&u32::MAX.to_be_bytes()), None);
    let mut junk = Vec::new();
    write_frame(&mut junk, b"not json").unwrap();
    assert_eq!(raw(&junk), None);
    let mut start = Vec::new();
    write_frame(&mut start, br#"{"hook_event_name":"SessionStart"}"#).unwrap();
    assert_eq!(raw(&start), None, "SessionStart runs in the hook's own process");
    assert_eq!(ask(&sock, &event("ok"), WAIT), Some(Route::Answered("echo:ok".into())));
    drop(server);
}

#[test]
fn a_frame_is_its_length_then_its_bytes() {
    let mut buf = Vec::new();
    write_frame(&mut buf, b"hello").unwrap();
    assert_eq!(buf, [0, 0, 0, 5, b'h', b'e', b'l', b'l', b'o']);
    assert_eq!(read_frame(&mut &buf[..], 16).unwrap(), b"hello");
    assert!(read_frame(&mut &buf[..], 4).is_err(), "over the cap");
    assert!(read_frame(&mut &buf[..7], 16).is_err(), "cut short");
    let mut empty = Vec::new();
    write_frame(&mut empty, b"").unwrap();
    assert_eq!(read_frame(&mut &empty[..], 16).unwrap(), b"");
}

fn procs(rows: &[(u32, u32, &str)]) -> Vec<(u32, u32, String)> {
    rows.iter().map(|(a, b, n)| (*a, *b, (*n).to_string())).collect()
}

/// S1: who may send events. The measured shapes: session (30) -> hook (40);
/// session -> bash -c (35, the Bash tool's shell) -> a script (50) or atlas
/// (45); another session (31) -> atlas (41).
#[test]
fn only_atlas_below_the_servers_claude_code_may_send() {
    let t = procs(&[
        (1, 0, "systemd"),
        (30, 1, "2.1.330"),
        (31, 1, "2.1.330"),
        (35, 30, "bash"),
        (40, 30, "atlas"),
        (41, 31, "atlas"),
        (45, 35, "atlas"),
        (50, 35, "python3"),
        (51, 30, "python3"),
        (52, 30, "atlas.exe"),
        (53, 30, "atlas-x86_64-unknown-linux-gnu"),
    ]);
    let ask = |peer: u32, judged: bool| peer_refusal(&t, peer, 30, |_| None, if judged { HookRunner::Direct } else { HookRunner::Unmeasured });
    assert_eq!(ask(40, true), None, "the hook runner's child");
    assert_eq!(ask(40, false), None);
    assert_eq!(ask(52, true), None, "atlas.exe");
    assert_eq!(ask(53, true), None, "the launcher's binary");
    assert!(ask(50, true).is_some_and(|w| w.contains("python3")), "a script of the Bash tool");
    assert!(ask(51, false).is_some_and(|w| w.contains("not atlas")), "a script, a hook runner not judged");
    assert!(ask(41, true).is_some_and(|w| w.contains("not below")), "another session's atlas");
    assert!(ask(45, true).is_some_and(|w| w.contains("`bash`")), "atlas started by the Bash tool, where the runner is measured");
    assert_eq!(ask(45, false), None, "not judged where the runner is not measured");
    assert!(ask(99, true).is_some_and(|w| w.contains("gone")));
}

/// #446 review S-A: on Windows the server judges its peer by Git Bash's
/// runner shape, so an `atlas --hook` the model's Bash tool runs (a forged
/// SubagentStop that would free a cap slot) is refused, and the shipped
/// hook (Git Bash, the launcher, atlas.exe) is taken.
#[test]
fn on_windows_the_bash_tools_atlas_may_not_send() {
    let t = procs(&[
        (30, 4, "claude.exe"),
        (31, 30, "bash.exe"),
        (32, 31, "bash.exe"),
        (33, 32, "sh.exe"),
        (40, 33, "atlas.exe"),
        (51, 30, "bash.exe"),
        (52, 51, "bash.exe"),
        (53, 52, "bash.exe"),
        (54, 53, "atlas.exe"),
    ]);
    assert_eq!(peer_refusal(&t, 40, 30, |_| None, HookRunner::GitBash), None, "the shipped hook");
    assert!(peer_refusal(&t, 54, 30, |_| None, HookRunner::GitBash).is_some_and(|w| w.contains("`bash`")), "the Bash tool's atlas");
    assert_eq!(peer_refusal(&t, 54, 30, |_| None, HookRunner::Unmeasured), None, "as before this fix: taken");
    if cfg!(windows) {
        assert_eq!(atlas::server_check::HOOK_RUNNER_HERE, HookRunner::GitBash);
    }
}

/// M3: only Claude Code's hooks are judged by what started them. Copilot
/// CLI and Gemini CLI run on node, opencode on bun, which count as Claude
/// Code, and their hooks come through a shell: refusing them would deny the
/// client's tool call.
#[test]
fn only_claude_codes_hooks_are_refused_for_their_origin() {
    let through = Origin::Through("bash".into());
    assert!(refusal_for(Client::Claude, &through).is_some());
    for c in [Client::Copilot, Client::Gemini, Client::OpenCode, Client::Codex] {
        assert_eq!(refusal_for(c, &through), None, "{c:?}");
    }
    for c in [Client::Claude, Client::Copilot, Client::Gemini, Client::OpenCode, Client::Codex] {
        assert_eq!(refusal_for(c, &Origin::Runner), None, "{c:?}");
    }
}

/// A Windows pipe is made once: a second server at a taken name is refused
/// (the first instance's flag), so a process that made the name first is
/// found out. Its name does not depend on the folder's length.
#[cfg(windows)]
#[test]
fn a_pipe_is_taken_once_and_its_name_ignores_the_folder_length() {
    let t = Temp::new("pipe-once");
    let (_, sock, _) = own_socket(&t);
    let first = serve(&sock, any_peer());
    let (tx, _rx) = mpsc::channel::<Option<Job>>();
    let again = listen(&sock, tx, atlas::tools::dedup::Announcer::default(), None, Duration::from_millis(100), any_peer());
    assert!(again.is_err(), "a second server took a taken pipe's name");
    drop(first);
    let long = t.path().join("p".repeat(300));
    let sock = socket_in(&long, &atlas::restart::server_tag());
    let server = serve(&sock, any_peer());
    assert_eq!(ask(&sock, &event("long"), WAIT), Some(Route::Answered("echo:long".into())));
    drop(server);
    let (name, pid) = atlas::hook_socket::pipe_name(&sock).unwrap();
    assert!(name.starts_with(r"\\.\pipe\atlas-hook-") && name.ends_with(&format!("-{pid}")) && name.len() < 80, "{name}");
}
