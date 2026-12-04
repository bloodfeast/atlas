//! TASK-JUDGE explore spread and fix-round class (journal:TASK-JUDGE:0386,
//! 0387): the explore falls on the least-explored task kind, a fix round
//! routes at or below its parent launch's cell, and each row records its
//! task kind. Fix round 1 (journal:TASK-JUDGE:0395): the spread is by
//! rate, a fix round's parent is found by PR, brief stem, then lane, FINISH
//! names are continuations, and brief writers are their own kind.

mod common;

use std::path::{Path, PathBuf};

use atlas::hooks::{HookAnswer, HookEvent, Hooks};
use atlas::json;
use atlas::json::Value;
use atlas::judge_enforce::{fix_cell, kind_of, row_task, seed_kinds, spread_allows, task_kind, Ask, KindCount};
use atlas::memory::settings::Settings;
use atlas::taskjudge::{ClassifierSettings, JudgeMode, Override, ScoreSource};
use common::*;

struct Fx {
    t: Temp,
    s: Settings,
    log: PathBuf,
}

/// Enforced, the kind source (a builder scores 5): the pick is opus/medium,
/// the rung below it sonnet/medium, explore every 5th routed launch. The
/// dogfood log holds `rows`.
fn fx(tag: &str, rows: &str) -> Fx {
    let t = Temp::new(tag);
    let mut s = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    s.snapshot_secs = 0;
    s.compact.claude = atlas::autocompact::ClaudeCompact { window: 1_000_000, ..Default::default() };
    let log = t.path().join("dogfood").join("log.jsonl");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, rows).unwrap();
    let cells = t.path().join("cells.json");
    std::fs::write(&cells, r#"{"cells": [{"key": {"kind": null, "has_brief": null}, "scope": "medium", "unk": "few"}]}"#).unwrap();
    s.orchestrate.judge.enabled = true;
    s.orchestrate.judge.cells = Some(cells);
    s.orchestrate.judge.mode = JudgeMode::Enforced;
    s.orchestrate.judge.log = Some(log.clone());
    s.orchestrate.judge.classifier = ClassifierSettings { enabled: true, source: ScoreSource::Kind, ..Default::default() };
    let m = &mut s.orchestrate.judge.classifier.map;
    m.builder = Some(Override { enabled: true, max_score: 3, pick: ("sonnet".into(), "medium".into()) });
    m.base[5] = ("opus".into(), "medium".into());
    Fx { t, s, log }
}

/// A routed (or explore) builder row of `lane` for brief file `brief`.
fn row(lane: &str, brief: &str, explore: bool) -> String {
    format!("{{\"lane\": \"{lane}\", \"brief\": \"{brief}\", \"explore\": {explore}, \"brandon_named\": false, \"outcome\": null}}\n")
}

/// The parent: GADGET's last builder row, launched at `launched`.
fn parent(launched: &str) -> String {
    format!(
        "{{\"lane\": \"GADGET\", \"brief\": \"BRIEF_GADGET.md\", \"pick\": \"opus/medium\", \"launched\": \"{launched}\", \"explore\": false, \"brandon_named\": false, \"outcome\": null, \"agent_id\": \"ag1\", \"tool_use_id\": \"tu1\"}}\n"
    )
}

const SPECIFIED: &str = "Acceptance: tests/gadget.rs::spins\nDeliverables: 2\nCaptures: no\nArt: no\nBuild the gadget.\n";

fn prompt(dir: &Path, name: &str, judge: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, SPECIFIED).unwrap();
    format!("Kind: builder\nLane: GADGET\nYour brief is {}; read it.\n{judge}", p.display()).replace('\\', "/")
}

fn launch(h: &mut Hooks, prompt: &str, model: &str, effort: &str, id: &str) -> HookAnswer {
    let ev = HookEvent {
        event: "PreToolUse".into(),
        session_id: "s1".into(),
        tool_name: "Agent".into(),
        tool_prompt: prompt.into(),
        tool_input: json!({"prompt": prompt, "description": "gadget", "model": model, "effort": effort, "subagent_type": "builder"}),
        tool_use_id: id.into(),
        ..HookEvent::default()
    };
    h.handle(&ev)
}

fn rows(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter(|l| !l.trim().is_empty()).map(|l| json::parse(l).unwrap()).collect()
}

