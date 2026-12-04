//! The real binary over pipes: initialize, tools/list, tools/call; and many
//! processes sharing one database.

mod common;

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use common::*;
use atlas::json::{Value};
use atlas::json;

fn run(specs: &[(String, PathBuf)], db: &Path, lines: &[Value]) -> Vec<Value> {
    let mut cmd = Command::new(bin());
    for (n, p) in specs {
        cmd.arg("--vault").arg(format!("{n}={}", p.display()));
    }
    // The full profile: these round trips pin today's surface.
    cmd.arg("--db").arg(db).arg("--profile").arg("full").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn atlas");
    {
        let mut stdin = child.stdin.take().unwrap();
        for l in lines {
            writeln!(stdin, "{l}").unwrap();
        }
        writeln!(stdin, "this is not json").unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "exit {:?}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8(out.stdout).unwrap();
    stdout.lines().map(|l| atlas::json::parse(l).unwrap_or_else(|e| panic!("non-JSON on stdout: {l:?}: {e}"))).collect()
}

#[test]
fn round_trip_through_the_binary() {
    let fx = Fx::new("p-round");
    let msgs = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "pipe-test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "read_note", "arguments": {"vault": "perf", "path": "Ideas/PI-002 Throttle.md"}}}),
        json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "read_note", "arguments": {"vault": "perf", "path": "../escape.md"}}}),
        json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "append_history", "arguments": {"vault": "perf", "path": "Index.md", "text": "touched over a pipe", "date": "2026-10-08", "reason": "pipe round-trip test of a write"}}}),
        json!({"jsonrpc": "2.0", "id": 6, "method": "nope"}),
        json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "delete_note", "arguments": {}}}),
        json!({"jsonrpc": "2.0", "id": 8, "method": "ping"}),
    ];
    let out = run(&fx.specs, &fx.db, &msgs);
    assert_eq!(out.len(), 9, "{out:#?}");
    let init = &out[0]["result"];
    assert_eq!(init["protocolVersion"], json!("2025-06-18"));
    assert_eq!(init["serverInfo"]["name"], json!("atlas"));
    let instr = init["instructions"].as_str().unwrap();
    // Three lines: what is served, the habits paragraph (#186), whose
    // budget xtask/src/skill.rs checks, and the style rule (#274). No user
    // rule is injected.
    let lines: Vec<&str> = instr.lines().collect();
    let [served, guide, style] = lines[..] else { panic!("the served line, the guide, then the style rule: {instr}") };
    assert!(served.starts_with("Markdown vaults served: perf (Research Log)"), "{instr}");
    assert_eq!(guide, atlas::tools::GUIDE, "{instr}");
    assert_eq!(style, atlas::tools::STYLE, "{instr}");
    assert!(guide.contains("recall") && guide.contains("handoff") && guide.contains("atlas://help"), "{instr}");
    let tools = out[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 15, "the listed tools, track_write its own; the full tools stay callable");
    assert!(tools.iter().any(|t| t["name"] == json!("section")) && tools.iter().any(|t| t["name"] == json!("grep")), "the core read verbs");
    assert!(tools.iter().any(|t| t["name"] == json!("symbol")), "the code index answers through symbol");
    // The core verbs are always loaded; every other tool stays deferred,
    // lookup and symbol among them (journal:ATLAS-EFFICIENCY:0004: 12 calls a
    // week for 627 bytes in every agent's context).
    let mut always: Vec<&str> = tools.iter().filter(|t| t["_meta"]["anthropic/alwaysLoad"] == json!(true)).map(|t| t["name"].as_str().unwrap()).collect();
    always.sort_unstable();
    assert_eq!(always, ["grep", "recall", "search", "section"]);
    assert_eq!(tools.iter().filter(|t| t.get("_meta").is_some()).count(), 4);
    for t in tools {
        let d = t["description"].as_str().unwrap();
        assert!(d.len() < 300, "long description for {}", t["name"]);
        assert!(t["inputSchema"]["type"] == json!("object"));
    }
    let read = &out[2]["result"];
    assert_eq!(read["isError"], json!(false));
    // Text by default: one line naming the note and its hash, then the note as written.
    let text = read["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("perf:Ideas/PI-002 Throttle.md sha256=") && text.ends_with(IDEA_2), "{text}");
    assert_eq!(text.lines().count(), IDEA_2.lines().count() + 1);
    assert!(read.get("structuredContent").is_none(), "the answer is sent once");
    assert_eq!(out[3]["result"]["isError"], json!(true));
    assert!(out[3]["result"]["content"][0]["text"].as_str().unwrap().contains("path rejected"));
    assert_eq!(out[4]["result"]["isError"], json!(false));
    assert_eq!(out[5]["error"]["code"], json!(-32601));
    assert_eq!(out[6]["error"]["code"], json!(-32602));
    assert_eq!(out[7]["result"], json!({}));
    assert_eq!(out[8]["error"]["code"], json!(-32700));
    assert_eq!(out[8]["id"], Value::Null);
    // The client name from initialize reached the audit log.
    let conn = atlas::db::Connection::open(&fx.db).unwrap();
    let client: String = conn.query_row("SELECT client FROM writes", [], |r| r.get(0)).unwrap();
    assert_eq!(client, "pipe-test");
}

