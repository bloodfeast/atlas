//! #446 review S-C: what the server keeps between hook events carries
//! across events sent on its hook socket (a named pipe on Windows, a Unix
//! socket elsewhere), as it did for `mcp_tool` hooks: a launch's brief
//! reaches its SubagentStart, and a subagent's compaction card is given on
//! its next tool call once. A hook run in its own process has neither (the
//! brief is read from the agent's transcript, the card's "once" is the
//! server's). The cap's pending launches over the socket are
//! `protocol::tests::socket_hooks_share_the_workers_state_and_a_late_answer_is_undone`.

mod common;

use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use atlas::hook_socket::{ask, Route};
use atlas::json;
use atlas::json::Value;
use atlas::memory::settings::Settings;
use atlas::memory::{Draft, MemoryStore};
use common::*;

const WAIT: Duration = Duration::from_secs(30);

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

/// Hook settings with recall and compaction on, in a project, budgets long
/// enough that no answer here is the watchdog's.
fn settings(dir: &Path) -> Settings {
    let mut s = default_settings(dir);
    // The Recall answer, whose lane view shows the brief crossed over.
    s.recall.subagent_context = atlas::memory::settings::SubagentContext::Recall;
    s
}

/// [`settings`] with `recall.subagent_context` as shipped (unset).
fn default_settings(dir: &Path) -> Settings {
    let mut s = Settings::from_config(None, &dir.join("state").join("index.sqlite")).unwrap();
    s.snapshot_secs = 0;
    s.recall.fts_floor = 0.0;
    s.recall.hybrid_fts_floor = 0.0;
    s.compact.claude = atlas::autocompact::ClaudeCompact { window: 1_000_000, ..Default::default() };
    s.compact.enabled = true;
    s.compact.window = 1_000_000;
    s.cap.warn_tokens = 285_000;
    s.cap.block_tokens = 450_000;
    s.graph = Some(std::sync::Arc::new(atlas::project::Graph { name: "proj".into(), ..atlas::project::Graph::default() }));
    s.hook_budget = Duration::from_millis(atlas::hook_budget::MAX_MS);
    s
}

fn seed(s: &Settings) {
    let mut store = MemoryStore::open(&s.store).unwrap();
    let mut w = store.writer().unwrap();
    let mut add = |key: &str, scope: &str, sub: &str, title: &str| {
        let d = Draft { title: title.into(), body: String::new(), reason: "seeding socket state tests".into(), author: "t".into(), client: "t".into(), ..Draft::default() };
        w.create(key, "journal", sub, scope, &d, None).unwrap();
    };
    add("journal:build-7:0001", "build-7", "brief", "Build the gadget exporter");
    add("journal:build-7:0002", "build-7", "next", "Wire the hooks");
    drop(w.commit());
}

