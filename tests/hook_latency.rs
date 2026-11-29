//! `cargo test --test hook_latency -- --ignored --nocapture`: what each hook
//! event costs by `mcp_tool` (a `hook` call on the server's stdio) and by the
//! command hook `atlas --hook` that hands the event to the same server's
//! socket (a Unix socket, a named pipe on Windows), and by the command hook
//! with no server to hand it to (a cold process). Real processes: a copy of
//! this test binary named `claude` plays Claude Code, so the server and every
//! hook process have it above them, as in a session. The same test also
//! shows the server drops an event a process that is not atlas writes to its
//! socket. `ATLAS_LATENCY_RUNS` (default 200) sets the events per row and
//! `ATLAS_LATENCY_OUT` a file the rows are appended to.
//!
//! The `mcp_tool` rows time the call on the server's stdio alone: Claude Code's
//! own cost of making the call is not in them, and a command hook's rows
//! include starting the process, which `mcp_tool` has none of.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use atlas::json;
use atlas::json::Value;
use common::*;

const INNER: &str = "ATLAS_LATENCY_INNER";

/// The events timed; `tp` is a transcript the session events read (the
/// checkpoints SessionEnd and PreCompact write need one).
fn events(tp: &str) -> Vec<(&'static str, Value)> {
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let base = |e: &str| json!({"event": e, "hook_event_name": e, "session_id": "S1", "cwd": cwd});
    let with = |mut v: Value, k: &str, x: Value| {
        if let Some(m) = v.as_object_mut() {
            m.insert(k.into(), x);
        }
        v
    };
    vec![
        ("UserPromptSubmit", with(base("UserPromptSubmit"), "prompt", json!("how does the widget cache evict?"))),
        ("PreToolUse", with(with(base("PreToolUse"), "tool_name", json!("Read")), "tool_input", json!({"file_path": "a.md"}))),
        ("PostToolUse", with(with(with(base("PostToolUse"), "tool_name", json!("Read")), "tool_input", json!({"file_path": "a.md"})), "tool_response", json!({"content": "x"}))),
        ("SubagentStart", with(with(base("SubagentStart"), "agent_id", json!("a1")), "agent_type", json!("general-purpose"))),
        ("SubagentStop", with(with(base("SubagentStop"), "agent_id", json!("a1")), "agent_type", json!("general-purpose"))),
        ("Stop", base("Stop")),
        // Appended: the forged event below is index 4.
        // A folder of its own: SessionStart looks at its cwd (is it a folder
        // of repositories, is it in a project), and the system temp folder
        // holds thousands of entries (about 5.7 s a call there).
        ("SessionStart", with(with(base("SessionStart"), "source", json!("startup")), "cwd", json!(std::path::Path::new(tp).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()))),
        ("SessionEnd", with(with(base("SessionEnd"), "reason", json!("other")), "transcript_path", json!(tp))),
        ("PreCompact", with(with(base("PreCompact"), "trigger", json!("auto")), "transcript_path", json!(tp))),
    ]
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[(((v.len() - 1) as f64) * p).round() as usize]
}

fn row(out: &mut Vec<String>, kind: &str, arm: &str, v: &mut [f64]) {
    let line = format!("| {kind} | {arm} | {:.2} | {:.2} | {} |", pct(v, 0.5), pct(v, 0.95), v.len());
    println!("{line}");
    out.push(line);
}

/// The event as a command hook's `atlas --hook`, from this process (the
/// playing Claude Code): its output.
fn hook_process(home: &std::path::Path, ev: &Value) -> String {
    let mut c = Command::new(bin()).arg("--hook").env("ATLAS_HOME", home).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(ev.to_string().as_bytes()).unwrap();
    String::from_utf8_lossy(&c.wait_with_output().unwrap().stdout).into_owned()
}

/// Git for Windows' `bin\bash.exe`, which Claude Code runs a command hook
/// in on Windows (`bash.exe -c "<command>"`, measured with Claude Code
/// 2.1.332: #446 review S-D), or `None` (another system, or no Git Bash).
fn git_bash() -> Option<std::path::PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let named = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(std::path::PathBuf::from);
    named.into_iter().chain([std::path::PathBuf::from(r"C:\Program Files\Git\bin\bash.exe")]).find(|p| p.is_file())
}

/// A plugin folder as a release ships it: `bin/atlas` (the launcher, read
/// from `scripts/launcher.sh` when the measure starts) beside `bin/atlas.exe`.
/// Its root, with forward slashes, as `${CLAUDE_PLUGIN_ROOT}` is.
fn plugin(root: &std::path::Path) -> String {
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts").join("launcher.sh"), bin_dir.join("atlas")).unwrap();
    std::fs::copy(bin(), bin_dir.join("atlas.exe")).unwrap();
    root.to_string_lossy().replace('\\', "/")
}

