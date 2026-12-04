//! The outcome writer's review fixes (#461): a bounded lock wait, facts of
//! the agent's own entries, whole-word gates, the no-PR note, fix rounds by PR,
//! a bounded sweep, line endings kept, hand-scored rows left alone.

use std::time::{Duration, Instant};

use atlas::json;
use atlas::judge_outcome::{apply_events, apply_stop, facts_for_agent, gates_of, oldest_owed, written_keys, Applied, Entry, Facts, Pr, PrEvent};

fn row(lane: &str, brief: &str, agent: &str, extra: &str) -> String {
    format!(
        "{{\"ts\":\"2026-12-02T00:00:00.000Z\",\"lane\":\"{lane}\",\"kind\":\"builder\",\"brief\":\"{brief}\",\"pick\":\"sonnet/medium\",\"launched\":\"sonnet/medium\",{extra}\"outcome\":null,\"agent_id\":\"{agent}\",\"tool_use_id\":\"t-{agent}\"}}"
    )
}

fn log_with(name: &str, text: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-outcome-fix-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("log.jsonl");
    std::fs::write(&p, text).unwrap();
    p
}

fn lines(rs: &[String]) -> String {
    rs.iter().map(|r| format!("{r}\n")).collect()
}

fn rows(p: &std::path::Path) -> Vec<json::Value> {
    std::fs::read_to_string(p).unwrap().lines().map(|l| json::parse(l).unwrap()).collect()
}

fn facts(pr: &str) -> Facts {
    Facts { gates: Some("pass".into()), pr: Pr::parse(pr), ..Facts::default() }
}

#[test]
fn a_held_lock_never_holds_a_stop_past_its_budget() {
    let log = log_with("lock", &lines(&[row("L", "b.md", "a1", "")]));
    let _held = atlas::fsio::FileLock::acquire(&log).unwrap();
    let before = std::fs::read(&log).unwrap();
    let t = Instant::now();
    let e = apply_stop(&log, "a1", &facts("atlas-dev#1")).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    let e2 = apply_events(&log, &[PrEvent { key: "k".into(), pr: Pr::parse("atlas-dev#1").unwrap(), verdict: None }]).unwrap_err();
    assert_eq!(e2.kind(), std::io::ErrorKind::TimedOut);
    // Held, not lost: they report success and land at the next locked write.
    assert!(atlas::judge_enforce::fill_agent(&log, "t-a1", "a9").is_ok());
    assert!(atlas::taskjudge::append_line(&log, "{}").is_ok());
    assert!(t.elapsed() < Duration::from_secs(3), "four hooks, each bounded: {:?}", t.elapsed());
    assert_eq!(std::fs::read(&log).unwrap(), before, "a skipped write changes nothing in the log");
}

/// A transcript of one agent filing the given keys through the journal tool.
fn transcript(keys: &[&str]) -> String {
    let mut t = String::new();
    for (i, k) in keys.iter().enumerate() {
        t.push_str(&format!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"u{i}\",\"name\":\"mcp__atlas__journal\",\"input\":{{\"lane\":\"L\"}}}}]}}}}\n"));
        t.push_str(&format!("{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"u{i}\",\"content\":[{{\"type\":\"text\",\"text\":\"filed {k} ok\"}}]}}]}}}}\n"));
    }
    t
}

#[test]
fn two_builders_in_one_lane_each_get_their_own_facts() {
    let store = |k: &str| -> Option<Entry> {
        let e = |sub: &str, title: &str| Some(Entry { sub: sub.into(), title: title.into(), ..Entry::default() });
        match k {
            "journal:L:0001" => e("commit", "pr:atlas-dev#10 head:a; all gates pass"),
            "journal:L:0002" => e("commit", "pr:atlas-dev#11 head:b; gates fail"),
            "handoff:L:001" => e("handoff", "stopped early"),
            _ => None,
        }
    };
    let a = facts_for_agent(&transcript(&["journal:L:0001"]), &store);
    let b = facts_for_agent(&transcript(&["journal:L:0002"]), &store);
    let c = facts_for_agent(&transcript(&["handoff:L:001"]), &store);
    assert_eq!((a.pr, a.gates.as_deref()), (Pr::parse("atlas-dev#10"), Some("pass")));
    assert_eq!((b.pr, b.gates.as_deref()), (Pr::parse("atlas-dev#11"), Some("fail")));
    assert!(c.early_stop && !a.early_stop && !b.early_stop, "a sibling's commit never hides an early stop");
    assert_eq!(written_keys(&transcript(&["journal:L:0001", "handoff:L:001"])), ["journal:L:0001", "handoff:L:001"]);
}

