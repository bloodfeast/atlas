//! #461 follow-up: the dogfood outcome writer scores each hand-back once, on
//! either finish path (a SubagentStop with no background work, or the
//! task-notification that follows one that had some), reads an early stop
//! from the SubagentHandback report, and scores a resumed agent again.

mod common;

use std::path::{Path, PathBuf};

use atlas::hooks::{HookEvent, Hooks};
use atlas::json;
use atlas::json::Value;
use atlas::memory::settings::Settings;
use common::*;

const X: &str = "a1b2c3d4";
const EARLY: &str = "early stop: handoff filed without a commit (atlas outcome writer)";

struct Fx {
    _t: Temp,
    s: Settings,
    log: PathBuf,
    parent: String,
}

/// A log with one row for agent `X` (bare, as rows store it), the parent
/// transcript, and `X`'s own transcript and meta file in its subagents folder.
fn fx(tag: &str) -> Fx {
    let t = Temp::new(tag);
    let mut s = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    s.snapshot_secs = 0;
    std::fs::create_dir_all(t.path().join("state")).unwrap();
    let log = t.path().join("dogfood").join("log.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let row = format!(
        "{{\"ts\":\"2026-12-02T00:00:00.000Z\",\"lane\":\"L\",\"kind\":\"builder\",\"brief\":\"b.md\",\"pick\":\"sonnet/medium\",\"launched\":\"sonnet/medium\",\"outcome\":null,\"agent_id\":\"{X}\",\"tool_use_id\":\"t-{X}\"}}\n"
    );
    std::fs::write(&log, row).unwrap();
    s.orchestrate.judge.log = Some(log.clone());
    let parent = t.path().join("session.jsonl");
    std::fs::write(&parent, "").unwrap();
    let parent = parent.to_string_lossy().into_owned();
    let own = atlas::hooks::subagent_transcript(&parent, X);
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::fs::write(&own, "").unwrap();
    std::fs::write(own.with_file_name(format!("agent-{X}.meta.json")), "{}").unwrap();
    Fx { _t: t, s, log, parent }
}

fn row(log: &Path) -> Value {
    let text = std::fs::read_to_string(log).unwrap();
    json::parse(text.lines().find(|l| !l.trim().is_empty()).unwrap()).unwrap()
}

fn notes(log: &Path) -> String {
    row(log)["outcome_note"].to_string()
}

fn stop(f: &Fx, background: &[&str], last: &str) -> HookEvent {
    HookEvent {
        event: "SubagentStop".into(),
        session_id: "s1".into(),
        agent_id: X.into(),
        agent_type: "builder".into(),
        transcript_path: f.parent.clone(),
        background_tasks: json!(background),
        last_message: last.into(),
        ..HookEvent::default()
    }
}

/// A `<task-notification>` as Claude Code sends it (tests/hooks.rs task_note).
fn note_text(id: &str, interim: bool, result: &str) -> String {
    let (summary, note) = if interim {
        (
            "is waiting on its own background work",
            "This agent stopped with background work of its own still running; the result below may be interim.",
        )
    } else {
        ("finished", "A task-notification fires each time this agent stops with no live background children of its own.")
    };
    format!("<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<summary>Agent \"x\" {summary}</summary>\n<note>{note}</note>\n<result>{result}</result>\n</task-notification>")
}

fn notification(f: &Fx, id: &str, interim: bool, result: &str) -> HookEvent {
    HookEvent {
        event: "UserPromptSubmit".into(),
        session_id: "s1".into(),
        transcript_path: f.parent.clone(),
        prompt: note_text(id, interim, result),
        ..HookEvent::default()
    }
}

fn tool(f: &Fx, name: &str, input: Value) -> HookEvent {
    HookEvent {
        event: "PreToolUse".into(),
        session_id: "s1".into(),
        agent_id: X.into(),
        agent_type: "builder".into(),
        transcript_path: f.parent.clone(),
        tool_name: name.into(),
        tool_input: input,
        ..HookEvent::default()
    }
}

