//! Fix round 2 of the outcome writer (#461): a launch row or agent id a hook
//! cannot write inside its lock budget is held and lands at the next locked
//! write; "red-first" is not a failed gate; a failed rename is a skip.

use atlas::json;
use atlas::judge_outcome::{apply_stop, gates_of, Facts, Pr};

fn row(agent: &str, tool: &str) -> String {
    let a = if agent.is_empty() { "null".to_string() } else { format!("\"{agent}\"") };
    format!(
        "{{\"ts\":\"2026-12-02T00:00:00.000Z\",\"lane\":\"L\",\"kind\":\"builder\",\"brief\":\"b.md\",\"pick\":\"sonnet/medium\",\"launched\":\"sonnet/medium\",\"outcome\":null,\"agent_id\":{a},\"tool_use_id\":\"{tool}\"}}"
    )
}

fn log_with(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-outcome-fix2-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("log.jsonl");
    std::fs::write(&p, text).unwrap();
    p
}

fn facts() -> Facts {
    Facts { gates: Some("pass".into()), pr: Pr::parse("atlas-dev#1"), ..Facts::default() }
}

#[test]
fn a_launch_row_and_agent_id_held_by_a_lock_land_afterwards() {
    let log = log_with("held", &format!("{}\n", row("a0", "t-a0")));
    let held = atlas::fsio::FileLock::acquire(&log).unwrap();
    // The hooks never lose the write: each reports success and holds it.
    atlas::taskjudge::append_line(&log, &row("", "t-n1")).expect("append held, not lost");
    atlas::judge_enforce::fill_agent(&log, "t-n1", "n1").expect("fill held, not lost");
    drop(held);
    // The next locked write (a stop) lands the held ones first.
    apply_stop(&log, "n1", &facts()).unwrap();
    let rows: Vec<json::Value> = std::fs::read_to_string(&log).unwrap().lines().map(|l| json::parse(l).unwrap()).collect();
    assert_eq!(rows.len(), 2, "the launch row landed");
    assert_eq!(rows[1]["agent_id"].as_str(), Some("n1"), "the agent id landed");
    assert_eq!(rows[1]["outcome"]["gates"], "pass", "and the stop found its row");
}

#[test]
fn red_first_is_not_a_failed_gate() {
    let t = "full test-gate not rerun. Red-first: NOT shown";
    assert_ne!(gates_of(t), Some("fail"));
    assert_ne!(gates_of("gates pass; red-first shown, red log at Z:/x"), Some("fail"));
    assert_eq!(gates_of("gates red"), Some("fail"));
}

#[cfg(windows)]
#[test]
fn a_rename_that_stays_refused_is_a_skip_not_a_denial() {
    use std::os::windows::fs::OpenOptionsExt;
    let log = log_with("rename", &format!("{}\n", row("a1", "t-a1")));
    // A reader that shares no delete access makes the rename fail.
    let _fh = std::fs::OpenOptions::new().read(true).share_mode(1).open(&log).unwrap();
    let e = apply_stop(&log, "a1", &facts()).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "kept for a retry: {e}");
}
