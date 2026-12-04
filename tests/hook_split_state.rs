//! #446 fix round 2 (ruling ATLAS-HOOKS 0053): PreToolUse and PostToolUse
//! are `mcp_tool` hooks (a `hook` call on the server's stdio), every other
//! event is `atlas --hook` handed to the same server over its hook socket.
//! The server's state stays one across the two transports: a launch the
//! stdio PreToolUse admits gives its brief to the socket's SubagentStart,
//! holds a builder slot that the socket's SubagentStop frees, writes its
//! dogfood row once (answer_won on the stdio path), and a subagent's
//! compaction told by the socket's PreCompact is carded once on its next
//! stdio tool call.
//!
//! Which crossings are in-memory state (review of fix round 2, S1; mutants
//! run in fix round 3): the brief and the compaction card are memory only,
//! and go red when the socket's events get a Hooks of their own. The slot's
//! release is filed in memory and in the store, so either alone frees it
//! (red only when both are skipped), and the judge row crosses no transport
//! (written by `answer_won` on stdio; red when `answer_won` writes nothing).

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

/// The server's stdio, as Claude Code holds it: `mcp_tool` hooks are
/// `tools/call hook` requests, each answered on a line of its own.
struct Stdio {
    tx: mpsc::Sender<Vec<u8>>,
    rx: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    id: u64,
}

impl Stdio {
    /// An `mcp_tool` hook's call, and the text of its answer.
    fn hook(&mut self, args: Value) -> String {
        self.id += 1;
        let id = format!("h{}", self.id);
        let m = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "hook", "arguments": args}});
        self.tx.send(format!("{m}\n").into_bytes()).unwrap();
        loop {
            while let Some(nl) = self.pending.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=nl).collect();
                let v = json::parse(String::from_utf8_lossy(&line).trim()).unwrap();
                if v["id"].as_str() == Some(id.as_str()) {
                    assert!(v.get("error").is_none() && v["result"]["isError"] != json!(true), "{v}");
                    return v["result"]["content"][0]["text"].as_str().unwrap_or("").to_string();
                }
            }
            // A server that ends without answering drops the sender: no hang.
            let more = self.rx.recv().expect("the server answered the stdio hook");
            self.pending.extend_from_slice(&more);
        }
    }
}

/// The command hook's stdin sent on the socket, and the server's answer.
fn send(sock: &Path, ev: Value) -> String {
    match ask(sock, ev.to_string().as_bytes(), WAIT) {
        Some(Route::Answered(s)) => s,
        other => panic!("the hook socket did not answer {ev}: {other:?}"),
    }
}

/// Hook settings with recall, compaction, a builder cap of one and the
/// enforced judge on, in a project, budgets long enough that no answer here
/// is the watchdog's.
fn settings(dir: &Path, log: &Path) -> Settings {
    use atlas::orchestrate::{Kind, KindSpec, OrchestrateSpec};
    use atlas::taskjudge::{ClassifierSettings, JudgeMode, ScoreSource};
    let mut s = Settings::from_config(None, &dir.join("state").join("index.sqlite")).unwrap();
    // The Recall answer, whose lane view shows the brief crossed over.
    s.recall.subagent_context = atlas::memory::settings::SubagentContext::Recall;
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
    let one = KindSpec { max: Some(1), ..Default::default() };
    let spec = OrchestrateSpec { enabled: Some(true), kinds: vec![(Kind::Builder, one)], ..Default::default() };
    s.orchestrate = atlas::orchestrate::resolve(Some(&spec), None, None, |_| None);
    s.orchestrate.judge.mode = JudgeMode::Enforced;
    s.orchestrate.judge.log = Some(log.to_path_buf());
    s.orchestrate.judge.classifier = ClassifierSettings { enabled: true, source: ScoreSource::Kind, ..Default::default() };
    s
}

