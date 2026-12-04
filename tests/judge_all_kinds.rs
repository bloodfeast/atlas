//! TASK-JUDGE 0343: the enforced judge hook logs and checks every agent
//! kind (reviewer, research, other), with a `kind` field on every row; the
//! explore cadence stays builders'; `note op=judge` reports the pick the
//! hook enforces.

mod common;

use std::path::{Path, PathBuf};

use atlas::hooks::{HookAnswer, HookEvent, Hooks};
use atlas::json;
use atlas::json::Value;
use atlas::memory::settings::Settings;
use atlas::taskjudge::{ClassifierSettings, JudgeMode, ScoreSource};
use common::*;

struct Fx {
    t: Temp,
    s: Settings,
    log: PathBuf,
}

/// Enforced, the kind source (reviewer 0, research 2, builder 5, other 0),
/// the map reviewer sonnet/medium (the map's lowest rung), research
/// sonnet/high, builder opus/high (the rung below it opus/medium). The log
/// is in the temp folder, never the live one.
fn fx(tag: &str, rows: &str) -> Fx {
    let t = Temp::new(tag);
    let mut s = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    s.snapshot_secs = 0;
    // A server opens the store before any hook does.
    std::fs::create_dir_all(t.path().join("state")).unwrap();
    s.compact.claude = atlas::autocompact::ClaudeCompact { window: 1_000_000, ..Default::default() };
    let log = t.path().join("dogfood").join("log.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, rows).unwrap();
    // The server loads the encoder when memory is set (judge_task).
    let model = t.path().join("tiny.atm");
    std::fs::write(&model, atlas::embed::tiny_model_bytes(true, 7)).unwrap();
    s.model = model;
    let cells = t.path().join("cells.json");
    std::fs::write(&cells, r#"{"cells": [{"key": {"kind": null, "has_brief": null}, "scope": "medium", "unk": "few"}]}"#).unwrap();
    s.orchestrate.judge.enabled = true;
    s.orchestrate.judge.cells = Some(cells);
    s.orchestrate.judge.mode = JudgeMode::Enforced;
    s.orchestrate.judge.log = Some(log.clone());
    s.orchestrate.judge.classifier = ClassifierSettings { enabled: true, source: ScoreSource::Kind, ..Default::default() };
    let m = &mut s.orchestrate.judge.classifier.map;
    m.base[0] = ("sonnet".into(), "medium".into());
    m.base[2] = ("sonnet".into(), "high".into());
    Fx { t, s, log }
}

/// A prompt of `kind` naming a brief file.
fn prompt(f: &Fx, kind: &str, lane: &str) -> String {
    let b = f.t.path().join("BRIEF_GADGET.md");
    std::fs::write(&b, format!("Kind: {kind}\nDo the gadget work.\n")).unwrap();
    format!("Kind: {kind}\nLane: {lane}\nRead {} in full.", b.display()).replace('\\', "/")
}

fn launch(h: &mut Hooks, prompt: &str, ty: &str, model: &str, effort: Option<&str>, id: &str) -> HookAnswer {
    let mut input = json!({"prompt": prompt, "description": "gadget work", "model": model, "subagent_type": ty});
    if let (Some(e), Some(o)) = (effort, input.as_object_mut()) {
        o.insert("effort".into(), json!(e));
    }
    let ev = HookEvent {
        event: "PreToolUse".into(),
        session_id: "s1".into(),
        tool_name: "Agent".into(),
        tool_prompt: prompt.into(),
        tool_input: input,
        tool_use_id: id.into(),
        ..HookEvent::default()
    };
    h.handle(&ev)
}

fn rows(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(|l| json::parse(l).unwrap()).collect()
}

fn routed(n: usize) -> String {
    (0..n).map(|_| "{\"lane\": \"X\", \"explore\": false, \"brandon_named\": false, \"outcome\": null}\n").collect()
}

#[test]
fn a_reviewer_launch_is_held_to_its_pick_and_logged_with_its_kind() {
    let f = fx("jak-reviewer", "");
    // The judge's own lines only, without guided mode's first-run card.
    let mut s = f.s.clone();
    s.orchestrate.guided = false;
    let mut h = Hooks::open(s).unwrap();
    let p = prompt(&f, "reviewer", "REVIEW-X");
    let deny = launch(&mut h, &p, "reviewer", "opus", Some("high"), "v1").deny.expect("off the pick is denied");
    assert!(deny.contains("the pick is sonnet/medium") && deny.contains("reviewer"), "{deny}");
    assert!(rows(&f.log).is_empty(), "a denied launch writes no row");
    let a = launch(&mut h, &p, "reviewer", "sonnet", Some("medium"), "v2");
    assert!(a.deny.is_none(), "{a:?}");
    assert!(a.context.is_empty(), "a launch at its pick prints nothing: {}", a.context);
    let r = rows(&f.log);
    assert_eq!(r.len(), 1);
    let r = &r[0];
    assert_eq!((r["kind"].as_str(), r["lane"].as_str(), r["pick"].as_str(), r["launched"].as_str()), (Some("reviewer"), Some("REVIEW-X"), Some("sonnet/medium"), Some("sonnet/medium")));
    assert_eq!((r["explore"].as_bool(), r["source"].as_str(), r["score"].as_u64()), (Some(false), Some("kind"), Some(0)));
    assert!(r["outcome"].is_null() && r["agent_id"].is_null() && r["brief"].as_str().unwrap().ends_with("BRIEF_GADGET.md"));
    assert!(atlas::judge_enforce::fill_agent(&f.log, "v2", "agent5").unwrap());
}

#[test]
fn a_reviewer_whose_brief_is_named_brief_review_is_scored_by_the_hook_and_note_judge() {
    let f = fx("jak-brief-review", "");
    let b = f.t.path().join("BRIEF_REVIEW_PUBLIC32.md");
    std::fs::write(&b, "Kind: reviewer\nReview the PR.\n").unwrap();
    let p = format!("Brief: {}. Read it and follow it.", b.display()).replace('\\', "/");
    let vaults = common::Fx::new("jak-brief-review-srv");
    let mut srv = vaults.server();
    srv.set_memory(f.s.clone());
    let j = call(&mut srv, "judge_task", json!({"prompt": p.as_str(), "kind": "reviewer", "format": "json"}));
    assert!(j["classifier"]["unavailable"].is_null() && j["score"] == 0, "{j}");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = launch(&mut h, &p, "reviewer", "sonnet", Some("medium"), "br1");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!((r[0]["pick"].as_str(), r[0]["classifier_unavailable"].is_null()), (Some("sonnet/medium"), true), "{}", r[0]);
}

#[test]
fn a_research_launch_is_held_to_its_pick_and_logged_with_its_kind() {
    let f = fx("jak-research", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let p = prompt(&f, "research", "RES-X");
    assert!(launch(&mut h, &p, "research", "sonnet", Some("medium"), "r1").deny.unwrap().contains("the pick is sonnet/high"));
    assert!(launch(&mut h, &p, "research", "sonnet", Some("high"), "r2").deny.is_none());
    let r = rows(&f.log);
    assert_eq!((r.len(), r[0]["kind"].as_str(), r[0]["pick"].as_str()), (1, Some("research"), Some("sonnet/high")));
}

#[test]
fn another_launch_is_logged_with_no_pick_check_and_a_briefless_reviewer_is_admitted_with_the_reason() {
    let f = fx("jak-other", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    // No Kind line, no brief, a general-purpose agent: other, never denied.
    let a = launch(&mut h, "Find the answer.", "general-purpose", "haiku", None, "o1");
    assert!(a.deny.is_none(), "{a:?}");
    // A reviewer that names no brief has no pick: admitted at its pair, but a
    // Brandon's-call pair (xhigh or max effort) needs `Judge: brandon-named`
    // here as for a builder (S3).
    let rv = "Kind: reviewer\nLane: R2\nReview the diff.";
    let deny = launch(&mut h, rv, "reviewer", "opus", Some("max"), "o2").deny.expect("opus/max without brandon-named is denied");
    assert!(deny.contains("Brandon's call") && deny.contains("brandon-named opus/max"), "{deny}");
    let deny = launch(&mut h, "Find the answer.", "general-purpose", "fable", Some("max"), "o2b").deny.expect("an other launch at fable/max is denied too");
    assert!(deny.contains("brandon-named fable/max"), "{deny}");
    assert!(rows(&f.log).len() == 1, "a denied launch writes no row");
    let a = launch(&mut h, rv, "reviewer", "opus", Some("high"), "o2c");
    assert!(a.deny.is_none(), "{a:?}");
    let a = launch(&mut h, &format!("{rv}\nJudge: brandon-named opus/max"), "reviewer", "opus", Some("max"), "o2d");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!((r.len(), r[0]["kind"].as_str(), r[1]["kind"].as_str()), (3, Some("other"), Some("reviewer")));
    assert_eq!(r[2]["brandon_named"].as_bool(), Some(true));
    assert!(r[1]["classifier_unavailable"].as_str().unwrap().contains("names no brief"), "{}", r[1]);
    assert!(r[1]["pick"].is_null() && r[1]["outcome"].is_null());
}

#[test]
fn a_builder_row_names_its_kind_and_only_builders_move_the_explore_counter() {
    // Three routed builder rows (the fourth launch is the fifth builder, so
    // the explore is due after one more) and a reviewer row in the log: the
    // reviewer row neither counts nor resets. A reviewer launch that WAS
    // counted would make the explore due now (S2).
    let log = format!("{}{{\"lane\":\"Y\",\"kind\":\"reviewer\",\"explore\":true,\"outcome\":null}}\n", routed(3));
    assert_eq!(atlas::judge_enforce::seed(&log), 3);
    let f = fx("jak-counter", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    // A reviewer launch at the map's lowest rung: admitted at the pick,
    // counter untouched.
    let p = prompt(&f, "reviewer", "REVIEW-Y");
    let a = launch(&mut h, &p, "reviewer", "sonnet", Some("medium"), "c1");
    assert!(a.deny.is_none() && !a.context.contains("explore launch is due"), "{a:?}");
    // A builder at the pick is admitted: the explore is not due yet.
    let b = prompt(&f, "builder", "GADGET");
    let a = launch(&mut h, &b, "builder", "opus", Some("high"), "c2");
    assert!(a.deny.is_none(), "a counted reviewer row would make the explore due: {a:?}");
    // That builder row counted, so the explore is due for the next one.
    let deny = launch(&mut h, &b, "builder", "opus", Some("high"), "c3").deny.unwrap();
    assert!(deny.contains("the explore launch is due: launch at opus/medium"), "{deny}");
    let a = launch(&mut h, &format!("{b}\nJudge: explore"), "builder", "opus", Some("medium"), "c4");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!((r[6]["kind"].as_str(), r[6]["explore"].as_bool()), (Some("builder"), Some(true)));
    assert_eq!((r[4]["kind"].as_str(), r[4]["explore"].as_bool()), (Some("reviewer"), Some(false)));
}

fn won(h: &mut Hooks, id: &str) {
    h.answer_won(&HookEvent { event: "PreToolUse".into(), session_id: "s1".into(), tool_name: "Agent".into(), tool_use_id: id.into(), ..HookEvent::default() });
}

#[test]
fn a_held_reviewer_row_written_at_answer_won_does_not_move_the_explore_counter() {
    // The server holds rows until the answer is sent (#439); the counter
    // moves with the row, and only a builder's row moves it (M1).
    let f = fx("jak-deferred", &routed(3));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    h.defer_judge_rows();
    let p = prompt(&f, "reviewer", "REVIEW-D");
    assert!(launch(&mut h, &p, "reviewer", "sonnet", Some("medium"), "d1").deny.is_none());
    assert_eq!(rows(&f.log).len(), 3, "held until the answer is sent");
    won(&mut h, "d1");
    assert_eq!(rows(&f.log).len(), 4);
    let b = prompt(&f, "builder", "GADGET");
    let a = launch(&mut h, &b, "builder", "opus", Some("high"), "d2");
    assert!(a.deny.is_none(), "a counted reviewer row makes the explore due: {a:?}");
    won(&mut h, "d2");
    let deny = launch(&mut h, &b, "builder", "opus", Some("high"), "d3").deny.expect("the builder row counted");
    assert!(deny.contains("the explore launch is due"), "{deny}");
}

#[test]
fn with_no_log_only_a_builder_launch_moves_the_explore_counter() {
    let mut f = fx("jak-nolog", "");
    f.s.orchestrate.judge.log = None;
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let p = prompt(&f, "reviewer", "REVIEW-N");
    for i in 0..5 {
        let a = launch(&mut h, &p, "reviewer", "sonnet", Some("medium"), &format!("nl{i}"));
        assert!(a.deny.is_none(), "{a:?}");
    }
    let b = prompt(&f, "builder", "GADGET");
    let a = launch(&mut h, &b, "builder", "opus", Some("high"), "nl9");
    assert!(a.deny.is_none(), "five reviewer launches must not make the builder explore due: {a:?}");
}

#[test]
fn an_explore_or_climb_line_on_a_non_builder_is_denied_with_the_rule() {
    let f = fx("jak-no-explore", &routed(4));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let p = prompt(&f, "reviewer", "REVIEW-Z");
    for line in ["Judge: explore", "Judge: explore opus/high", "Judge: climb opus/medium", "Judge: explore bogus-pair"] {
        let deny = launch(&mut h, &format!("{p}\n{line}"), "reviewer", "sonnet", Some("medium"), "n1").deny.unwrap_or_else(|| panic!("{line} admitted"));
        assert!(deny.contains("a reviewer launch has no explore cadence") && deny.contains("builders' only"), "{deny}");
    }
    assert!(rows(&f.log).len() == 4, "no row for a denied launch");
}

#[test]
fn a_rows_without_a_kind_are_builder_rows_and_other_kinds_never_serve_a_climb() {
    let log = "{\"lane\":\"L\",\"pick\":\"opus/medium\",\"launched\":\"sonnet/medium\",\"outcome\":null}\n{\"lane\":\"L\",\"kind\":\"reviewer\",\"pick\":\"sonnet/medium\",\"launched\":\"opus/high\",\"outcome\":null}\n";
    let last = atlas::judge_enforce::last_row(log, "L").unwrap();
    assert_eq!((last.row, last.pair), (1, Some(("sonnet".to_string(), "medium".to_string()))));
    assert_eq!(atlas::judge_enforce::row_kind(&json::parse(log.lines().next().unwrap()).unwrap()), "builder");
    assert_eq!(atlas::judge_enforce::seed(log), 1);
}

#[test]
fn the_owed_outcomes_name_builder_reviewer_and_research_rows_and_never_other() {
    // An `other` row (a fork, a web fetch, a guide) has no outcome schema, so
    // it is never owed (S1); the row number is the log line, not a count.
    let log = "{\"lane\":\"A\",\"outcome\":null}\n{\"lane\":\"B\",\"kind\":\"reviewer\",\"outcome\":null}\n{\"lane\":\"C\",\"kind\":\"research\",\"outcome\":{\"answer\":\"used\"}}\n{\"lane\":\"D\",\"kind\":\"other\",\"outcome\":null}\n{\"lane\":\"E\",\"kind\":\"research\",\"outcome\":null}\n";
    assert_eq!(
        atlas::judge_enforce::owed(log),
        ["dogfood row 1 A (outcome owed)", "dogfood row 2 B reviewer (outcome owed)", "dogfood row 5 E research (outcome owed)"]
    );
}

/// A launch with the given type and description, no model and no effort.
fn launch_bare(h: &mut Hooks, prompt: &str, ty: &str, description: &str, id: &str) -> HookAnswer {
    let input = json!({"prompt": prompt, "description": description, "subagent_type": ty});
    let ev = HookEvent {
        event: "PreToolUse".into(),
        session_id: "s1".into(),
        tool_name: "Agent".into(),
        tool_prompt: prompt.into(),
        tool_input: input,
        tool_use_id: id.into(),
        ..HookEvent::default()
    };
    h.handle(&ev)
}

#[test]
fn explore_plan_review_described_and_fork_launches_are_not_held_to_a_briefs_pick() {
    // S4: no Kind line, a brief named, no model or effort passed (they rely
    // on frontmatter or inherit): admitted and logged as other, never denied
    // for "(none)/(none)".
    let f = fx("jak-s4", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let b = f.t.path().join("BRIEF_GADGET.md");
    std::fs::write(&b, "Look around.\n").unwrap();
    let p = format!("Lane: S4\nRead {}.", b.display()).replace('\\', "/");
    for (i, (ty, desc)) in [("Explore", "find callers"), ("Plan", "plan it"), ("general-purpose", "PR review"), ("fork", "side quest")].into_iter().enumerate() {
        let a = launch_bare(&mut h, &p, ty, desc, &format!("s4{i}"));
        assert!(a.deny.is_none(), "{ty} / {desc}: {a:?}");
    }
    // A fork that names a brief with a Kind line is never denied for its
    // pair either: a fork inherits the parent's model.
    let a = launch_bare(&mut h, &format!("Kind: reviewer\n{p}"), "fork", "fork", "s49");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert!(r.iter().all(|v| v["kind"].as_str() == Some("other")), "{r:?}");
    // A Kind line still wins for a type that is not a fork.
    let a = launch_bare(&mut h, &format!("Kind: research\n{p}"), "Explore", "find", "s50");
    assert!(a.deny.unwrap().contains("research launch asks (none)/(none)"));
}

#[test]
fn a_reviewer_is_scored_on_its_own_review_brief_and_a_builder_must_name_a_non_review_brief() {
    // S5.
    let f = fx("jak-s5", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let build = f.t.path().join("BRIEF_GADGET.md");
    let review = f.t.path().join("BRIEF_REVIEW_GADGET.md");
    std::fs::write(&build, "Kind: builder\nBuild the gadget.\n").unwrap();
    std::fs::write(&review, "Kind: reviewer\nReview the gadget.\n").unwrap();
    let (build, review) = (build.display().to_string().replace('\\', "/"), review.display().to_string().replace('\\', "/"));
    let both = format!("Kind: reviewer\nLane: S5\nReview {review} against {build}.");
    assert!(launch(&mut h, &both, "reviewer", "sonnet", Some("medium"), "s51").deny.is_none());
    let r = rows(&f.log);
    assert!(r[0]["brief"].as_str().unwrap().ends_with("BRIEF_REVIEW_GADGET.md"), "{}", r[0]);
    // A builder naming both is scored on the non-review brief.
    let both_b = format!("Kind: builder\nLane: S5B\nBuild {build}; see also {review}.");
    assert!(launch(&mut h, &both_b, "builder", "opus", Some("high"), "s52").deny.is_none());
    assert!(rows(&f.log)[1]["brief"].as_str().unwrap().ends_with("BRIEF_GADGET.md"));
    // A builder naming only a review brief names no brief.
    let only = format!("Kind: builder\nLane: S5C\nRead {review}.");
    let deny = launch(&mut h, &only, "builder", "opus", Some("high"), "s53").deny.expect("require_brief holds");
    assert!(deny.contains("must name its brief file"), "{deny}");
}

#[test]
fn note_judge_reports_the_pick_the_hook_enforces_for_every_kind() {
    let f = fx("jak-parity", "");
    let vaults = common::Fx::new("jak-parity-srv");
    let mut srv = vaults.server();
    srv.set_memory(f.s.clone());
    let mut h = Hooks::open(f.s.clone()).unwrap();
    // (prompt, subagent_type, isolation): a Kind line each, a reviewer by its
    // type map alone, a builder by type alone and by worktree alone.
    let strip = |p: String| p.lines().skip(1).collect::<Vec<_>>().join("\n");
    let cases = [
        (prompt(&f, "reviewer", "P1"), "reviewer", ""),
        (prompt(&f, "research", "P2"), "research", ""),
        (prompt(&f, "builder", "P3"), "builder", ""),
        (strip(prompt(&f, "reviewer", "P4")), "reviewer", ""),
        (strip(prompt(&f, "builder", "P5")), "builder", ""),
        (strip(prompt(&f, "builder", "P6")), "general-purpose", "worktree"),
    ];
    for (i, (p, ty, iso)) in cases.iter().enumerate() {
        let j = call(&mut srv, "judge_task", json!({"prompt": p.as_str(), "subagent_type": *ty, "isolation": *iso, "format": "json"}));
        let (m, e) = (j["model"].as_str().unwrap().to_string(), j["effort"].as_str().unwrap().to_string());
        // The hook admits at exactly that pair (a builder pick that is due an
        // explore would say so; the log is empty so none is due) ...
        let mut input = json!({"prompt": p.as_str(), "model": m.as_str(), "effort": e.as_str(), "subagent_type": *ty});
        if let (false, Some(o)) = (iso.is_empty(), input.as_object_mut()) {
            o.insert("isolation".into(), json!(*iso));
        }
        let ev = HookEvent { event: "PreToolUse".into(), session_id: "s1".into(), tool_name: "Agent".into(), tool_prompt: p.clone(), tool_input: input, tool_use_id: format!("pp{i}"), ..HookEvent::default() };
        let a = h.handle(&ev);
        assert!(a.deny.is_none(), "case {i} ({m}/{e}): {a:?}");
    }
    let r = rows(&f.log);
    let kinds: Vec<_> = r.iter().map(|v| v["kind"].as_str().unwrap().to_string()).collect();
    assert_eq!(kinds, ["reviewer", "research", "builder", "reviewer", "builder", "builder"]);
    // ... and the answer names the kind it judged.
    let j = call(&mut srv, "judge_task", json!({"prompt": cases[3].0.as_str(), "subagent_type": "reviewer", "format": "json"}));
    assert_eq!(j["kind"], "reviewer");
}

#[test]
fn a_non_builder_launch_at_effort_max_passing_no_model_hits_the_brandon_tier_check() {
    let f = fx("jak-f1", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    for (kind, ty) in [("reviewer", "reviewer"), ("research", "research"), ("other", "general-purpose")] {
        let p = prompt(&f, kind, "F1-X");
        for (e, id) in [("max", "f1a"), ("xhigh", "f1b")] {
            let deny = launch(&mut h, &p, ty, "", Some(e), &format!("{id}{kind}")).deny.unwrap_or_else(|| panic!("{kind} at {e} with no model must be denied"));
            assert!(deny.contains("Brandon"), "{deny}");
        }
    }
    assert!(rows(&f.log).is_empty(), "a denied launch writes no row");
}