#[test]
fn gates_are_read_as_whole_words() {
    assert_eq!(gates_of("gates: required checks covered, pass"), Some("pass"));
    assert_eq!(gates_of("gates pass, 0 failed"), Some("pass"));
    assert_eq!(gates_of("gates: 2 failed"), Some("fail"));
    assert_eq!(gates_of("gates red"), Some("fail"));
    assert_eq!(gates_of("gate stored and required"), None);
}

/// TASK-JUDGE 0385: a gate that failed, was fixed and reran green passed;
/// a fix with no green after it still fails.
#[test]
fn a_fixed_then_green_gate_reads_as_pass() {
    assert_eq!(gates_of("gates: 1 fail (fixed, rerun green)"), Some("pass"));
    assert_eq!(gates_of("gates: 2 failed"), Some("fail"));
    assert_eq!(gates_of("gates red"), Some("fail"));
    assert_eq!(gates_of("gates: 0 failed, all green"), Some("pass"));
    assert_eq!(gates_of("gates: 1 fail, fixed later"), Some("fail"));
}

#[test]
fn a_row_with_no_pr_is_noted() {
    let log = log_with("nopr", &lines(&[row("L", "b.md", "a1", "")]));
    apply_stop(&log, "a1", &Facts { gates: Some("pass".into()), ..Facts::default() }).unwrap();
    assert!(rows(&log)[0]["outcome_note"].as_str().unwrap().contains("no PR named"));
}

#[test]
fn a_fix_round_on_a_new_brief_for_the_same_pr_counts() {
    let log = log_with("pr", &lines(&[row("L", "b.md", "a1", ""), row("L", "fix.md", "a2", ""), row("L", "other.md", "a3", "")]));
    apply_stop(&log, "a2", &facts("atlas-dev#5")).unwrap();
    apply_stop(&log, "a3", &facts("atlas-dev#6")).unwrap();
    apply_stop(&log, "a1", &facts("atlas-dev#5")).unwrap();
    let r = rows(&log);
    assert_eq!(r[0]["outcome"]["fix_rounds"].as_u64(), Some(1), "the fix round on fix.md");
    assert_eq!(r[1]["outcome"]["fix_rounds"].as_u64(), Some(0));
}

#[test]
fn a_bare_pr_number_matches_no_named_repo() {
    let log = log_with("bare", &lines(&[row("L", "b.md", "a1", "")]));
    apply_stop(&log, "a1", &facts("atlas-dev#7")).unwrap();
    let ev = |pr: &str| PrEvent { key: "k".into(), pr: Pr::parse(pr).unwrap(), verdict: None };
    assert_eq!(apply_events(&log, &[ev("7")]).unwrap(), Applied::Same);
    assert_eq!(apply_events(&log, &[ev("other-repo#7")]).unwrap(), Applied::Same);
    assert_eq!(apply_events(&log, &[ev("atlas-dev#7")]).unwrap(), Applied::Filled);
}

#[test]
fn the_sweep_reads_only_what_is_owed() {
    let log = log_with("owed", &lines(&[row("L", "b.md", "a1", "")]));
    assert_eq!(oldest_owed(&log), None, "an unscored row owes no review yet");
    apply_stop(&log, "a1", &facts("atlas-dev#8")).unwrap();
    assert_eq!(oldest_owed(&log).as_deref(), Some("2026-12-02T00:00:00.000Z"));
    apply_events(&log, &[PrEvent { key: "k".into(), pr: Pr::parse("atlas-dev#8").unwrap(), verdict: Some("merge".into()) }]).unwrap();
    apply_events(&log, &[PrEvent { key: "m".into(), pr: Pr::parse("atlas-dev#8").unwrap(), verdict: None }]).unwrap();
    assert_eq!(oldest_owed(&log), None, "reviewed and merged: nothing owed");
    let mtime = std::fs::metadata(&log).unwrap().modified().unwrap();
    assert_eq!(apply_stop(&log, "a1", &facts("atlas-dev#8")).unwrap(), Applied::Same, "nothing changed, nothing rewritten");
    assert_eq!(std::fs::metadata(&log).unwrap().modified().unwrap(), mtime);
}

