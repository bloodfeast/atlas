//! The profiles over the protocol (see [`crate::profile`]): initialize picks
//! the profile, tools/list follows it, `hook` is refused to a model in pull,
//! the no-arg `recall` card, the conversation key and pull's first-call card.

use super::tests::{answers, served, Shared};
use super::*;
use crate::profile::{Profile, Selector, POINTER};

/// A served server with a memory store, its profiles picked by `flag`.
fn server(tag: &str, flag: Option<&str>) -> (std::path::PathBuf, Server) {
    let (dir, mut s, settings) = served(&format!("prof-{tag}"));
    s.set_memory(settings);
    s.set_profiles(Selector::new(flag, None, &[]).unwrap());
    (dir, s)
}

fn init(s: &mut Server, client: Option<&str>) -> Value {
    let params = match client {
        Some(c) => json!({"protocolVersion": PROTOCOL_VERSION, "clientInfo": {"name": c, "version": "1"}}),
        None => json!({"protocolVersion": PROTOCOL_VERSION}),
    };
    handle(s, &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params})).unwrap()["result"].clone()
}

/// A tools/call: its text and whether it is an error.
fn call(s: &mut Server, name: &str, args: Value, meta: Value) -> (String, bool) {
    let mut params = json!({"name": name, "arguments": args});
    if !meta.is_null() {
        params["_meta"] = meta;
    }
    let r = handle(s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})).unwrap();
    let r = &r["result"];
    (r["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["isError"] == Value::Bool(true))
}

fn read(s: &mut Server, meta: Value) -> String {
    // `search` answers text (a JSON answer carries no card or pointer).
    let (t, err) = call(s, "search", json!({"query": "alpha"}), meta);
    assert!(!err, "{t}");
    t
}

fn listed(s: &mut Server) -> Vec<String> {
    let r = handle(s, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
    r["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

/// Files a lane's journal entry and handoff, so the store has a card.
fn file_work(s: &mut Server) {
    let (t, err) = call(s, "journal", json!({"lane": "L1", "entry": "note", "text": "did the thing"}), Value::Null);
    assert!(!err, "{t}");
    let (t, err) = call(s, "handoff", json!({"lane": "L1", "title": "where L1 stands", "text": "next: do the other thing"}), Value::Null);
    assert!(!err, "{t}");
}

fn codex(session: &str) -> Value {
    json!({"x-codex-turn-metadata": {"session_id": session, "turn_id": "t"}})
}

#[test]
fn the_profile_is_chosen_at_initialize() {
    let (dir, mut s) = server("init", None);
    // Before initialize: pull, from the default.
    assert_eq!(s.profile().profile, Profile::Pull);
    init(&mut s, Some("claude-code"));
    assert_eq!(s.profile().to_string(), "profile full (from by_client)");
    init(&mut s, Some("zed"));
    assert_eq!(s.profile().to_string(), "profile pull (from default)");
    // No name: the flag's or env's, else pull.
    init(&mut s, None);
    assert_eq!(s.profile().profile, Profile::Pull);
    let (dir2, mut f) = server("init-flag", Some("full"));
    init(&mut f, None);
    assert_eq!(f.profile().to_string(), "profile full (from flag)");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn tools_list_follows_the_profile() {
    let (dir, mut s) = server("list", None);
    init(&mut s, Some("zed"));
    let pull = listed(&mut s);
    assert!(!pull.iter().any(|n| n == "hook") && pull.iter().any(|n| n == "recall"), "{pull:?}");
    init(&mut s, Some("claude-code"));
    let full = listed(&mut s);
    assert!(full.iter().any(|n| n == "hook"), "{full:?}");
    assert_eq!(full.len(), pull.len() + 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn instructions_and_capabilities_are_unchanged() {
    let (dir, mut s) = server("instr", None);
    let today = s.instructions();
    for client in ["zed", "claude-code"] {
        let r = init(&mut s, Some(client));
        assert_eq!(r["instructions"].as_str(), Some(crate::hidden::scrub(&today).as_ref()), "{client}");
        assert_eq!(r["capabilities"].to_string(), r#"{"tools":{"listChanged":false},"resources":{}}"#, "{client}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pull_journal_files_to_the_client_inbox_without_a_lane() {
    let (dir, mut s) = server("inbox", None);
    init(&mut s, Some("zed"));
    let (t, err) = call(&mut s, "journal", json!({"entry": "note", "text": "filed from zed"}), Value::Null);
    assert!(!err && t.contains("journal:inbox:zed:"), "{t}");
    let (t, _) = call(&mut s, "recall", json!({"lane": "inbox:zed"}), Value::Null);
    assert!(t.contains("filed from zed"), "{t}");
    // Full still requires the lane.
    init(&mut s, Some("claude-code"));
    let (t, err) = call(&mut s, "journal", json!({"entry": "note", "text": "no lane"}), Value::Null);
    assert!(err && t.contains("lane"), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_model_call_of_hook_is_refused_in_pull() {
    let (dir, mut s) = server("hook-model", None);
    init(&mut s, Some("zed"));
    let args = json!({"event": "UserPromptSubmit", "session_id": "S", "prompt": "hi"});
    let (t, err) = call(&mut s, "hook", args.clone(), json!({"claudecode/toolUseId": "toolu_1"}));
    assert!(err && t.contains("hook is not a model tool"), "{t}");
    // In full it runs as before: not refused.
    init(&mut s, Some("claude-code"));
    let (t, _) = call(&mut s, "hook", args, json!({"claudecode/toolUseId": "toolu_2"}));
    assert!(!t.contains("hook is not a model tool"), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_real_hook_call_runs_in_pull() {
    let (dir, mut s) = server("hook-real", None);
    init(&mut s, Some("zed"));
    let (t, err) = call(&mut s, "hook", json!({"event": "UserPromptSubmit", "session_id": "S", "prompt": "hi"}), Value::Null);
    assert!(!err && !t.contains("not a model tool"), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// On the hook route a model's call never reaches the worker: the main
/// thread refuses it. A real hook is still the worker's (the served server
/// has no memory store, so a hook the main thread answered is an error).
#[test]
fn a_model_call_of_hook_is_refused_on_the_hook_route() {
    let (dir, mut s, settings) = served("prof-route");
    s.set_profiles(Selector::new(Some("pull"), None, &[]).unwrap());
    let hook = |id: &str, meta: Value| {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "hook", "arguments": {"event": "PreToolUse", "session_id": "S", "tool_name": "TodoWrite", "tool_input": {}}, "_meta": meta}}).to_string()
    };
    let msgs = [hook("model", json!({"claudecode/toolUseId": "toolu_9"})), hook("real", Value::Null)];
    let out = Shared::default();
    serve_with_hooks(&mut s, Some(settings), None, io::Cursor::new((msgs.join("\n") + "\n").into_bytes()), out.clone()).unwrap();
    let a = answers(&out);
    let model = &a["model"];
    assert!(model.1 && model.0.contains("hook is not a model tool"), "{a:?}");
    assert!(!a["real"].1, "{a:?}");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn recall_with_no_arguments_returns_the_card() {
    for client in ["zed", "claude-code"] {
        let (dir, mut s) = server(&format!("card-{client}"), None);
        init(&mut s, Some(client));
        file_work(&mut s);
        let (t, err) = call(&mut s, "recall", json!({}), Value::Null);
        assert!(!err && t.starts_with("atlas project card"), "{client}: {t}");
        assert!(t.contains("handoff:L1:") && t.len() <= crate::resume::CARD_BYTES + 64, "{client}: {t}");
        assert!(!t.contains("session start") && !t.ends_with(&format!("{POINTER}\n")), "{client}: {t}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_card_reads_no_transcript() {
    let (dir, mut s) = server("card-tr", None);
    init(&mut s, Some("claude-code"));
    file_work(&mut s);
    let (t, _) = call(&mut s, "recall", json!({}), Value::Null);
    for w in ["goal", "orphaned", "running agents", "session start"] {
        assert!(!t.contains(w), "{w}: {t}");
    }
    // The same text the one builder gives.
    let built = s.project_card().unwrap().unwrap();
    assert_eq!(t, crate::hidden::scrub(&built));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_empty_store_card_is_one_line() {
    let (dir, mut s) = server("card-empty", None);
    init(&mut s, Some("claude-code"));
    let (t, err) = call(&mut s, "recall", json!({}), Value::Null);
    assert!(!err, "{t}");
    assert_eq!(t, "atlas: nothing filed yet in this project\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_meta_sessions_never_share_dedupe() {
    let (dir, mut s) = server("meta", Some("full"));
    init(&mut s, Some("zed"));
    let first = read(&mut s, codex("s1"));
    assert!(first.contains("alpha"), "{first}");
    assert!(read(&mut s, codex("s1")).starts_with("unchanged since"), "the same session repeats");
    // Another session in the same process never sees s1's answers.
    assert_eq!(read(&mut s, codex("s2")), first);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unknown_client_gets_no_repeat_dedupe() {
    let (dir, mut s) = server("nodedupe", Some("full"));
    init(&mut s, Some("zed"));
    let first = read(&mut s, Value::Null);
    assert_eq!(read(&mut s, Value::Null), first, "rule 4: every answer whole");
    // Claude Code (one process per conversation) compares per process, as before.
    init(&mut s, Some("claude-code"));
    read(&mut s, Value::Null);
    assert!(read(&mut s, Value::Null).starts_with("unchanged since"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_card_is_prepended_once_per_conversation_in_pull() {
    let (dir, mut s) = server("prepend", Some("pull"));
    init(&mut s, Some("claude-code"));
    file_work(&mut s);
    // file_work's first call took the process's card; a Codex session gets its own once.
    let t = read(&mut s, codex("s1"));
    assert!(t.starts_with("atlas project card") && t.contains("alpha"), "{t}");
    let t = call(&mut s, "section", json!({"heading": "A"}), codex("s1")).0;
    assert!(!t.contains("atlas project card"), "{t}");
    // The process's conversation had its card on its first call.
    let (dir2, mut p) = server("prepend-2", Some("pull"));
    init(&mut p, Some("claude-code"));
    file_work(&mut p);
    let t = read(&mut p, Value::Null);
    assert!(!t.contains("atlas project card"), "{t}");
    // No-arg recall is the card itself: never a second copy on it.
    let t = call(&mut s, "recall", json!({}), codex("s3")).0;
    assert_eq!(t.matches("atlas project card").count(), 1, "{t}");
    assert!(!read(&mut s, codex("s3")).contains("atlas project card"));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn the_first_call_carries_the_card_in_pull() {
    let (dir, mut s) = server("first", Some("pull"));
    init(&mut s, Some("claude-code"));
    let (t, err) = call(&mut s, "journal", json!({"lane": "L1", "entry": "note", "text": "did the thing"}), Value::Null);
    // The card is built after the write, so it already holds it.
    assert!(!err && t.starts_with("atlas project card") && t.contains("ok journal:L1:"), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rule_four_answers_end_with_the_pointer_line() {
    let (dir, mut s) = server("pointer", None);
    init(&mut s, Some("zed"));
    file_work(&mut s);
    let t = read(&mut s, Value::Null);
    assert!(t.ends_with(&format!("\n{POINTER}\n")) && !t.contains("atlas project card"), "{t}");
    assert_eq!(t.matches(POINTER).count(), 1);
    // A `recall` with a query is not the card: it ends with the pointer
    // too, one line, never after a blank one.
    let q = call(&mut s, "recall", json!({"query": "alpha"}), Value::Null).0;
    assert!(q.ends_with(&format!("\n{POINTER}\n")) && q.matches(POINTER).count() == 1, "{q}");
    // A write's one-line answer, with no newline of its own.
    let w = call(&mut s, "journal", json!({"lane": "L1", "entry": "note", "text": "again"}), Value::Null).0;
    assert!(w.starts_with("ok journal:L1:") && w.ends_with(&format!("\n{POINTER}\n")), "{w}");
    for a in [&t, &q, &w] {
        assert!(!a.contains(&format!("\n\n{POINTER}")), "{a}");
    }
    // A JSON answer stays JSON.
    let (j, _) = call(&mut s, "search", json!({"query": "alpha", "format": "json"}), Value::Null);
    assert!(crate::json::parse(&j).is_ok() && !j.contains(POINTER), "{j}");
    let t = call(&mut s, "recall", json!({}), Value::Null).0;
    assert!(t.starts_with("atlas project card") && !t.contains(POINTER), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_never_prepends_the_card() {
    let (dir, mut s) = server("full-none", None);
    init(&mut s, Some("claude-code"));
    file_work(&mut s);
    let t = read(&mut s, codex("s1"));
    assert!(!t.contains("atlas project card") && !t.contains(POINTER), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The memory eval's pin: full, compared per process, whatever name its
/// client sends (an unknown name would otherwise get pull and rule 4).
#[test]
fn a_pinned_server_stays_full_and_per_process_for_any_client() {
    let (dir, mut s) = server("pinned", None);
    s.pin_profile(Profile::Full, true);
    init(&mut s, Some("atlas-memory-eval"));
    assert_eq!(s.profile().profile, Profile::Full);
    assert!(s.tool_list().iter().any(|t| t["name"] == "hook"));
    read(&mut s, Value::Null);
    assert!(read(&mut s, Value::Null).starts_with("unchanged since"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A text answer with no final newline (a note whose file has none) still
/// gets the pointer on a line of its own, never glued to its last line.
#[test]
fn the_pointer_never_glues_to_an_answer_without_a_final_newline() {
    let (dir, mut s) = server("nonl", None);
    std::fs::write(dir.join("vault").join("B.md"), "# B\n\nno newline at the end").unwrap();
    init(&mut s, Some("zed"));
    let (t, err) = call(&mut s, "read_note", json!({"vault": "v", "path": "B.md"}), Value::Null);
    assert!(!err && t.contains("no newline at the end"), "{t}");
    assert!(t.ends_with(&format!("at the end\n{POINTER}\n")), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}