#[test]
fn twelve_processes_never_share_an_id() {
    let fx = Fx::new("p-twelve");
    const PROCS: usize = 12;
    const EACH: usize = 10;
    let mut handles = Vec::new();
    for p in 0..PROCS {
        let specs = fx.specs.clone();
        let db = fx.db.clone();
        handles.push(std::thread::spawn(move || {
            let mut msgs = vec![json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "clientInfo": {"name": format!("proc-{p}")}}})];
            for i in 0..EACH {
                // Mix in reads and other writes so the processes contend on everything.
                msgs.push(json!({"jsonrpc": "2.0", "id": 100 + i, "method": "tools/call", "params": {"name": "next_id", "arguments": {
                    "vault": "perf", "folder": "Ideas", "prefix": "PI-", "name": format!("From {p} {i}"), "content": "---\nid: {{id}}\n---\n", "reason": "concurrent id allocation test", "format": "json"}}}));
                msgs.push(json!({"jsonrpc": "2.0", "id": 200 + i, "method": "tools/call", "params": {"name": "append_history", "arguments": {
                    "vault": "perf", "path": "Index.md", "text": format!("proc {p} step {i}"), "date": "2026-10-08", "reason": "concurrent history append test"}}}));
                msgs.push(json!({"jsonrpc": "2.0", "id": 300 + i, "method": "tools/call", "params": {"name": "search", "arguments": {"query": "PI-"}}}));
            }
            run(&specs, &db, &msgs)
        }));
    }
    let mut ids = Vec::new();
    for h in handles {
        for r in h.join().unwrap() {
            let id = r["id"].as_i64().unwrap_or(-1);
            if (100..200).contains(&id) || (200..300).contains(&id) {
                assert_eq!(r["result"]["isError"], json!(false), "{r}");
            }
            if (100..200).contains(&id) {
                let body: Value = atlas::json::parse(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
                ids.push(body["id"].as_str().unwrap().to_string());
            }
        }
    }
    assert_eq!(ids.len(), PROCS * EACH);
    let unique: HashSet<&String> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "duplicate ids handed out");
    let mut nums: Vec<u32> = ids.iter().map(|i| i[3..].parse().unwrap()).collect();
    nums.sort();
    assert_eq!(nums, (3..3 + (PROCS * EACH) as u32).collect::<Vec<_>>(), "ids are not contiguous");
    let files = std::fs::read_dir(fx.perf().join("Ideas")).unwrap().count();
    assert_eq!(files, 2 + PROCS * EACH);
    // Every history append landed: no lost update between processes.
    let index = std::fs::read_to_string(fx.perf().join("Index.md")).unwrap();
    assert_eq!(index.matches(": proc ").count(), PROCS * EACH);
    // The audit mirror has one whole JSON line per write: nothing interleaved or lost.
    let log = std::fs::read_to_string(fx.db.with_file_name(atlas::store::AUDIT_LOG)).unwrap();
    let lines: Vec<Value> = log.lines().map(|l| atlas::json::parse(l).expect("torn audit line")).collect();
    assert_eq!(lines.len(), 2 * PROCS * EACH);
}

#[test]
fn rescan_flag_reports_and_exits() {
    let fx = Fx::new("p-rescan");
    let mut cmd = Command::new(bin());
    for (n, p) in &fx.specs {
        cmd.arg("--vault").arg(format!("{n}={}", p.display()));
    }
    let out = cmd.arg("--db").arg(&fx.db).arg("--rescan").output().unwrap();
    assert!(out.status.success());
    let v: Value = atlas::json::parse_bytes(&out.stdout).unwrap();
    assert_eq!(v["vaults"]["files"], json!(6));
    assert_eq!(v["vaults"]["parsed"], json!(6));
    assert_eq!(v["sources"]["files"], json!(0));
    let bad = Command::new(bin()).arg("--vault").arg("x").output().unwrap();
    assert!(!bad.status.success());
}