#[test]
fn line_endings_and_hand_scored_rows_are_kept() {
    let scored = row("L", "b.md", "a0", "").replace("\"outcome\":null", "\"outcome\":{\"gates\":\"pass\",\"review\":null,\"fix_rounds\":0,\"fix_cell\":null,\"merged\":null,\"brandon_reject\":false,\"tokens\":1,\"cost_usd\":1.0}");
    let text = format!("{scored}\r\n{}\r\n{}\n", row("L", "c.md", "a1", ""), row("L", "d.md", "a2", ""));
    let log = log_with("eol", &text);
    // A stop on a hand-scored row leaves the whole file as found.
    assert_eq!(apply_stop(&log, "a0", &facts("atlas-dev#9")).unwrap(), Applied::Same);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), text);
    apply_stop(&log, "a1", &facts("atlas-dev#9")).unwrap();
    let after = std::fs::read_to_string(&log).unwrap();
    let ls: Vec<&str> = after.split_inclusive('\n').collect();
    assert!(ls[0].ends_with("\r\n") && ls[1].ends_with("\r\n") && ls[2].ends_with("\n") && !ls[2].ends_with("\r\n"), "{after}");
    assert_eq!(ls[0], format!("{scored}\r\n"));
    assert!(ls[1].contains("\"gates\":\"pass\""));
}

/// `cargo test --test judge_outcome_fix -- --ignored --nocapture`: the writer's
/// share of a SubagentStop at the live log's size (174 rows, 60 of them owed
/// a review) and a 3000-message transcript.
#[test]
#[ignore = "a measurement"]
fn stop_latency() {
    let rs: Vec<String> = (0..174).map(|i| row("L", &format!("b{i}.md"), &format!("a{i}"), "")).collect();
    let log = log_with("lat", &lines(&rs));
    for i in 0..114 {
        apply_stop(&log, &format!("a{i}"), &Facts { pr: Pr::parse(&format!("atlas-dev#{}", 1000 + i)), ..facts("atlas-dev#1") }).unwrap();
        apply_events(&log, &[PrEvent { key: format!("m{i}"), pr: Pr::parse(&format!("atlas-dev#{}", 1000 + i)).unwrap(), verdict: None }]).unwrap();
    }
    let mut tr = String::new();
    for i in 0..3000 {
        tr.push_str(&format!("{{\"type\":\"assistant\",\"agentId\":\"a150\",\"message\":{{\"id\":\"m{i}\",\"model\":\"claude-sonnet-5-5\",\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}],\"usage\":{{\"input_tokens\":3,\"output_tokens\":500,\"cache_read_input_tokens\":90000,\"cache_creation_input_tokens\":0}}}}}}\n", "x".repeat(400)));
    }
    // Tool calls too: written_keys parses every tool_use and its result.
    for i in 0..1500 {
        tr.push_str(&format!("{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"t{i}\",\"name\":\"Bash\",\"input\":{{\"command\":\"{}\"}}}}]}}}}\n", "y".repeat(200)));
        tr.push_str(&format!("{{\"type\":\"user\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"t{i}\",\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}]}}}}\n", "z".repeat(300)));
    }
    tr.push_str(&transcript(&["journal:L:0001"]));
    let mut ms: Vec<f64> = Vec::new();
    for _ in 0..100 {
        let t = Instant::now();
        let _ = atlas::judge_outcome::spend(&tr, "a150");
        let _ = facts_for_agent(&tr, &|_| None);
        apply_stop(&log, "a150", &facts("atlas-dev#2000")).unwrap();
        if oldest_owed(&log).is_some() {
            apply_events(&log, &[PrEvent { key: "r".into(), pr: Pr::parse("atlas-dev#2000").unwrap(), verdict: Some("merge".into()) }]).unwrap();
        }
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    ms.sort_by(f64::total_cmp);
    println!("stop writer: transcript {} KB, log {} rows: p50 {:.1} ms, p95 {:.1} ms", tr.len() / 1024, rows(&log).len(), ms[49], ms[94]);
}
