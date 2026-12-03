//! Fix round 2 (#461), tests of the new API: an unreadable transcript is its
//! own note, never "no PR named".

use atlas::json;
use atlas::judge_outcome::{apply_stop, Facts};

#[test]
fn a_missing_transcript_is_noted_as_missing_not_as_no_pr() {
    let dir = std::env::temp_dir().join(format!("atlas-outcome-fix2-api-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log.jsonl");
    std::fs::write(
        &log,
        "{\"ts\":\"2026-12-02T00:00:00.000Z\",\"lane\":\"L\",\"kind\":\"builder\",\"brief\":\"b.md\",\"outcome\":null,\"agent_id\":\"a1\",\"tool_use_id\":\"t\"}\n",
    )
    .unwrap();
    let f = Facts { transcript_missing: true, ..Facts::default() };
    apply_stop(&log, "a1", &f).unwrap();
    let r = json::parse(std::fs::read_to_string(&log).unwrap().lines().next().unwrap()).unwrap();
    let notes = r["outcome_note"].as_str().unwrap_or("").to_string();
    assert!(!notes.contains("no PR named"), "{notes}");
    assert!(notes.contains("transcript"), "{notes}");
}