/// Property 1: nothing in the dependency graph or the source can reach the
/// network.
#[test]
fn no_network_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap();
    for bad in [
        "reqwest",
        "hyper",
        "ureq",
        "tokio",
        "mio",
        "socket2",
        "curl",
        "native-tls",
        "rustls",
        "h2",
        "async-std",
        "url",
        "trust-dns",
        "hickory",
        "openssl",
        "isahc",
        "attohttpc",
        "tungstenite",
    ] {
        assert!(!lock.contains(&format!("name = \"{bad}\"")), "network crate {bad} in Cargo.lock");
    }
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let section = |name: &str| {
        let s = manifest.split(name).nth(1).unwrap_or("");
        s.split("\n[").next().unwrap_or("").to_string()
    };
    let keys = |s: &str| -> Vec<String> {
        s.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .filter_map(|l| l.split_once('=').map(|x| x.0.trim().to_string()))
            .filter(|n| !n.is_empty())
            .collect()
    };
    // The dev-dependencies are atlas itself (its test seams) and proptest, for
    // the property tests in tests/proptest/. Neither brings a network crate
    // (the lock scan above).
    let dev = section("[dev-dependencies]");
    assert_eq!(keys(&dev), vec!["atlas".to_string(), "proptest".to_string()], "{dev}");
    assert!(dev.contains("path = \".\""), "{dev}");
    let deps = section("[dependencies]");
    let names = keys(&deps);
    // The two named exceptions: bundled SQLite, and the ed25519 check on
    // release manifests with its default features (random, PEM, X25519) off,
    // so it brings no dependency of its own.
    assert_eq!(names, vec!["rusqlite", "ed25519-compact"]);
    let ed = deps.lines().find(|l| l.starts_with("ed25519-compact")).unwrap();
    assert!(ed.contains("default-features = false") && !ed.contains("features = ["), "{ed}");
    let pkg = |name: &str| lock.split("[[package]]").find(|p| p.contains(&format!("name = \"{name}\""))).unwrap().to_string();
    assert!(!pkg("ed25519-compact").contains("dependencies"), "ed25519-compact pulls in a dependency");
    let mut files = Vec::new();
    let mut dirs = vec![root.join("src")];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.path().is_dir() {
                dirs.push(e.path());
            } else {
                files.push(e.path());
            }
        }
    }
    for path in files {
        let src = std::fs::read_to_string(&path).unwrap();
        // The bench may spawn an older build to compare against; the code
        // indexer spawns rust-analyzer and the language table's SCIP indexers
        // (and asks `npm root -g` where a Node one is)
        // (bounded, one at a time, off the query path); the platform module
        // lists processes (macOS `ps`); the model
        // download runs the system curl (setup and first start only, never
        // at query time); the release check restarts atlas on the binary it
        // just swapped in (session start only); `atlas run` spawns the command
        // the user names, from the command line only (never from a tool or
        // hook); the settings step runs `claude --version` (an interactive
        // offer only, for the min_version gate); the merge gate runs `gh pr view`
        // (PreToolUse on a `gh pr merge` only, with review roles configured;
        // Q-RV1); the PR digest reads the working directory's remotes and
        // branch with local `git` (PostToolUse on a `gh pr` command, with
        // `lean.pr_digest` on; no network); the PR events supervisor runs
        // `gh webhook forward` and `gh api` for the repository hooks
        // (`atlas pr-events serve`, command line only); the worktree ledger lists worktrees
        // with local `git worktree list` (an admitted Agent launch that declares
        // `Uses: worktree:NAME`, and `atlas worktrees`; no network). The restart point reads each
        // running agent's worktree head and status with local `git` (the server's
        // own thread, after a SubagentStart or SubagentStop; no network). The scheduled-restart
        // watch runs `needs-restarting -r` (Linux, where installed) and `softwareupdate --list --no-scan`
        // (macOS, hourly; the last background scan, no network) on its own thread. Nothing else spawns. Unsafe code lives only in the platform FFI and the
        // SIMD kernels (scan, embedding GEMM).
        let platform = path.parent().is_some_and(|p| p.ends_with("platform"));
        // `atlas track` (command line only, never the server) reads Jira and
        // Confluence through the system curl: its one spawn.
        let trackers_http = path.ends_with("trackers/http.rs");
        // The pr-events auto-start (`pr_events.autostart`, off by default)
        // starts one process at SessionStart: atlas itself, `pr-events serve`.
        let autostart = path.ends_with("pr_autostart.rs");
        // The project tracking sync (`project_tracking.atlassian.sync`, off by
        // default) starts one process after a lane event is queued: atlas
        // itself, `track sync --drain` (command line atlas sends to Jira, never
        // the server).
        let track_sync = path.ends_with("trackers/sync.rs");
        let spawns = path.ends_with("bench.rs") || path.ends_with("code_index.rs") || path.ends_with("models.rs") || path.ends_with("update.rs") || path.ends_with("run.rs") || path.ends_with("claude_settings.rs") || path.ends_with("reviews.rs") || path.ends_with("pr_digest.rs") || path.ends_with("card_agents.rs") || path.ends_with("pr_supervise.rs") || path.ends_with("worktree_ledger.rs") || path.ends_with("worktree_gc.rs") || path.ends_with("restart.rs") || path.ends_with("restart_warn.rs") || trackers_http || autostart || platform;
        // A hot swap starts the staged atlas binary (#191).
        let spawns = spawns || track_sync || path.ends_with("hot_swap.rs");
        // The owned SQLite binding (src/db): the C declarations, the one
        // module that calls them, and the wrapper's `Send` and column reads.
        let sqlite = path.parent().is_some_and(|p| p.ends_with("db"));
        let ffi = platform || sqlite || path.parent().is_some_and(|p| p.ends_with("hook_socket")) || path.ends_with("scan.rs") || path.ends_with("gemm.rs");
        // Only the server's code: not the test modules, not comments.
        let body = src.split("\n#[cfg(test)]\nmod ").next().unwrap_or(&src);
        // A test module the other modules' tests reach (the fake gh).
        let body = body.split("\n#[cfg(test)]\npub(crate) mod tests").next().unwrap_or(body);
        let code: String = body.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        // The PR events listener (`atlas pr-events serve`, command line only)
        // is the one socket: TCP, bound to 127.0.0.1 and nothing else, and it
        // never connects out (journal:ATLAS-USES:0009).
        let listens = path.ends_with("pr_listen.rs");
        if track_sync {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(exe)") && code.contains("\"track\", \"sync\", \"--drain\""), "{}", path.display());
        }
        if autostart {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(exe)") && code.contains("std::env::current_exe()"), "{}", path.display());
        }
        if listens {
            assert_eq!(code.matches("::bind(").count(), 1, "{}", path.display());
            assert!(code.contains("TcpListener::bind((Ipv4Addr::LOCALHOST, port))"), "{}", path.display());
            assert!(!code.contains("connect(") && !code.contains("UdpSocket") && !code.contains("ToSocketAddrs"), "{}", path.display());
        }
        // The hook socket (src/hook_socket.rs, with its unix.rs and windows.rs) is
        // a Unix-domain socket or a named pipe in the user's own folder and
        // namespace, never a network one: no `std::net` at all. Each transport
        // owns its `unsafe` (the peer pid, the umask, the pipe calls).
        let hook_socket = path.ends_with("hook_socket.rs");
        let hook_transport = path.parent().is_some_and(|p| p.ends_with("hook_socket"));
        if hook_socket {
            assert_eq!(code.matches("std::net").count(), 0, "{}", path.display());
            assert!(code.contains("mod unix;") && code.contains("mod windows;"), "{}", path.display());
        }
        if hook_transport && path.ends_with("unix.rs") {
            assert!(code.contains("std::os::unix::net::{UnixListener, UnixStream}"), "{}", path.display());
        }
        for bad in ["std::net", "TcpStream", "TcpListener", "UdpSocket", "ToSocketAddrs", "Command::new", "unsafe "] {
            if (spawns && bad == "Command::new")
                || (ffi && bad == "unsafe ")
                || (listens && matches!(bad, "std::net" | "TcpStream" | "TcpListener"))
            {
                continue;
            }
            assert!(!code.contains(bad), "{bad} in {}", path.display());
        }
        // The card's PR lookup spawns gh once, and nothing else.
        if path.ends_with("card_agents.rs") {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(\"gh\")"), "{}", path.display());
        }
        // The merge gate's one spawn is gh, and nothing else.
        if path.ends_with("reviews.rs") {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(\"gh\")"), "{}", path.display());
        }
        // The PR events supervisor's one spawn is gh, and nothing else.
        if path.ends_with("pr_supervise.rs") {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(\"gh\")"), "{}", path.display());
        }
        // The trackers transport's one spawn is curl (the binary atlas's
        // model downloads use), and nothing else.
        if trackers_http {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(&self.exe)") && code.contains("default_curl()"), "{}", path.display());
        }
        // The PR digest's one spawn is git, and nothing else.
        if path.ends_with("pr_digest.rs") {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(\"git\")"), "{}", path.display());
        }
        // The worktree ledger's one spawn is git, and nothing else.
        if path.ends_with("worktree_ledger.rs") {
            assert_eq!(code.matches("Command::new").count(), 1, "{}", path.display());
            assert!(code.contains("Command::new(\"git\")"), "{}", path.display());
        }
        // Worktree gc spawns git or docker through its one `call`, and atlas
        // itself (the hook's detached run), and nothing else.
        if path.ends_with("worktree_gc.rs") || path.ends_with("worktree_gc_docker.rs") {
            let n = if path.ends_with("worktree_gc.rs") { 2 } else { 0 };
            assert_eq!(code.matches("Command::new").count(), n, "{}", path.display());
            if n == 2 {
                assert!(code.contains("Command::new(program)") && code.contains("Command::new(&exe)"), "{}", path.display());
            }
            for (i, _) in code.match_indices("call(\"") {
                let rest = &code[i + 6..];
                assert!(rest.starts_with("git\"") || rest.starts_with("docker\""), "{}: {}", path.display(), &rest[..rest.len().min(20)]);
            }
        }
    }
}

