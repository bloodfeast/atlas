//! The dogfood outcome writer: a stop fills the row, a continuation bumps
//! fix_rounds, a review entry fills review, concurrent stops both land, a
//! stop with no row leaves the log alone.

use atlas::json;
use atlas::judge_outcome::{apply_events, apply_stop, facts_from, spend, Applied, Entry, Facts, Pr, PrEvent};

fn row(lane: &str, brief: &str, agent: &str, kind: &str, extra: &str) -> String {
    format!(
        "{{\"ts\":\"2026-12-02T00:00:00.000Z\",\"lane\":\"{lane}\",\"kind\":\"{kind}\",\"brief\":\"{brief}\",\"pick\":\"sonnet/medium\",\"launched\":\"sonnet/medium\",{extra}\"outcome\":null,\"agent_id\":\"{agent}\",\"tool_use_id\":\"t-{agent}\"}}"
    )
}

fn log_with(name: &str, rows: &[String]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-outcome-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("log.jsonl");
    std::fs::write(&p, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    p
}

fn rows(p: &std::path::Path) -> Vec<json::Value> {
    std::fs::read_to_string(p).unwrap().lines().map(|l| json::parse(l).unwrap()).collect()
}

fn facts() -> Facts {
    Facts { gates: Some("pass".into()), pr: Pr::parse("atlas-dev#460"), tokens: Some(1234), cost_usd: Some(0.5), ..Facts::default() }
}

#[test]
fn a_stop_fills_the_row() {
    let log = log_with("fill", &[row("L", "b.md", "a1", "builder", "")]);
    assert_eq!(apply_stop(&log, "a1", &facts()).unwrap(), Applied::Filled);
    let r = &rows(&log)[0];
    let o = &r["outcome"];
    assert_eq!(o["gates"], "pass");
    assert_eq!(o["tokens"].as_u64(), Some(1234));
    assert_eq!(o["cost_usd"].as_f64(), Some(0.5));
    assert_eq!(o["fix_rounds"].as_u64(), Some(0));
    assert_eq!(o["brandon_reject"], false);
    assert_eq!(r["pr"], "atlas-dev#460");
}

#[test]
fn an_early_stop_is_noted() {
    let log = log_with("early", &[row("L", "b.md", "a1", "builder", "")]);
    let entries = [Entry { sub: "handoff".into(), title: "h".into(), ..Entry::default() }];
    let f = facts_from(&entries);
    assert!(f.early_stop);
    apply_stop(&log, "a1", &f).unwrap();
    assert!(rows(&log)[0]["outcome_note"].as_str().unwrap().contains("early stop"));
}

#[test]
fn gates_and_pr_are_read_from_the_journal() {
    let e = |sub: &str, title: &str| Entry { sub: sub.into(), title: title.into(), ..Entry::default() };
    let f = facts_from(&[e("commit", "pr:atlas-dev#461 head:abc; all gates pass"), e("note", "x")]);
    assert_eq!(f.gates.as_deref(), Some("pass"));
    assert_eq!(f.pr, Pr::parse("atlas-dev#461"));
    assert!(!f.early_stop);
    assert_eq!(facts_from(&[e("commit", "done")]).gates, None);
}

#[test]
fn a_continuation_bumps_fix_rounds() {
    let log = log_with("cont", &[row("L", "b.md", "a1", "builder", ""), row("L", "b.md", "a2", "builder", "")]);
    apply_stop(&log, "a1", &facts()).unwrap();
    // The first run's row counts the second launch already, and its cell.
    let r = rows(&log);
    assert_eq!(r[0]["outcome"]["fix_rounds"].as_u64(), Some(1));
    assert_eq!(r[0]["outcome"]["fix_cell"], "sonnet/medium");
    // A third launch on the same brief: the next stop recounts both.
    let mut text = std::fs::read_to_string(&log).unwrap();
    text.push_str(&format!("{}\n", row("L", "b.md", "a3", "builder", "")));
    std::fs::write(&log, text).unwrap();
    apply_stop(&log, "a2", &facts()).unwrap();
    let r = rows(&log);
    assert_eq!(r[0]["outcome"]["fix_rounds"].as_u64(), Some(2));
    assert_eq!(r[1]["outcome"]["fix_rounds"].as_u64(), Some(1));
}

#[test]
fn a_hand_scored_row_is_never_recounted() {
    let scored = row("L", "b.md", "a0", "builder", "").replace("\"outcome\":null", "\"outcome\":{\"gates\":\"pass\",\"review\":null,\"fix_rounds\":7,\"fix_cell\":null,\"merged\":true,\"brandon_reject\":false,\"tokens\":1,\"cost_usd\":1.0}");
    let log = log_with("hand", &[scored.clone(), row("L", "b.md", "a1", "builder", "")]);
    apply_stop(&log, "a1", &facts()).unwrap();
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().next().unwrap(), scored);
}