#[test]
fn a_finish_behind_sibling_background_work_is_scored_at_its_notification() {
    for id in [X.to_string(), format!("agent-{X}")] {
        let f = fx("ofp-behind");
        let mut h = Hooks::open(f.s.clone()).unwrap();
        h.handle(&stop(&f, &["sibling"], "done"));
        assert!(row(&f.log)["outcome_by"].is_null(), "a stop with background work defers: {}", row(&f.log));
        h.handle(&notification(&f, &id, false, "done"));
        assert_eq!(row(&f.log)["outcome_by"].as_str(), Some("atlas"), "task-id {id}: {}", row(&f.log));
    }
}

#[test]
fn a_second_finish_of_the_same_run_does_not_rewrite_the_log() {
    let f = fx("ofp-once");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    h.handle(&stop(&f, &[], "done"));
    assert_eq!(row(&f.log)["outcome_by"].as_str(), Some("atlas"), "{}", row(&f.log));
    let bytes = std::fs::read(&f.log).unwrap();
    let modified = std::fs::metadata(&f.log).unwrap().modified().unwrap();
    // The transcript grows past the scored finish (a late usage record): a
    // second scoring would recount its tokens and rewrite the row.
    let own = atlas::hooks::subagent_transcript(&f.parent, X);
    let late = "{\"type\":\"assistant\",\"message\":{\"id\":\"m1\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5}}}\n";
    std::fs::write(&own, late).unwrap();
    h.handle(&notification(&f, X, false, "done"));
    assert_eq!(std::fs::read(&f.log).unwrap(), bytes, "the notification of a scored run changes no byte");
    assert_eq!(
        std::fs::metadata(&f.log).unwrap().modified().unwrap(),
        modified,
        "the notification of a scored run does not rewrite the log"
    );
}

#[test]
fn a_resumed_agent_is_scored_again() {
    // Resumed through a later tool call, then finished through SubagentStop
    // with a handback report.
    let f = fx("ofp-resume-tool");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    h.handle(&stop(&f, &[], "done"));
    assert!(!notes(&f.log).contains(EARLY), "{}", notes(&f.log));
    h.handle(&tool(&f, "Read", json!({"file_path": "x"})));
    h.handle(&stop(&f, &[], "HANDOFF handoff:L:001 -- stopped"));
    assert!(notes(&f.log).contains(EARLY), "a resumed agent is scored again: {}", notes(&f.log));

    // Resumed through an interim notification, then finished through the
    // completed one.
    let f = fx("ofp-resume-interim");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    h.handle(&stop(&f, &[], "done"));
    h.handle(&notification(&f, X, false, "done"));
    h.handle(&notification(&f, X, true, "waiting"));
    assert!(!notes(&f.log).contains(EARLY), "an interim stop is not scored: {}", notes(&f.log));
    h.handle(&notification(&f, X, false, "HANDOFF handoff:L:001 -- stopped"));
    assert!(notes(&f.log).contains(EARLY), "a resumed agent is scored again: {}", notes(&f.log));
}

#[test]
fn an_early_stop_is_read_from_the_handback_report() {
    for via_notification in [false, true] {
        let f = fx("ofp-handback");
        let mut h = Hooks::open(f.s.clone()).unwrap();
        let a = h.handle(&tool(&f, "SubagentHandback", json!({"message": "HANDOFF handoff:L:001 -- stopped at the gates"})));
        assert!(a.deny.is_none(), "{a:?}");
        if via_notification {
            h.handle(&stop(&f, &["sibling"], ""));
            h.handle(&notification(&f, X, false, ""));
        } else {
            h.handle(&stop(&f, &[], ""));
        }
        assert!(notes(&f.log).contains(EARLY), "notification path {via_notification}: {}", row(&f.log));
    }
}

#[test]
fn an_interim_stop_is_not_scored() {
    let f = fx("ofp-interim");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    h.handle(&stop(&f, &["own"], "waiting"));
    h.handle(&notification(&f, X, true, "waiting"));
    assert!(row(&f.log)["outcome_by"].is_null(), "{}", row(&f.log));
    assert!(row(&f.log)["outcome"].is_null(), "{}", row(&f.log));
}