/// A Windows client may write a UTF-8 byte order mark before its first
/// message; it is skipped rather than answered with a parse error.
#[test]
fn a_leading_byte_order_mark_is_ignored() {
    let fx = Fx::new("p-bom");
    let mut s = fx.server();
    let mut input = vec![0xEF, 0xBB, 0xBF];
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
    input.push(b'\n');
    let mut out = Vec::new();
    atlas::protocol::serve(&mut s, &input[..], &mut out).unwrap();
    let v: Value = atlas::json::parse_bytes(&out).unwrap();
    assert_eq!(v["id"], json!(7), "{v}");
    assert!(v.get("error").is_none(), "{v}");
}

/// The words a source file's `match` arms take, with the given indent, after
/// `from`. An arm under `#[cfg(feature = "dev")]` is skipped, so this holds with
/// and without `dev`. Read from the source so that a new arm cannot be missed.
fn arm_words(file: &str, from: &str, indent: usize, prefix: &str) -> Vec<String> {
    let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap();
    let body = &text[text.find(from).unwrap_or_else(|| panic!("{from} in {file}"))..];
    let mut out = Vec::new();
    let mut dev = false;
    for line in body.lines() {
        let at = line.len() - line.trim_start().len();
        if at == indent && line.trim() == "#[cfg(feature = \"dev\")]" {
            dev = true;
            continue;
        }
        if at == indent && line[at..].starts_with('"') && line.contains("=>") && !dev {
            let pats = line.split("=>").next().unwrap();
            let word = pats.split('|').next().unwrap().trim().trim_matches('"');
            if word.starts_with(prefix) {
                out.push(word.to_string());
            }
        }
        dev = false;
    }
    out
}