#[test]
fn a_review_entry_fills_review_and_a_merge_fills_merged() {
    let log = log_with("review", &[row("L", "b.md", "a1", "builder", ""), row("L", "b.md", "a2", "builder", "")]);
    apply_stop(&log, "a1", &facts()).unwrap();
    apply_stop(&log, "a2", &facts()).unwrap();
    let ev = |key: &str, v: Option<&str>| PrEvent { key: key.into(), pr: Pr::parse("atlas-dev#460").unwrap(), verdict: v.map(str::to_string) };
    let evs = [ev("journal:L:0001", Some("request changes")), ev("journal:L:0002", Some("merge"))];
    assert_eq!(apply_events(&log, &evs).unwrap(), Applied::Filled);
    // Running it again gives no row a second review.
    assert_eq!(apply_events(&log, &evs).unwrap(), Applied::Same);
    apply_events(&log, &[ev("journal:L:0003", None)]).unwrap();
    let r = rows(&log);
    assert_eq!(r[0]["outcome"]["review"], "request changes");
    assert_eq!(r[1]["outcome"]["review"], "merge");
    assert_eq!(r[0]["outcome"]["merged"], true);
    assert_eq!(r[1]["outcome"]["merged"], true);
}

#[test]
fn concurrent_stops_both_land() {
    let rs: Vec<String> = (0..8).map(|i| row(&format!("L{i}"), &format!("b{i}.md"), &format!("a{i}"), "builder", "")).collect();
    let log = log_with("conc", &rs);
    let hs: Vec<_> = (0..8)
        .map(|i| {
            let log = log.clone();
            std::thread::spawn(move || {
                // A stop past its lock budget is skipped (TimedOut) and the
                // next stop retries it: bounded, never forever. An append is
                // never refused: past the budget it is held.
                let mut skips = 0;
                loop {
                    match apply_stop(&log, &format!("a{i}"), &facts()) {
                        Ok(_) => break,
                        Err(e) => {
                            assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "the skip path");
                            skips += 1;
                            assert!(skips < 50, "a stop is retried a bounded number of times");
                        }
                    }
                }
                let new = row("X", "x.md", &format!("n{i}"), "builder", "");
                atlas::taskjudge::append_line(&log, &new).expect("an append is held, never lost");
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    // Any held append lands at the next locked write.
    apply_stop(&log, "a0", &facts()).unwrap();
    let r = rows(&log);
    assert_eq!(r.len(), 16);
    assert!((0..8).all(|i| r[i]["outcome"]["gates"] == "pass"), "every stop landed, order kept");
    assert!((0..8).all(|i| r[i]["agent_id"].as_str() == Some(format!("a{i}").as_str())));
}

#[test]
fn a_row_with_no_match_is_left_alone() {
    let log = log_with("none", &[row("L", "b.md", "a1", "builder", "")]);
    let before = std::fs::read(&log).unwrap();
    assert_eq!(apply_stop(&log, "nobody", &facts()).unwrap(), Applied::NoRow);
    assert_eq!(std::fs::read(&log).unwrap(), before);
}

#[test]
fn spend_counts_each_message_once_at_list_price() {
    let rec = |n: u64| {
        format!("{{\"type\":\"assistant\",\"agentId\":\"a1\",\"message\":{{\"id\":\"m1\",\"model\":\"claude-sonnet-5-5\",\"usage\":{{\"input_tokens\":{n},\"output_tokens\":1000000,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0}}}}}}\n")
    };
    let t = format!("{}{}", rec(1), rec(1000000));
    let (tokens, usd) = spend(&t, "a1").unwrap();
    assert_eq!(tokens, 2_000_000);
    assert_eq!(usd, 12.0);
    assert!(spend("", "a1").is_none());
}