fn go(h: &mut Hooks, f: &Fx, name: &str, judge: &str, m: &str, e: &str, id: &str) -> HookAnswer {
    launch(h, &prompt(f.t.path(), name, judge), m, e, id)
}

fn p(m: &str, e: &str) -> (String, String) {
    (m.to_string(), e.to_string())
}

#[test]
fn task_kind_from_brief_lane_and_line() {
    let plain = Ask::Plain;
    assert_eq!(task_kind("BRIEF_ATLAS_459_FIX1.md", "L", &plain), "fix");
    assert_eq!(task_kind("BRIEF_ATLAS_TEAM_3_FOLLOWUPS.md", "L", &plain), "fix");
    assert_eq!(task_kind("BRIEF_X_FIX2_CONT1.md", "L", &plain), "fix");
    assert_eq!(task_kind("BRIEF_NAPALM_GROUND_CONT4.md", "L", &plain), "continuation");
    assert_eq!(task_kind("BRIEF_ATLAS_RELEASE_0150_CONT2.md", "L", &plain), "ship");
    assert_eq!(task_kind("BRIEF_THING.md", "ATLAS-RELEASE", &plain), "ship");
    assert_eq!(task_kind("BRIEF_DOC_AUDIT.md", "L", &plain), "research");
    assert_eq!(task_kind("BRIEF_GADGET.md", "L", &plain), "build");
    // A word, not a substring: FIXTURES, CONTEXT and PREFIX are builds.
    assert_eq!(task_kind("BRIEF_FIXTURES_CONTEXT_PREFIX.md", "L", &plain), "build");
    // The line decides when the name does not.
    assert_eq!(task_kind("BRIEF_GADGET.md", "L", &Ask::Continue(None)), "continuation");
    assert_eq!(task_kind("BRIEF_GADGET.md", "L", &Ask::Climb("opus".into(), "high".into(), None)), "fix");
}