/// Every mode, subcommand and queue or ideas word, read from the source.
#[test]
fn help_lists_every_mode_and_subcommand() {
    let out = Command::new(bin()).arg("--help").output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let words = |line: &str| line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).map(str::to_string).collect::<Vec<_>>();
    let all = words(&text);
    let main_rs = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    let flags = arm_words("src/main.rs", "while let Some(a) = args.next() {", 12, "--");
    assert!(flags.len() > 25, "the arms were found: {flags:?}");
    for f in &flags {
        assert!(all.contains(f), "--help lacks {f}:\n{text}");
    }
    let subs = main_rs.split("const SUBCOMMANDS: &[&str] =").nth(1).unwrap().split_once('[').unwrap().1.split(']').next().unwrap();
    // A list laid out one word per line ends with a comma.
    let subs: Vec<&str> = subs.split(',').map(|w| w.trim().trim_matches('"')).filter(|w| !w.is_empty()).collect();
    assert!(subs.contains(&"ideas") && subs.len() > 5, "{subs:?}");
    for w in subs.iter().copied().chain(["digest", "crop", "doctor"]) {
        assert!(text.contains(&format!("  atlas {w} ")) || text.contains(&format!("  atlas {w}\n")), "--help lacks atlas {w}:\n{text}");
    }
    for (word, file) in [("queue", "src/queue.rs"), ("ideas", "src/ideas/cli.rs")] {
        let arms = arm_words(file, "pub fn cli(", 8, "");
        let arms: Vec<&String> = arms.iter().filter(|a| !a.starts_with('-')).collect();
        assert!(arms.len() > 4, "{file}: {arms:?}");
        let line = text.lines().find(|l| l.starts_with(&format!("  atlas {word} "))).unwrap();
        let on_line = words(line);
        for a in arms {
            assert!(on_line.contains(a), "--help's atlas {word} line lacks {a}: {line}");
        }
    }
    assert!(text.lines().count() > 20, "{text}");
}