/// The time to run `c` with `input` on its stdin to its exit, in ms.
fn timed(c: &mut Command, input: &[u8]) -> f64 {
    let t = Instant::now();
    let mut p = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    p.stdin.take().unwrap().write_all(input).unwrap();
    let _ = p.wait_with_output().unwrap();
    t.elapsed().as_secs_f64() * 1e3
}

fn measure() {
    let runs: usize = std::env::var("ATLAS_LATENCY_RUNS").ok().and_then(|r| r.parse().ok()).unwrap_or(200);
    let fx = Fx::new("latency");
    let home = fx.tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let runner = git_bash().map(|b| (b, plugin(&fx.tmp.path().join("plugin"))));
    let transcript = fx.tmp.path().join("session.jsonl");
    let user = json!({"type": "user", "timestamp": "2020-01-01T00:00:00.000Z", "message": {"role": "user", "content": "how does the widget cache evict?"}});
    let usage = json!({"type": "assistant", "timestamp": "2020-01-01T00:00:01.000Z", "message": {"id": "m1", "usage": {"input_tokens": 50000}, "content": [{"type": "text", "text": "it evicts oldest first"}]}});
    std::fs::write(&transcript, format!("{user}\n{usage}\n")).unwrap();
    let tp = transcript.to_string_lossy().into_owned();
    let mut server = Command::new(bin())
        .arg("--db")
        .arg(&fx.db)
        .arg("--profile")
        .arg("full")
        .args(fx.specs.iter().flat_map(|(n, p)| ["--vault".to_string(), format!("{n}={}", p.display())]))
        .env("ATLAS_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = server.stdin.take().unwrap();
    let (tx, lines) = mpsc::channel::<String>();
    let stdout = server.stdout.take().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let (etx, errs) = mpsc::channel::<String>();
    let stderr = server.stderr.take().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(stderr).lines().map_while(Result::ok) {
            let _ = etx.send(l);
        }
    });
    let mut id = 0u64;
    let call = |stdin: &mut std::process::ChildStdin, msg: Value| -> String {
        writeln!(stdin, "{msg}").unwrap();
        lines.recv_timeout(Duration::from_secs(60)).expect("the server answers")
    };
    call(&mut stdin, json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "latency", "version": "1"}}}));
    writeln!(stdin, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
    // The marker is written at the server's start; wait for the socket by asking.
    let marker_dir = home.join("live-servers");
    let t0 = Instant::now();
    while !marker_dir.exists() || std::fs::read_dir(&marker_dir).map(|d| d.count() == 0).unwrap_or(true) {
        assert!(t0.elapsed() < Duration::from_secs(60), "the server wrote no marker");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut out = Vec::new();
    println!("| event | arm | median ms | p95 ms | n |");
    println!("|---|---|---|---|---|");
    // ATLAS_LATENCY_EVENTS=A,B times only those events (default: all).
    let only = std::env::var("ATLAS_LATENCY_EVENTS").ok();
    for (kind, ev) in events(&tp) {
        if only.as_ref().is_some_and(|o| !o.split(',').any(|k| k == kind)) {
            continue;
        }
        let mut mcp = Vec::new();
        let mut cmd = Vec::new();
        let mut shipped = Vec::new();
        let mut no_launcher = Vec::new();
        let input = ev.to_string().into_bytes();
        // One warm-up of each arm, then the runs, interleaved: every arm
        // sees the same machine.
        for i in 0..=runs {
            id += 1;
            let t = Instant::now();
            call(&mut stdin, json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "hook", "arguments": ev.clone()}}));
            let a = t.elapsed().as_secs_f64() * 1e3;
            let t = Instant::now();
            hook_process(&home, &ev);
            let b = t.elapsed().as_secs_f64() * 1e3;
            // The shipped hook as Claude Code runs it on Windows: Git Bash,
            // the plugin's `bin/atlas` launcher, then atlas.exe; and Git
            // Bash naming atlas.exe itself (no launcher).
            let through = runner.as_ref().map(|(bash, root)| {
                let run = |cmdline: String| timed(Command::new(bash).arg("-c").arg(cmdline).env("ATLAS_HOME", &home), &input);
                (run(format!("\"{root}/bin/atlas\" --hook")), run(format!("\"{root}/bin/atlas.exe\" --hook")))
            });
            if i > 0 {
                mcp.push(a);
                cmd.push(b);
                if let Some((s, n)) = through {
                    shipped.push(s);
                    no_launcher.push(n);
                }
            }
        }
        // hooks/hooks.json ships the per-call events as mcp_tool hooks, the
        // others as `atlas --hook`.
        let per_call = matches!(kind, "PreToolUse" | "PostToolUse");
        row(&mut out, kind, if per_call { "mcp_tool (server stdio, shipped hook)" } else { "mcp_tool (server stdio)" }, &mut mcp);
        row(&mut out, kind, "command hook, warm server", &mut cmd);
        if runner.is_some() {
            let label = if per_call { "Git Bash + launcher + atlas.exe, warm" } else { "Git Bash + launcher + atlas.exe, warm (shipped hook)" };
            row(&mut out, kind, label, &mut shipped);
            row(&mut out, kind, "Git Bash + atlas.exe, warm (no launcher)", &mut no_launcher);
        }
    }
    // What a process start costs with no hook work: atlas.exe printing its
    // version, and (Windows) Git Bash running nothing.
    let mut version = Vec::new();
    let mut bash_alone = Vec::new();
    for i in 0..=runs {
        let v = timed(Command::new(bin()).arg("--version"), b"");
        let b = runner.as_ref().map(|(bash, _)| timed(Command::new(bash).arg("-c").arg("exit 0"), b""));
        if i > 0 {
            version.push(v);
            bash_alone.extend(b);
        }
    }
    row(&mut out, "(none)", "atlas --version (process start, no work)", &mut version);
    if runner.is_some() {
        row(&mut out, "(none)", "Git Bash -c 'exit 0' (the runner, no command)", &mut bash_alone);
    }
    // The command hook with no server of this session to hand it to: a cold
    // process each time (another data folder holds no marker).
    let empty = fx.tmp.path().join("empty-home");
    std::fs::create_dir_all(&empty).unwrap();
    let (kind, ev) = events(&tp).remove(0);
    let mut cold = Vec::new();
    for i in 0..=(runs / 4).max(10) {
        let t = Instant::now();
        let mut c = Command::new(bin())
            .arg("--hook")
            .arg("--db")
            .arg(&fx.db)
            .env("ATLAS_HOME", &empty)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(ev.to_string().as_bytes()).unwrap();
        let _ = c.wait_with_output().unwrap();
        if i > 0 {
            cold.push(t.elapsed().as_secs_f64() * 1e3);
        }
    }
    row(&mut out, kind, "command hook, own process (cold)", &mut cold);

    // Where a command hook's fixed cost goes: the lineage read (a process
    // snapshot on Windows) that finds its Claude Code, which the hook and the
    // server's peer check each pay once.
    let mut lineage = Vec::new();
    for _ in 0..runs {
        let t = Instant::now();
        let _ = atlas::server_check::owner_here();
        lineage.push(t.elapsed().as_secs_f64() * 1e3);
    }
    row(&mut out, "(any)", "lineage read, in this process", &mut lineage);

    // A process that is not atlas writing to the socket is not answered, and
    // the server logs the refusal; atlas's own hooks were not refused.
    let forged = events(&tp).remove(4).1;
    let route = atlas::hook_socket::relay_in(&marker_dir, &atlas::restart::server_tag(), forged.to_string().as_bytes(), Duration::from_secs(10));
    println!("forged event from a process that is not atlas: {route:?}");
    assert_eq!(route, atlas::hook_socket::Route::Answered(String::new()));
    drop(stdin);
    let _ = server.wait();
    let log: Vec<String> = errs.try_iter().collect();
    let refused = log.iter().filter(|l| l.contains("an event was refused")).count();
    println!("server log: {refused} refusal(s)");
    assert_eq!(refused, 1, "only the forged event was refused: {log:?}");
    if let Ok(path) = std::env::var("ATLAS_LATENCY_OUT") {
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        for l in &out {
            writeln!(f, "{l}").unwrap();
        }
    }
}

#[test]
#[ignore = "a measurement: run it by name with --ignored --nocapture"]
fn hook_latency() {
    if std::env::var_os(INNER).is_some() {
        measure();
        return;
    }
    // This binary, named as Claude Code, runs the measurement as the parent
    // of the server and of every hook process.
    let t = Temp::new("latency-claude");
    let claude = t.path().join(if cfg!(windows) { "claude.exe" } else { "claude" });
    std::fs::copy(std::env::current_exe().unwrap(), &claude).unwrap();
    let status = Command::new(&claude).args(["--exact", "hook_latency", "--ignored", "--nocapture", "--test-threads", "1"]).env(INNER, "1").status().unwrap();
    assert!(status.success(), "the measurement failed");
}