/// A transcript of `ctx` context tokens whose last step is a Bash call;
/// `side` marks every record as a subagent's own transcript does.
fn transcript(path: &Path, ctx: u64, side: bool) {
    let rec = |kind: &str, id: &str, content: Value, c: u64| {
        let mut v = json!({"type": kind, "timestamp": "2020-01-01T00:00:00.000Z", "message": {"id": id, "usage": {"input_tokens": c}, "content": content}});
        if side {
            if let Some(m) = v.as_object_mut() {
                m.insert("isSidechain".into(), json!(true));
            }
        }
        v.to_string()
    };
    let lines = [
        rec("user", "", json!([{"type": "text", "text": "fix the exporter"}]), 0),
        rec("assistant", "m1", json!([{"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "src/export.rs"}}]), ctx - 10000),
        rec("user", "", json!([{"type": "tool_result", "tool_use_id": "t1", "content": "fn export() {}"}]), 0),
        rec("assistant", "m2", json!([{"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "cargo test"}}]), ctx),
    ];
    write(path, &(lines.join("\n") + "\n"));
}

/// The command hook's stdin sent on the socket, and the server's answer.
fn send(sock: &Path, ev: Value) -> String {
    match ask(sock, ev.to_string().as_bytes(), WAIT) {
        Some(Route::Answered(s)) => s,
        other => panic!("the hook socket did not answer {ev}: {other:?}"),
    }
}

#[test]
fn a_brief_and_a_subagents_card_carry_across_socket_events() {
    let t = Temp::new("socket-state");
    let dir = t.path().to_path_buf();
    let s = settings(&dir);
    seed(&s);
    let proj = dir.join("proj");
    let parent = proj.join("s1.jsonl");
    let sub = proj.join("s1").join("subagents").join("agent-a9f3c2.jsonl");
    transcript(&parent, 200_000, false);
    transcript(&sub, 100_000, true);
    let tp = parent.to_string_lossy().into_owned();

    let vault = dir.join("vault");
    write(&vault.join("A.md"), "# A\n\nalpha\n");
    let mut server = server_with(&[("v".into(), vault)], &dir.join("state").join("vaults.sqlite"));
    // Named by a server pid, as a marker's socket is: this process's.
    let sock = dir.join(format!("{}.sock", std::process::id()));
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let input = BufReader::new(ChanReader { rx, buf: Vec::new(), at: 0 });
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let at = sock.clone();
    let serving = std::thread::spawn(move || {
        atlas::protocol::serve_with_hooks_every(&mut server, Some(s), None, input, ChanWriter(out_tx), atlas::restart::REFRESH_EVERY, Some(at)).unwrap();
    });
    // One stdio hook first: the hook state is open and the socket listens
    // once it is answered.
    let warm = json!({"event": "PreToolUse", "session_id": "s1", "tool_name": "TodoWrite", "tool_input": {"todos": []}, "tool_use_id": "warm"});
    let m = json!({"jsonrpc": "2.0", "id": "warm", "method": "tools/call", "params": {"name": "hook", "arguments": warm}});
    tx.send(format!("{m}\n").into_bytes()).unwrap();
    // A server that ends without answering drops the sender: no hang.
    out_rx.recv().expect("the server answered the stdio hook");

    // The launch's brief, then its SubagentStart: each its own connection.
    let brief = "Lane: build-7\nContinue the gadget exporter: it writes with temp files and renames them into place.";
    let launch = json!({"hook_event_name": "PreToolUse", "session_id": "s1", "tool_name": "Agent", "tool_use_id": "t-a1", "transcript_path": tp,
        "tool_input": {"description": "d", "subagent_type": "general-purpose", "prompt": brief}});
    let pre = send(&sock, launch);
    assert!(!pre.contains("\"deny\""), "{pre}");
    let start = send(&sock, json!({"hook_event_name": "SubagentStart", "session_id": "s1", "agent_id": "a1", "agent_type": "general-purpose", "transcript_path": tp}));
    assert!(start.contains("lane build-7") && start.contains("# brief"), "the launch's brief did not reach its SubagentStart: {start}");

    // A subagent's compaction: its card on its next tool call, once.
    let call = || send(&sock, json!({"hook_event_name": "PreToolUse", "session_id": "s1", "agent_id": "a9f3c2", "tool_name": "Bash", "tool_input": {"command": "ls"}, "transcript_path": tp}));
    assert!(!call().contains("atlas checkpoint"));
    send(&sock, json!({"hook_event_name": "PreCompact", "session_id": "s1", "agent_id": "a9f3c2", "trigger": "auto", "transcript_path": tp}));
    let boundary = json!({"isSidechain": true, "type": "system", "subtype": "compact_boundary", "timestamp": "2020-01-01T00:00:00.000Z",
        "compactMetadata": {"trigger": "auto", "preTokens": 100000, "postTokens": 9000, "durationMs": 12000}});
    std::fs::OpenOptions::new().append(true).open(&sub).unwrap().write_all(format!("{boundary}\n").as_bytes()).unwrap();
    let card = call();
    assert!(card.contains("atlas checkpoint"), "the agent's card was not given after its compaction: {card}");
    assert!(!call().contains("atlas checkpoint"), "the card was given twice");

    drop(tx);
    serving.join().unwrap();
}

/// The shipped default over the socket: the server's setup sets the Binding
/// compiler, so a start whose brief declares a lane is given that lane's
/// Binding block, not the Recall fallback's lane view.
#[test]
fn the_default_gives_the_binding_block_over_the_socket() {
    let t = Temp::new("socket-binding-default");
    let dir = t.path().to_path_buf();
    let s = default_settings(&dir);
    seed(&s);
    let parent = dir.join("proj").join("s1.jsonl");
    transcript(&parent, 200_000, false);
    let tp = parent.to_string_lossy().into_owned();
    let vault = dir.join("vault");
    write(&vault.join("A.md"), "# A\n\nalpha\n");
    let mut server = server_with(&[("v".into(), vault)], &dir.join("state").join("vaults.sqlite"));
    let sock = dir.join(format!("{}.sock", std::process::id()));
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let input = BufReader::new(ChanReader { rx, buf: Vec::new(), at: 0 });
    let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
    let at = sock.clone();
    let serving = std::thread::spawn(move || {
        atlas::protocol::serve_with_hooks_every(&mut server, Some(s), None, input, ChanWriter(out_tx), atlas::restart::REFRESH_EVERY, Some(at)).unwrap();
    });
    let warm = json!({"event": "PreToolUse", "session_id": "s1", "tool_name": "TodoWrite", "tool_input": {"todos": []}, "tool_use_id": "warm"});
    let m = json!({"jsonrpc": "2.0", "id": "warm", "method": "tools/call", "params": {"name": "hook", "arguments": warm}});
    tx.send(format!("{m}\n").into_bytes()).unwrap();
    out_rx.recv().expect("the server answered the stdio hook");

    let brief = "Lane: build-7\nContinue the gadget exporter: it writes with temp files and renames them into place.";
    let launch = json!({"hook_event_name": "PreToolUse", "session_id": "s1", "tool_name": "Agent", "tool_use_id": "t-a1", "transcript_path": tp,
        "tool_input": {"description": "d", "subagent_type": "general-purpose", "prompt": brief}});
    assert!(!send(&sock, launch).contains("\"deny\""));
    let start = send(&sock, json!({"hook_event_name": "SubagentStart", "session_id": "s1", "agent_id": "a1", "agent_type": "general-purpose", "transcript_path": tp}));
    assert!(start.contains("atlas binding: lane build-7") && start.contains("journal:build-7:0002@"), "no Binding block at the start: {start}");
    assert!(!start.contains("# brief"), "the start was the Recall fallback: {start}");

    drop(tx);
    serving.join().unwrap();
}