fn seed(s: &Settings) {
    let mut store = MemoryStore::open(&s.store).unwrap();
    let mut w = store.writer().unwrap();
    let mut add = |key: &str, scope: &str, sub: &str, title: &str| {
        let d = Draft { title: title.into(), body: String::new(), reason: "seeding split state tests".into(), author: "t".into(), client: "t".into(), ..Draft::default() };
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

/// An agent as Claude Code records it: its meta file and transcript.
fn agent(dir: &Path, id: &str, tool_use_id: &str, brief: &str) {
    let meta = json!({"agentType": "builder", "isBuiltIn": false, "description": format!("job {id}"), "toolUseId": tool_use_id, "model": "opus"});
    write(&dir.join(format!("agent-{id}.meta.json")), &meta.to_string());
    let user = json!({"type": "user", "message": {"role": "user", "content": brief}});
    let usage = json!({"type": "assistant", "message": {"id": "m1", "usage": {"input_tokens": 2, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 998, "output_tokens": 0}}});
    write(&dir.join(format!("agent-{id}.jsonl")), &format!("{user}\n{usage}\n"));
}

fn rows(log: &Path) -> usize {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).count()
}


/// One server with both transports up: its stdio (`Stdio`) and its hook
/// socket (`send`), a project with a parent and a subagent transcript.
struct Rig {
    _t: Temp,
    log: std::path::PathBuf,
    stdio: Stdio,
    sock: std::path::PathBuf,
    agents: std::path::PathBuf,
    tp: String,
    cwd: String,
    brief_path: String,
    serving: std::thread::JoinHandle<()>,
}

impl Rig {
    fn new(name: &str) -> Rig {
        let t = Temp::new(name);
        let dir = t.path().to_path_buf();
        let log = dir.join("dogfood").join("log.jsonl");
        write(&log, "");
        let s = settings(&dir, &log);
        seed(&s);
        let proj = dir.join("proj");
        let parent = proj.join("s1.jsonl");
        let agents = proj.join("s1").join("subagents");
        let sub = agents.join("agent-a9f3c2.jsonl");
        transcript(&parent, 200_000, false);
        transcript(&sub, 100_000, true);
        let brief_file = dir.join("BRIEF_GADGET.md");
        write(&brief_file, "Kind: builder\nLane: build-7\nBuild the gadget exporter: it writes with temp files and renames them into place.\n");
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
        let mut r = Rig {
            log,
            stdio: Stdio { tx, rx: out_rx, pending: Vec::new(), id: 0 },
            sock,
            agents,
            tp: parent.to_string_lossy().into_owned(),
            cwd: dir.to_string_lossy().into_owned(),
            brief_path: brief_file.to_string_lossy().replace('\\', "/"),
            serving,
            _t: t,
        };
        // The stdio hook opens the hook state; the socket listens once it is answered.
        r.pre("", "TodoWrite", "warm", &json!({"todos": []}));
        r
    }

    /// A PreToolUse as hooks/hooks.json's mcp_tool hook sends it (every field
    /// text, the tool's input as its JSON text), and the answer.
    fn pre(&mut self, agent_id: &str, tool: &str, tool_use_id: &str, input: &Value) -> String {
        let ev = json!({"event": "PreToolUse", "session_id": "s1", "agent_id": agent_id, "tool_name": tool, "tool_use_id": tool_use_id, "transcript_path": self.tp,
            "cwd": self.cwd, "permission_mode": "default", "tool_prompt": input["prompt"].as_str().unwrap_or(""), "tool_input": input.to_string()});
        self.stdio.hook(ev)
    }

    fn launch(&mut self, lane: &str, tool_use_id: &str) -> String {
        let prompt = format!("Kind: builder\nLane: {lane}\nRead {} in full.", self.brief_path);
        let input = json!({"prompt": prompt, "description": "gadget", "model": "opus", "effort": "high", "subagent_type": "builder"});
        self.pre("", "Agent", tool_use_id, &input)
    }

    /// An admitted launch's agent as Claude Code records it, and its
    /// SubagentStart on the socket; the answer.
    fn start(&mut self, id: &str, tool_use_id: &str) -> String {
        agent(&self.agents, id, tool_use_id, &format!("Kind: builder\nLane: build-7\nRead {} in full.", self.brief_path));
        send(&self.sock, json!({"hook_event_name": "SubagentStart", "session_id": "s1", "agent_id": id, "agent_type": "builder", "transcript_path": self.tp}))
    }

    fn stop(&mut self, id: &str) {
        send(&self.sock, json!({"hook_event_name": "SubagentStop", "session_id": "s1", "agent_id": id, "agent_type": "builder", "transcript_path": self.tp,
            "last_assistant_message": "done", "stop_hook_active": false, "background_tasks": []}));
    }

    fn end(self) {
        drop(self.stdio);
        self.serving.join().unwrap();
    }
}

/// The brief a stdio launch files reaches the socket's SubagentStart.
#[test]
fn the_brief_crosses_from_stdio_to_the_socket() {
    let mut r = Rig::new("split-brief");
    let first = r.launch("build-7", "t-b1");
    assert!(!first.contains("\"deny\""), "{first}");
    let start = r.start("b1", "t-b1");
    assert!(start.contains("lane build-7") && start.contains("# brief"), "the stdio launch's brief did not reach the socket's SubagentStart: {start}");
    r.end();
}

/// The builder slot a stdio launch holds is freed by the socket's
/// SubagentStop. The release goes to this server's memory and to the store
/// (so another process sees it too), and either one frees the slot: this is
/// a state-and-store crossing, red only when both are skipped.
#[test]
fn the_slot_crosses_from_stdio_to_the_socket() {
    let mut r = Rig::new("split-slot");
    assert!(!r.launch("build-7", "t-b1").contains("\"deny\""));
    r.start("b1", "t-b1");
    let second = r.launch("OTHER", "t-b2");
    assert!(second.contains("\"permissionDecision\":\"deny\"") && !second.contains(atlas::hooks::GATE_OVERRUN), "the held slot: {second}");
    r.stop("b1");
    let third = r.launch("OTHER", "t-b3");
    assert!(!third.contains("\"deny\""), "the socket's SubagentStop did not free the stdio launch's slot: {third}");
    r.end();
}

/// The dogfood row of an admitted launch is written once, when its stdio
/// answer is out (`answer_won`, stdio only: no transport is crossed, the
/// socket events around it must leave it alone). A refused launch leaves no
/// row.
#[test]
fn the_judge_row_is_written_once_per_admitted_stdio_launch() {
    let mut r = Rig::new("split-row");
    assert!(!r.launch("build-7", "t-b1").contains("\"deny\""));
    r.start("b1", "t-b1");
    assert_eq!(rows(&r.log), 1, "the stdio launch's dogfood row");
    assert!(r.launch("OTHER", "t-b2").contains("\"deny\""));
    r.stop("b1");
    r.pre("", "TodoWrite", "sync", &json!({"todos": []}));
    assert_eq!(rows(&r.log), 1, "a refused launch and a socket stop wrote a row");
    assert!(!r.launch("OTHER", "t-b3").contains("\"deny\""));
    r.pre("", "TodoWrite", "sync2", &json!({"todos": []}));
    assert_eq!(rows(&r.log), 2, "one row per admitted launch");
    r.end();
}

/// A subagent's compaction told by the socket's PreCompact owes its card on
/// the next stdio tool call, once. No `compact_boundary` is written: only the
/// PreCompact's in-memory mark owes the card (a boundary alone would give it
/// from the transcript, whatever state saw the PreCompact).
#[test]
fn the_compaction_card_crosses_from_the_socket_to_stdio() {
    let mut r = Rig::new("split-card");
    let ls = json!({"command": "ls"});
    assert!(!r.pre("a9f3c2", "Bash", "c1", &ls).contains("atlas checkpoint"));
    let ev = json!({"hook_event_name": "PreCompact", "session_id": "s1", "agent_id": "a9f3c2", "trigger": "auto", "transcript_path": r.tp});
    send(&r.sock, ev);
    let card = r.pre("a9f3c2", "Bash", "c2", &ls);
    assert!(card.contains("atlas checkpoint"), "the socket's PreCompact gave no card on the stdio call: {card}");
    assert!(!r.pre("a9f3c2", "Bash", "c3", &ls).contains("atlas checkpoint"), "the card was given twice");
    r.end();
}