#[test]
fn row_task_reads_the_field_else_derives() {
    let v = |t: &str| json::parse(t).unwrap();
    assert_eq!(row_task(&v(r#"{"task_kind": "research", "brief": "BRIEF_X_FIX1.md"}"#)), "research");
    assert_eq!(row_task(&v(r#"{"brief": "BRIEF_X_FIX1.md"}"#)), "fix");
    assert_eq!(row_task(&v(r#"{"brief": "BRIEF_X.md", "continue": true}"#)), "continuation");
    assert_eq!(row_task(&v(r#"{"task_kind": "bogus", "brief": "BRIEF_X.md"}"#)), "build");
    let log = format!(
        "{}{}{}",
        row("A", "BRIEF_A_FIX1.md", true),
        row("A", "BRIEF_A.md", false),
        "{\"lane\": \"A\", \"kind\": \"reviewer\", \"explore\": false}\n"
    );
    let k = seed_kinds(&log);
    assert_eq!(k["fix"], KindCount { routed: 1, explored: 1 });
    assert_eq!(k["build"], KindCount { routed: 1, explored: 0 });
    assert_eq!(k.len(), 2, "a reviewer row is not counted");
}

#[test]
fn fix_cell_is_one_class_under_the_parent() {
    assert_eq!(fix_cell(&p("opus", "medium")), p("sonnet", "medium"));
    assert_eq!(fix_cell(&p("opus", "high")), p("sonnet", "medium"));
    assert_eq!(fix_cell(&p("fable", "high")), p("opus", "medium"));
    assert_eq!(fix_cell(&p("sonnet", "high")), p("sonnet", "medium"));
    assert_eq!(fix_cell(&p("sonnet", "medium")), p("sonnet", "medium"));
    assert_eq!(fix_cell(&p("haiku", "medium")), p("haiku", "medium"));
}

#[test]
fn spread_allows_a_kind_at_or_below_the_overall_share() {
    let k = |l: &[(&str, usize, usize)]| l.iter().map(|(n, r, x)| (n.to_string(), KindCount { routed: *r, explored: *x })).collect();
    // Overall 5 explores in 12 launches: fix 3/6 and ship 1/2 are over it, build 1/4 under.
    let kinds = k(&[("fix", 6, 3), ("build", 4, 1), ("ship", 2, 1)]);
    assert!(!spread_allows("fix", &kinds, false));
    assert!(spread_allows("build", &kinds, false));
    assert!(!spread_allows("ship", &kinds, false));
    // A kind never seen has no explores: it is always allowed.
    assert!(spread_allows("research", &kinds, false));
    // Overdue lets any kind through.
    assert!(spread_allows("fix", &kinds, true));
}

#[test]
fn fix_round_routes_below_an_opus_parent() {
    let f = fx("tjs-fix", &parent("opus/medium"));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    // The classifier picks opus/medium; the fix round's pick is sonnet/medium.
    let d = go(&mut h, &f, "BRIEF_GADGET_FIX1.md", "", "opus", "medium", "d1").deny.expect("a fix round at the parent's class is denied");
    assert!(d.contains("sonnet/medium"), "{d}");
    let a = go(&mut h, &f, "BRIEF_GADGET_FIX1.md", "", "sonnet", "medium", "f1");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    let last = &r[1];
    assert_eq!(last["task_kind"].as_str(), Some("fix"));
    assert_eq!(last["pick"].as_str(), Some("sonnet/medium"));
    assert_eq!(last["classifier_pick"].as_str(), Some("opus/medium"));
    assert_eq!(last["parent_pair"].as_str(), Some("opus/medium"));
    assert_eq!(last["parent_run"].as_str(), Some("ag1"));
    assert_eq!(last["launched"].as_str(), Some("sonnet/medium"));
}

#[test]
fn fix_round_is_never_raised_and_brandon_named_is_kept() {
    // A sonnet/medium parent: the fix round runs there (a fix round is never routed above its parent).
    let f = fx("tjs-fix-keep", &parent("sonnet/medium"));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go(&mut h, &f, "BRIEF_GADGET_FIX2.md", "", "sonnet", "medium", "f1");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!((r[1]["classifier_pick"].as_str(), r[1]["parent_pair"].as_str()), (Some("opus/medium"), Some("sonnet/medium")));
    // Brandon-named is exempt from the class.
    let f = fx("tjs-fix-named", &parent("opus/medium"));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go(&mut h, &f, "BRIEF_GADGET_FIX1.md", "Judge: brandon-named opus/medium", "opus", "medium", "f1");
    assert!(a.deny.is_none(), "{a:?}");
    assert!(rows(&f.log)[1]["parent_pair"].is_null());
    // No parent row for the lane: the classifier's pick stands.
    let f = fx("tjs-fix-orphan", &row("OTHER", "BRIEF_OTHER.md", false));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go(&mut h, &f, "BRIEF_GADGET_FIX1.md", "", "opus", "medium", "f1");
    assert!(a.deny.is_none(), "{a:?}");
}

#[test]
fn a_fresh_build_is_not_lowered() {
    let f = fx("tjs-build", &parent("opus/medium"));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go(&mut h, &f, "BRIEF_GADGET2.md", "", "opus", "medium", "b1");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(rows(&f.log)[1]["task_kind"].as_str(), Some("build"));
}

/// Two explored fix rounds and four routed builds: the explore is due, and
/// the over-explored fix kind lets it pass to a build.
fn skewed() -> String {
    let mut s = row("X", "BRIEF_X_FIX1.md", true) + &row("X", "BRIEF_X_FIX2.md", true);
    for i in 0..4 {
        s += &row("X", &format!("BRIEF_X{i}.md"), false);
    }
    s
}

#[test]
fn the_explore_passes_over_an_over_explored_kind() {
    let f = fx("tjs-spread", &skewed());
    let mut h = Hooks::open(f.s.clone()).unwrap();
    // The cadence is due (4 routed since the last explore), but fix has been
    // explored twice and build never: a fix round launches at its pick.
    let a = go(&mut h, &f, "BRIEF_Y_FIX3.md", "", "opus", "medium", "x1");
    assert!(a.deny.is_none(), "{a:?}");
    // The next build is the explore.
    let d = go(&mut h, &f, "BRIEF_GADGET.md", "", "opus", "medium", "x2").deny.expect("the explore is due for a build");
    assert!(d.contains("the explore launch is due"), "{d}");
    let a = go(&mut h, &f, "BRIEF_GADGET.md", "Judge: explore", "sonnet", "medium", "x3");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    let last = r.last().unwrap();
    assert_eq!((last["explore"].as_bool(), last["task_kind"].as_str()), (Some(true), Some("build")));
    // The counter file keeps the per-kind counts.
    let c = std::fs::read_to_string(f.t.path().join("state").join("judge-explore.json")).unwrap();
    let c = json::parse(&c).unwrap();
    assert_eq!(c["by_kind"]["build"]["explored"].as_u64(), Some(1), "{c:?}");
    assert_eq!(c["by_kind"]["fix"]["routed"].as_u64(), Some(3), "{c:?}");
}

#[test]
fn an_explore_denied_to_the_over_explored_kind_names_why() {
    let f = fx("tjs-spread-explore", &skewed());
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let d = go(&mut h, &f, "BRIEF_Y_FIX3.md", "Judge: explore", "sonnet", "medium", "x1")
        .deny
        .expect("an explore on an over-explored kind is denied");
    assert!(d.contains("spread over task kinds"), "{d}");
}

#[test]
fn an_overdue_explore_falls_on_any_kind() {
    // Nine routed launches since the last explore: a whole extra cadence has
    // passed, so a fix round is the explore launch after all.
    let mut log = row("X", "BRIEF_X_FIX1.md", true) + &row("X", "BRIEF_X_FIX2.md", true);
    for i in 0..9 {
        log += &row("X", &format!("BRIEF_X{i}.md"), false);
    }
    let f = fx("tjs-overdue", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let d = go(&mut h, &f, "BRIEF_Y_FIX3.md", "", "opus", "medium", "x1").deny.expect("overdue: due for any kind");
    assert!(d.contains("the explore launch is due"), "{d}");
}

/// Before/after on a real dogfood log: `ATLAS_DOGFOOD_LOG=<log.jsonl> cargo test
/// --features dev --test judge_spread replay_log -- --ignored --nocapture`.
/// Replays the counted builder rows (default cadence 3, score 4 every 2 for 30
/// launches) through the round-1 count rule (a kind's explores at or below every
/// other kind's) and the rate rule ([`spread_allows`]), beside the rows' own
/// explore flags; and finds each fix row's parent on the log before it.
#[test]
#[ignore]
fn replay_log() {
    use atlas::judge_enforce::{due, fix_parent, LADDER};
    use std::collections::BTreeMap;
    /// One rule's replay state.
    #[derive(Default)]
    struct Sim {
        kinds: BTreeMap<String, KindCount>,
        since: usize,
        s4_since: usize,
        overdue_escapes: usize,
    }
    let count_rule = |task: &str, kinds: &BTreeMap<String, KindCount>, overdue: bool| {
        let mine = kinds.get(task).map_or(0, |k| k.explored);
        overdue || kinds.values().all(|k| mine <= k.explored)
    };
    let Ok(path) = std::env::var("ATLAS_DOGFOOD_LOG") else { return };
    let text = std::fs::read_to_string(path).unwrap();
    let rank = |s: &str| LADDER.iter().position(|(m, e)| format!("{m}/{e}") == s);
    let mut logged: BTreeMap<String, usize> = BTreeMap::new();
    let (mut old, mut new) = (Sim::default(), Sim::default());
    let mut s4_routed = 0usize;
    let mut matched: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut routed_rows, mut lowered, mut fix_rows) = (0, 0, 0);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    for (i, l) in lines.iter().enumerate() {
        let Ok(v) = json::parse(l) else { continue };
        if v["kind"].as_str().unwrap_or("builder") != "builder" {
            continue;
        }
        let lane = v["lane"].as_str().unwrap_or("");
        let task = row_task(&v);
        if ["brandon_named", "speculative", "climb", "continue"].iter().any(|k| v[*k].as_bool() == Some(true)) {
            continue;
        }
        routed_rows += 1;
        if v["explore"].as_bool() == Some(true) {
            *logged.entry(task.to_string()).or_default() += 1;
        }
        if task == "fix" {
            fix_rows += 1;
            let parent = fix_parent(&lines[..i].join("\n"), lane, v["brief"].as_str().unwrap_or(""), "");
            *matched.entry(parent.as_ref().and_then(|r| r.parent_match).unwrap_or("none")).or_default() += 1;
            if let (Some(pk), Some(pa)) = (v["pick"].as_str().and_then(rank), parent.and_then(|r| r.pair)) {
                let (cm, ce) = fix_cell(&pa);
                if rank(&format!("{cm}/{ce}")).is_some_and(|c| pk > c) {
                    lowered += 1;
                }
            }
        }
        let own = v["score"].as_u64() == Some(4) && s4_routed < 30;
        for (sim, rule) in [(&mut old, &count_rule as &dyn Fn(&str, &BTreeMap<String, KindCount>, bool) -> bool), (&mut new, &spread_allows)] {
            let (s, every) = if own { (sim.s4_since, 2) } else { (sim.since, 3) };
            let overdue = s + 1 >= 2 * every;
            let explore = due(s, every) && rule(task, &sim.kinds, overdue);
            if explore && !rule(task, &sim.kinds, false) {
                sim.overdue_escapes += 1;
            }
            let k = sim.kinds.entry(task.to_string()).or_default();
            k.routed += 1;
            k.explored += usize::from(explore);
            let n = if explore { 0 } else { s + 1 };
            if own {
                sim.s4_since = n;
            } else {
                sim.since = n;
            }
        }
        if own {
            s4_routed += 1;
        }
    }
    let total = |s: &Sim| s.kinds.values().map(|k| k.explored).sum::<usize>();
    println!("counted builder rows {routed_rows}, fix rows {fix_rows}, fix rows whose pick the class lowers {lowered}");
    println!("fix-row parents by match: {matched:?}");
    println!("| task kind | launches | explores logged | count rule (round 1) | rate rule (fix 1) |");
    println!("|---|---|---|---|---|");
    for (k, c) in &new.kinds {
        let o = old.kinds.get(k).map_or(0, |c| c.explored);
        let share = |x: usize| format!("{x} ({:.0}%)", 100.0 * x as f64 / c.routed.max(1) as f64);
        println!("| {k} | {} | {} | {} | {} |", c.routed, share(logged.get(k).copied().unwrap_or(0)), share(o), share(c.explored));
    }
    let all = |x: usize| format!("{x} ({:.0}%)", 100.0 * x as f64 / routed_rows.max(1) as f64);
    println!("| all | {routed_rows} | {} | {} | {} |", all(logged.values().sum()), all(total(&old)), all(total(&new)));
    println!("| overdue escapes | | | {} | {} |", old.overdue_escapes, new.overdue_escapes);
}

// Fix round 1 (journal:TASK-JUDGE:0395).

/// A builder row of `lane` for `brief`, launched at `launched` by agent `id`,
/// with the `pr` the outcome backfill writes when given.
fn launched_row(lane: &str, brief: &str, launched: &str, pr: Option<&str>, id: &str, explore: bool) -> String {
    let pr = pr.map_or(String::new(), |p| format!(", \"pr\": \"{p}\""));
    format!(
        "{{\"lane\": \"{lane}\", \"brief\": \"{brief}\", \"pick\": \"opus/medium\", \"launched\": \"{launched}\", \"explore\": {explore}, \"brandon_named\": false, \"outcome\": null, \"agent_id\": \"{id}\", \"tool_use_id\": \"t{id}\"{pr}}}\n"
    )
}

/// A launch of `subagent_type` `ty` at `at` (`model/effort`).
fn launch_as(h: &mut Hooks, prompt: &str, ty: &str, at: &str, id: &str) -> HookAnswer {
    let (m, e) = at.split_once('/').unwrap();
    let ev = HookEvent {
        event: "PreToolUse".into(),
        session_id: "s1".into(),
        tool_name: "Agent".into(),
        tool_prompt: prompt.into(),
        tool_input: json!({"prompt": prompt, "description": "gadget", "model": m, "effort": e, "subagent_type": ty}),
        tool_use_id: id.into(),
        ..HookEvent::default()
    };
    h.handle(&ev)
}

/// A builder launch in `lane` of brief `name`, written with `acceptance`: `b` is (lane, name, acceptance).
fn go_in(h: &mut Hooks, f: &Fx, b: (&str, &str, &str), judge: &str, at: &str, id: &str) -> HookAnswer {
    let (lane, name, acceptance) = b;
    let p = f.t.path().join(name);
    std::fs::write(&p, format!("Acceptance: {acceptance}\nDeliverables: 1\nCaptures: no\nArt: no\nFix it.\n")).unwrap();
    let prompt = format!("Kind: builder\nLane: {lane}\nYour brief is {}; read it.\n{judge}", p.display()).replace('\\', "/");
    launch_as(h, &prompt, "builder", at, id)
}

/// The parent fields of a row: run, pair and how it was matched.
fn parent_of(v: &Value) -> (Option<&str>, Option<&str>, Option<&str>) {
    (v["parent_run"].as_str(), v["parent_pair"].as_str(), v["parent_match"].as_str())
}

#[test]
fn spread_compares_each_kind_with_the_overall_share() {
    let k = |l: &[(&str, usize, usize)]| l.iter().map(|(n, r, x)| (n.to_string(), KindCount { routed: *r, explored: *x })).collect();
    // Overall 6 explores in 42 launches.
    let kinds = k(&[("build", 30, 3), ("fix", 10, 2), ("ship", 2, 1)]);
    assert!(spread_allows("build", &kinds, false), "build 3/30 is under 6/42");
    assert!(!spread_allows("fix", &kinds, false), "fix 2/10 is over 6/42");
    assert!(!spread_allows("ship", &kinds, false), "ship 1/2 is over 6/42");
    assert!(spread_allows("research", &kinds, false), "a kind with no launches yet");
    assert!(spread_allows("ship", &kinds, true), "overdue lets any kind through");
    // At exactly the overall share: allowed.
    let even = k(&[("build", 10, 2), ("fix", 5, 1)]);
    assert!(spread_allows("build", &even, false) && spread_allows("fix", &even, false));
    // A kind on the books with no routed launches is unseen.
    assert!(spread_allows("research", &k(&[("build", 4, 4), ("research", 0, 0)]), false));
}

#[test]
fn a_fix_round_finds_its_parent_by_pr_not_the_lanes_last_row() {
    // Two PRs in one lane: the #479 launch, then a new #485 build (the last row).
    let log = launched_row("ATLAS-V03", "BRIEF_RESUME_DELTA.md", "opus/medium", Some("atlas-dev#479"), "agA", false)
        + &launched_row("ATLAS-V03", "BRIEF_485_LANE_SEARCH_FINAL.md", "haiku/medium", None, "agB", false);
    let f = fx("tjs-parent-pr", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("ATLAS-V03", "BRIEF_479_FOLLOWUPS_FINAL.md", "tests/x.rs::y"), "", "sonnet/medium", "p1");
    assert!(a.deny.is_none(), "the cap is one class under the #479 launch's opus/medium: {a:?}");
    let r = rows(&f.log);
    assert_eq!(parent_of(&r[2]), (Some("agA"), Some("opus/medium"), Some("pr")));
    assert_eq!(r[2]["task_kind"].as_str(), Some("fix"));
    // The number from the Acceptance line alone.
    let a = go_in(&mut h, &f, ("ATLAS-V03", "BRIEF_ZED_FIX1.md", "atlas-dev #479 review rework"), "", "sonnet/medium", "p2");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(parent_of(&rows(&f.log)[3]), (Some("agA"), Some("opus/medium"), Some("pr")));
}

#[test]
fn a_fix_round_finds_its_parent_by_brief_stem() {
    let log = launched_row("GADGET", "BRIEF_SKY_RESUME.md", "opus/medium", None, "agA", false)
        + &launched_row("GADGET", "BRIEF_OTHER.md", "haiku/medium", None, "agB", false);
    let f = fx("tjs-parent-stem", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("GADGET", "BRIEF_SKY_RESUME_FIX3.md", "tests/x.rs::y"), "", "sonnet/medium", "s1");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(parent_of(&rows(&f.log)[2]), (Some("agA"), Some("opus/medium"), Some("stem")));
}

#[test]
fn the_round_one_shape_falls_back_to_the_lanes_last_base_row() {
    // The round-1 base row has no `pr` yet and its name shares nothing with the fix brief's.
    let f = fx("tjs-parent-lane", &launched_row("TASK-JUDGE", "BRIEF_EXPLORE_SPREAD.md", "opus/medium", None, "agA", false));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("TASK-JUDGE", "BRIEF_486_FIX1.md", "atlas-dev #486 (branch explore-spread)"), "", "sonnet/medium", "l1");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(parent_of(&rows(&f.log)[1]), (Some("agA"), Some("opus/medium"), Some("lane")));
}

#[test]
fn a_second_fix_round_is_capped_from_the_base_launch_not_the_first_round() {
    // FIX1 explored at haiku/medium: FIX2's parent is still the base launch.
    let log = launched_row("GADGET", "BRIEF_GADGET.md", "opus/medium", None, "agA", false)
        + &launched_row("GADGET", "BRIEF_GADGET_FIX1.md", "haiku/medium", None, "agB", true);
    let f = fx("tjs-ratchet-explore", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("GADGET", "BRIEF_GADGET_FIX2.md", "tests/x.rs::y"), "", "sonnet/medium", "r1");
    assert!(a.deny.is_none(), "FIX2 does not ratchet below FIX1's explore: {a:?}");
    let r = rows(&f.log);
    assert_eq!(parent_of(&r[2]).0, Some("agA"));
    assert_eq!((r[2]["pick"].as_str(), r[2]["classifier_pick"].as_str()), (Some("sonnet/medium"), Some("opus/medium")));
    // A routed fix row whose PR number and stem both match is skipped too:
    // the parent is the lane's last base row.
    let log = launched_row("GADGET", "BRIEF_GADGET.md", "opus/medium", None, "agA", false)
        + &launched_row("GADGET", "BRIEF_486_FIX1.md", "haiku/medium", None, "agB", false);
    let f = fx("tjs-ratchet-routed", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("GADGET", "BRIEF_486_FIX2.md", "atlas-dev #486"), "", "sonnet/medium", "r2");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(parent_of(&rows(&f.log)[2]), (Some("agA"), Some("opus/medium"), Some("lane")));
}

#[test]
fn climb_and_continue_still_follow_the_lanes_last_row() {
    let log = launched_row("GADGET", "BRIEF_GADGET.md", "opus/medium", None, "agA", false)
        + &launched_row("GADGET", "BRIEF_GADGET_FIX1.md", "sonnet/medium", None, "agB", false);
    let f = fx("tjs-last-row", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("GADGET", "BRIEF_GADGET_CONT1.md", "tests/x.rs::y"), "Judge: continue", "opus/medium", "c1");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!((r[2]["continued_run"].as_str(), r[2]["continued_pair"].as_str()), (Some("agB"), Some("sonnet/medium")));
    assert!(r[2]["parent_match"].is_null());
    // A climb is one rung above the last row's sonnet/medium, not the base row's opus/medium.
    let f = fx("tjs-last-row-climb", &log);
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = go_in(&mut h, &f, ("GADGET", "BRIEF_GADGET_FIX2.md", "tests/x.rs::y"), "Judge: climb sonnet/high", "sonnet/high", "c2");
    assert!(a.deny.is_none(), "{a:?}");
}

#[test]
fn real_brief_names_get_their_task_kinds() {
    let mut table: Vec<(String, &str)> = Vec::new();
    let mut add = |names: &[&str], kind: &'static str| table.extend(names.iter().map(|n| (n.to_string(), kind)));
    // FINISH completes a PR begun earlier, as CONT<n> does (red on the round-1 head).
    add(
        &[
            "BRIEF_ATLAS_PUBLIC21_FINISH",
            "BRIEF_GRASS1_FINISH",
            "BRIEF_GROUND_TEX_511_FINISH",
            "BRIEF_NM_FIELDMAPS_FINISH",
            "BRIEF_NM_ROADS_FINISH",
            "BRIEF_RUNQ_ESCAPE_481_FINISH",
            "BRIEF_VG2_TREES_PR1_FINISH",
            "BRIEF_NEWMAP_P3FINISH",
        ],
        "continuation",
    );
    // Pinning rows: these already pass on the round-1 head.
    add(&["BRIEF_ATLAS_RESUME", "BRIEF_RESUME_DELTA"], "build");
    add(
        &[
            "BRIEF_ATLAS_RESUME_425_FIX1",
            "BRIEF_SKY_RESUME_FIX1",
            "BRIEF_SKY_RESUME_FIX2",
            "BRIEF_SKY_RESUME_FIX3",
            "BRIEF_SKY_RESUME_FIX4",
            "BRIEF_SKY_RESUME_FIX5",
            "BRIEF_SKY_RESUME_FIX6",
            "BRIEF_486_FIX1_FINAL",
            "BRIEF_479_FOLLOWUPS_FINAL",
            "BRIEF_VG2_TREES_FOLLOWUP_CONT1",
        ],
        "fix",
    );
    add(&["BRIEF_NAPALM_GROUND_CONT17_FINAL", "BRIEF_BRUSH_FIRE_LOOK_CONT5_FINAL"], "continuation");
    add(&["BRIEF_TALUS_WIND_FINAL", "BRIEF_HANDLE_TOUCH_ORDER_FINAL", "BRIEF_485_LANE_SEARCH_FINAL"], "build");
    // A word that merely holds FINISH is not one.
    add(&["BRIEF_FINISHING_TOUCHES"], "build");
    for (name, want) in &table {
        assert_eq!(task_kind(&format!("{name}.md"), "L", &Ask::Plain), *want, "{name}");
        let v = json::parse(&format!("{{\"brief\": \"{name}.md\", \"lane\": \"L\"}}")).unwrap();
        assert_eq!(row_task(&v), *want, "{name} as a row");
    }
}

/// A brief-writer launch: `kind_line` and `ty` name it; the brief it names does not exist yet.
fn writer(h: &mut Hooks, f: &Fx, kind_line: &str, ty: &str, judge: &str, at: &str, id: &str) -> HookAnswer {
    let p = f.t.path().join("BRIEF_NOT_WRITTEN_YET.md");
    let prompt = format!("{kind_line}\nLane: GADGET\nWrite the brief to {}.\n{judge}", p.display()).replace('\\', "/");
    launch_as(h, &prompt, ty, at, id)
}

#[test]
fn a_brief_writer_is_its_own_kind_pinned_to_haiku_high() {
    let f = fx("tjs-writer", &parent("opus/medium"));
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let d = writer(&mut h, &f, "Kind: brief writer", "", "", "sonnet/medium", "w1").deny.expect("a brief writer off haiku/high is denied");
    assert!(d.contains("haiku/high"), "{d}");
    assert!(writer(&mut h, &f, "Kind: brief writer", "", "", "haiku/high", "w2").deny.is_none());
    assert!(writer(&mut h, &f, "Kind: brief-writer", "brief-writer", "", "haiku/high", "w3").deny.is_none());
    assert!(writer(&mut h, &f, "", "brief-writer", "", "haiku/high", "w4").deny.is_none());
    for (judge, at) in [("Judge: explore", "haiku/medium"), ("Judge: climb sonnet/medium", "sonnet/medium")] {
        let d = writer(&mut h, &f, "Kind: brief writer", "", judge, at, "wx").deny.expect("explore and climb are builders' only");
        assert!(d.contains("builders' only"), "{d}");
    }
    let a = writer(&mut h, &f, "Kind: brief writer", "", "Judge: brandon-named sonnet/high", "sonnet/high", "w5");
    assert!(a.deny.is_none(), "{a:?}");
    let r = rows(&f.log);
    assert_eq!(r.len(), 5, "{r:?}");
    for x in &r[1..] {
        assert_eq!((x["kind"].as_str(), x["task_kind"].as_str()), (Some("brief-writer"), Some("brief-writer")), "{x:?}");
        assert!(x["classifier_unavailable"].is_null(), "the brief is never read: {x:?}");
    }
    assert_eq!((r[1]["pick"].as_str(), r[1]["launched"].as_str()), (Some("haiku/high"), Some("haiku/high")));
    assert_eq!(r[4]["brandon_named"].as_bool(), Some(true));
    // Only builder rows move the explore counter: no builder launched, no counter file.
    assert!(!f.t.path().join("state").join("judge-explore.json").exists());
    // A row of the kind is its own task kind; an old research row is left as it is.
    assert_eq!(row_task(&r[1]), "brief-writer");
    assert_eq!(atlas::judge_enforce::row_kind(&json::parse(r#"{"kind": "research", "brief": "BRIEF_X.md"}"#).unwrap()), "research");
}

#[test]
fn a_research_launch_still_logs_research_and_kind_of_names_a_brief_writer() {
    let f = fx("tjs-research", "");
    let mut h = Hooks::open(f.s.clone()).unwrap();
    let a = launch_as(&mut h, "Kind: research\nLane: GADGET\nSurvey the gadgets.\n", "", "opus/medium", "q1");
    assert!(a.deny.is_none(), "{a:?}");
    assert_eq!(rows(&f.log)[0]["kind"].as_str(), Some("research"));
    let o = &f.s.orchestrate;
    assert_eq!(kind_of(o, "Kind: brief writer\nWrite it.", "", ""), "brief-writer");
    assert_eq!(kind_of(o, "Kind: brief-writer\nWrite it.", "general-purpose", ""), "brief-writer");
    assert_eq!(kind_of(o, "Write it.", "brief-writer", ""), "brief-writer");
    assert_eq!(kind_of(o, "Write it.", "Explore", ""), "other");
    assert_eq!(kind_of(o, "Kind: research\nLook.", "", ""), "research");
}