/// Every file and folder under `dir`, with each file's bytes.
fn tree(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, Option<Vec<u8>>)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.push((p.clone(), None));
            tree(&p, out);
        } else {
            out.push((p.clone(), Some(std::fs::read(&p).unwrap())));
        }
    }
    out.sort();
}

/// Help writes nothing and reads nothing it could trip on, for every
/// subcommand, with and without a leading `--config`. N6 of the v0.3 audit.
#[test]
fn help_touches_nothing() {
    let main_rs = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    let subs = main_rs.split("const SUBCOMMANDS: &[&str] =").nth(1).unwrap().split_once('[').unwrap().1.split(']').next().unwrap();
    // A list laid out one word per line ends with a comma.
    let subs: Vec<&str> = subs.split(',').map(|w| w.trim().trim_matches('"')).filter(|w| !w.is_empty()).collect();
    let t = std::env::temp_dir().join(format!("atlas-help-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    std::fs::create_dir_all(t.join(".claude")).unwrap();
    // A malformed settings file: `settings` read it first, so its help failed.
    std::fs::write(t.join(".claude").join("settings.json"), "{broken").unwrap();
    let run = |args: &[&str]| {
        Command::new(bin())
            .args(args)
            .current_dir(&t)
            .env("HOME", &t)
            .env("USERPROFILE", &t)
            .env("APPDATA", t.join("AppData/Roaming"))
            .env("LOCALAPPDATA", t.join("AppData/Local"))
            .env("ATLAS_HOME", t.join("atlas-home"))
            .env("CLAUDE_CONFIG_DIR", t.join(".claude"))
            .env_remove("ATLAS_CONFIG")
            .env_remove("ATLAS_PROJECT")
            .output()
            .unwrap()
    };
    let snapshot = || {
        let mut v = Vec::new();
        tree(&t, &mut v);
        v
    };
    let before = snapshot();
    let none = t.join("no-such-config.json");
    let none = none.to_str().unwrap();
    for w in subs.iter().copied().chain(["digest", "crop", "doctor"]) {
        for flag in ["--help", "-h"] {
            let out = run(&[w, flag]);
            assert!(out.status.success(), "{w} {flag}: {}", String::from_utf8_lossy(&out.stderr));
            assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("atlas {w}")), "{w} {flag}: {}", String::from_utf8_lossy(&out.stdout));
            assert!(snapshot() == before, "{w} {flag} changed the tree");
            if subs.contains(&w) {
                let out = run(&["--config", none, w, flag]);
                assert!(out.status.success(), "--config {w} {flag}: {}", String::from_utf8_lossy(&out.stderr));
                assert!(snapshot() == before, "--config {w} {flag} changed the tree");
            }
        }
    }
    for args in [&["--help"][..], &["-h"], &["settings", "orchestrate", "--help"], &["settings", "help"], &["queue", "help"], &["ideas", "help"]] {
        let out = run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(snapshot() == before, "{args:?} changed the tree");
    }
    // The word after the first is the command's own, and `ruling help` is text.
    let exe = bin();
    let out = run(&["run", "--", exe.to_str().unwrap(), "--version"]);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("atlas "), "{}", String::from_utf8_lossy(&out.stdout));
    let out = run(&["run", "--", exe.to_str().unwrap(), "--help"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("Modes:"), "the child's help, not atlas run's: {}", String::from_utf8_lossy(&out.stdout));
    assert!(snapshot() != before, "a real run does make the first-run configuration, so the tree check can see a write");
    let _ = std::fs::remove_dir_all(&t);
}
