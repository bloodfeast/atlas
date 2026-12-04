//! ORCHESTRATE-0002: guided orchestrate mode (`orchestrate.guided`, on by
//! default) nudges and never denies: an un-briefed builder launch, a builder
//! hand-back with an unreviewed PR, a merge of an unreviewed head, and a
//! first-run card on a session's first Agent launch, each once a session.

use super::*;

fn hooks(tag: &str, guided: bool) -> (Hooks, PathBuf) {
    let dir = std::env::temp_dir().join(format!("atlas-guided-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let vault = dir.join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    let db = dir.join("vaults.sqlite");
    drop(crate::store::Store::open(&db, crate::paths::Vaults::new(&[("v".into(), vault)]).unwrap()).unwrap());
    let mut s = Settings::from_config(None, &db).unwrap();
    s.snapshot_secs = 0;
    s.orchestrate.guided = guided;
    let mut h = Hooks::open(s).unwrap();
    h.set_pr_head(head);
    (h, dir)
}

/// Every PR is at head `6e828cc...` (no gh).
fn head(m: &crate::reviews::Merge, _cwd: &str) -> crate::reviews::HeadResult {
    let n = m.selector.as_deref().and_then(|s| s.parse::<u64>().ok()).ok_or_else(|| "no PR".to_string())?;
    Ok((crate::reviews::Pr { repo: None, number: n }, "6e828cc0123456789abcdef".into()))
}

fn event(v: Value) -> HookEvent {
    HookEvent::from_value(&v)
}

fn obj(pairs: &[(&str, Value)]) -> Value {
    let mut m = crate::json::Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    Value::Object(m)
}

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

fn launch(session: &str, id: &str, ty: &str, prompt: &str) -> HookEvent {
    let input = obj(&[("description", s("d")), ("subagent_type", s(ty)), ("prompt", s(prompt))]);
    event(obj(&[
        ("hook_event_name", s("PreToolUse")),
        ("session_id", s(session)),
        ("tool_name", s("Agent")),
        ("tool_use_id", s(id)),
        ("tool_input", input),
    ]))
}

fn shell(session: &str, cmd: &str) -> HookEvent {
    let input = obj(&[("command", s(cmd))]);
    event(obj(&[
        ("hook_event_name", s("PreToolUse")),
        ("session_id", s(session)),
        ("tool_name", s("Bash")),
        ("tool_use_id", s("b")),
        ("tool_input", input),
    ]))
}

fn stop(session: &str, agent: &str, ty: &str, msg: &str) -> HookEvent {
    event(obj(&[
        ("hook_event_name", s("SubagentStop")),
        ("session_id", s(session)),
        ("agent_id", s(agent)),
        ("agent_type", s(ty)),
        ("last_assistant_message", s(msg)),
    ]))
}

fn file_review(h: &mut Hooks, meta: &str) {
    let mut w = h.store.writer().unwrap();
    let key = w.next_key("journal:L:", 4).unwrap();
    let d = crate::memory::Draft {
        title: "a review".into(),
        meta: format!("{meta}\n"),
        reason: "guided test".into(),
        author: "t".into(),
        client: "t".into(),
        ..crate::memory::Draft::default()
    };
    w.create(&key, "journal", "review", "L", &d, None).unwrap();
    w.commit().unwrap();
}

fn says(a: &HookAnswer, what: &str) -> usize {
    a.context.matches(what).count()
}

const UNBRIEFED: &str = "Kind: builder\nLane: G-1\n\nFix the parser.";

#[test]
fn guided_launch_without_brief_is_allowed_with_one_nudge() {
    let (mut h, dir) = hooks("nobrief", true);
    let a = h.handle(&launch("S", "t1", "builder", UNBRIEFED));
    assert!(a.deny.is_none(), "never denied: {:?}", a.deny);
    assert_eq!(says(&a, GUIDED_NO_BRIEF), 1, "{}", a.context);
    assert!(a.context.contains("BRIEF_<NAME>.md") && a.context.contains("Acceptance: <the named tests"), "the template: {}", a.context);
    // A missing brief named beside a Ticket: line points to atlas brief --ticket.
    let missing = dir.join("BRIEF_GONE.md");
    let p = format!("Kind: builder\nLane: G-2\nTicket: PROJ-12\n\nYour brief is {}; read it.", missing.display());
    let (mut h2, dir2) = hooks("nobrief-ticket", true);
    let b = h2.handle(&launch("S", "t2", "builder", &p));
    assert!(b.deny.is_none() && b.context.contains("atlas brief --ticket PROJ-12 --out"), "{}", b.context);
    // A launch with its brief says nothing; guided off says nothing.
    let brief = dir.join("BRIEF_OK.md");
    std::fs::write(&brief, format!("Kind: builder\nLane: G-3\n{}\n", crate::taskjudge::HEADER_TEMPLATE)).unwrap();
    let (mut h3, dir3) = hooks("briefed", true);
    let c = h3.handle(&launch("S", "t3", "builder", &format!("Kind: builder\nLane: G-3\nYour brief is {}; read it.", brief.display())));
    assert_eq!(says(&c, GUIDED_NO_BRIEF), 0, "{}", c.context);
    let (mut off, dir4) = hooks("nobrief-off", false);
    let d = off.handle(&launch("S", "t4", "builder", UNBRIEFED));
    assert!(d.deny.is_none() && says(&d, "atlas guided") == 0, "{}", d.context);
    drop((h, h2, h3, off));
    for d in [dir, dir2, dir3, dir4] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn handback_with_pr_owes_review_line_and_denies_nothing() {
    let (mut h, dir) = hooks("handback", true);
    let a = h.handle(&stop("S", "b1", "builder", "Done. Opened PR #512, head 6e828cc; gates green."));
    assert!(a.deny.is_none() && a.block.is_none(), "nothing denied: {a:?}");
    // The orchestrator's next call carries it.
    let n = h.handle(&shell("S", "git status"));
    assert!(n.deny.is_none());
    assert_eq!(says(&n, GUIDED_REVIEW_OWED), 1, "{}", n.context);
    assert!(n.context.contains("Kind: reviewer") && n.context.contains("#512"), "a ready reviewer launch: {}", n.context);
    // A PR with a review entry is owed nothing.
    file_review(&mut h, "role: cost\npr: 513\nhead: 6e828cc\nverdict: pass");
    h.handle(&stop("S", "b2", "builder", "PR #513 is up."));
    let m = h.handle(&shell("S", "git status"));
    assert_eq!(says(&m, GUIDED_REVIEW_OWED), 0, "{}", m.context);
    // A reviewer's hand-back owes nothing; guided off says nothing.
    h.handle(&stop("S", "r1", "reviewer", "Reviewed PR #520."));
    assert_eq!(says(&h.handle(&shell("S", "git status")), GUIDED_REVIEW_OWED), 0);
    let (mut off, dir2) = hooks("handback-off", false);
    off.handle(&stop("S", "b1", "builder", "Opened PR #512."));
    assert_eq!(says(&off.handle(&shell("S", "git status")), "atlas guided"), 0);
    drop((h, off));
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn guided_merge_without_review_warns_and_allows() {
    let (mut h, dir) = hooks("merge", true);
    let a = h.handle(&shell("S", "gh pr merge 99 --squash"));
    assert!(a.deny.is_none(), "never denied: {:?}", a.deny);
    assert_eq!(says(&a, GUIDED_UNREVIEWED_MERGE), 1, "{}", a.context);
    assert!(a.context.contains("#99") && a.context.contains("6e828cc"), "{}", a.context);
    // With a review entry for that head, nothing is said.
    file_review(&mut h, "role: cost\npr: 98\nhead: 6e828cc\nverdict: pass");
    let b = h.handle(&shell("S", "gh pr merge 98 --squash"));
    assert!(b.deny.is_none() && says(&b, GUIDED_UNREVIEWED_MERGE) == 0, "{}", b.context);
    // A head that cannot be read fails open, silently.
    let c = h.handle(&shell("S", "gh pr merge --squash"));
    assert!(c.deny.is_none() && says(&c, GUIDED_UNREVIEWED_MERGE) == 0, "{}", c.context);
    let (mut off, dir2) = hooks("merge-off", false);
    let d = off.handle(&shell("S", "gh pr merge 99 --squash"));
    assert!(d.deny.is_none() && says(&d, "atlas guided") == 0, "{}", d.context);
    drop((h, off));
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn guided_nudges_fire_once_per_session() {
    let (mut h, dir) = hooks("once", true);
    let mut counts = [0usize; 3];
    for session in ["S1", "S2"] {
        counts = [0; 3];
        for i in 0..3 {
            let a = h.handle(&launch(session, &format!("{session}-l{i}"), "builder", UNBRIEFED));
            counts[0] += says(&a, GUIDED_NO_BRIEF);
            h.handle(&stop(session, &format!("{session}-b{i}"), "builder", "Opened PR #700."));
            let n = h.handle(&shell(session, "git status"));
            counts[1] += says(&n, GUIDED_REVIEW_OWED);
            let m = h.handle(&shell(session, "gh pr merge 77 --squash"));
            counts[2] += says(&m, GUIDED_UNREVIEWED_MERGE) + says(&n, GUIDED_UNREVIEWED_MERGE);
        }
        assert_eq!(counts, [1, 1, 1], "each nudge once in session {session}");
    }
    assert_eq!(counts, [1, 1, 1], "a new session says each again");
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn first_agent_launch_gets_one_card_per_session() {
    let (mut h, dir) = hooks("card", true);
    let first = h.handle(&launch("S", "c1", "Explore", "Find the parser."));
    assert!(first.deny.is_none());
    assert_eq!(says(&first, GUIDED_CARD), 1, "{}", first.context);
    assert!(
        first.context.contains("orchestrate skill") && first.context.contains("judge") && first.context.contains("review"),
        "{}",
        first.context
    );
    let second = h.handle(&launch("S", "c2", "builder", UNBRIEFED));
    assert_eq!(says(&second, GUIDED_CARD), 0, "one card a session: {}", second.context);
    // Not on a shell call, and again in a new session.
    assert_eq!(says(&h.handle(&shell("T", "ls")), GUIDED_CARD), 0);
    assert_eq!(says(&h.handle(&launch("T", "c3", "Explore", "Look.")), GUIDED_CARD), 1);
    let (mut off, dir2) = hooks("card-off", false);
    assert_eq!(says(&off.handle(&launch("S", "c1", "Explore", "Find it.")), "atlas guided"), 0);
    drop((h, off));
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

/// The head lookups [`counted_head`] answered. Read by one test only: tests
/// share threads, so the shared [`head`] stub stays uncounted.
static REPEAT_HEADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// [`head`], counted in [`REPEAT_HEADS`].
fn counted_head(m: &crate::reviews::Merge, cwd: &str) -> crate::reviews::HeadResult {
    REPEAT_HEADS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    head(m, cwd)
}

fn in_agent(mut ev: HookEvent, agent: &str) -> HookEvent {
    ev.agent_id = agent.to_string();
    ev
}

fn handback(session: &str, agent: &str, msg: &str) -> HookEvent {
    let input = obj(&[("message", s(msg))]);
    event(obj(&[
        ("hook_event_name", s("PreToolUse")),
        ("session_id", s(session)),
        ("agent_id", s(agent)),
        ("agent_type", s("builder")),
        ("tool_name", s("SubagentHandback")),
        ("tool_use_id", s("h")),
        ("tool_input", input),
    ]))
}

#[test]
fn a_repeat_merge_of_a_warned_pr_makes_no_gh_call() {
    let (mut h, dir) = hooks("repeat-merge", true);
    h.set_pr_head(counted_head);
    let a = h.handle(&shell("S", "gh pr merge 700"));
    assert!(a.deny.is_none(), "never denied: {:?}", a.deny);
    assert_eq!(says(&a, GUIDED_UNREVIEWED_MERGE), 1, "the first merge warns: {}", a.context);
    assert!(a.context.contains("PR #700 at head 6e828cc"), "{}", a.context);
    let b = h.handle(&shell("S", "gh pr merge 700"));
    assert!(b.deny.is_none() && says(&b, GUIDED_UNREVIEWED_MERGE) == 0, "{}", b.context);
    assert_eq!(REPEAT_HEADS.load(std::sync::atomic::Ordering::SeqCst), 1, "one head lookup across both merges");
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_merge_line_stays_off_when_the_review_gate_is_on() {
    let (mut h, dir) = hooks("merge-gate", true);
    // Advisory: the gate warns and does not deny, so only the reviews.on()
    // check keeps guided mode's own line off.
    h.settings.orchestrate.reviews =
        crate::reviews::ReviewSettings { roles: vec!["cost".into()], mode: crate::orchestrate::Mode::Advisory };
    let a = h.handle(&shell("S", "gh pr merge 700"));
    assert!(a.deny.is_none(), "advisory never denies: {:?}", a.deny);
    assert!(a.context.contains("700"), "the gate's own warning: {}", a.context);
    assert_eq!(says(&a, GUIDED_UNREVIEWED_MERGE), 0, "{}", a.context);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_subagent_call_does_not_take_the_owed_review_line() {
    let (mut h, dir) = hooks("owed-sub", true);
    h.handle(&stop("S", "b1", "builder", "Done. Opened PR #512, head 6e828cc; gates green."));
    let sub = h.handle(&in_agent(shell("S", "git status"), "x9"));
    assert_eq!(says(&sub, GUIDED_REVIEW_OWED), 0, "a subagent's call: {}", sub.context);
    let main = h.handle(&shell("S", "git status"));
    assert_eq!(says(&main, GUIDED_REVIEW_OWED), 1, "the main session's next call: {}", main.context);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_explore_launch_never_gets_the_no_brief_nudge() {
    let (mut h, dir) = hooks("explore-nobrief", true);
    let a = h.handle(&launch("S", "e1", "Explore", "Find the parser."));
    assert!(a.deny.is_none());
    assert_eq!(says(&a, GUIDED_NO_BRIEF), 0, "{}", a.context);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_handback_report_is_read_for_prs() {
    let (mut h, dir) = hooks("handback-report", true);
    let r = h.handle(&handback("S", "b3", "Opened PR #612."));
    assert!(r.deny.is_none(), "the report backstop accepts it: {:?}", r.deny);
    h.handle(&stop("S", "b3", "builder", "Done; gates green."));
    let n = h.handle(&shell("S", "git status"));
    assert_eq!(says(&n, GUIDED_REVIEW_OWED), 1, "{}", n.context);
    assert!(n.context.contains("#612"), "{}", n.context);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_said_set_is_capped_in_one_session() {
    let (mut h, dir) = hooks("said-cap", true);
    for i in 0..300 {
        h.handle(&shell("S", &format!("gh pr merge {}", 1000 + i)));
        assert!(h.guided.said_len() <= 256, "said holds {} after merge {i}", h.guided.said_len());
    }
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_new_session_drops_the_old_sessions_state() {
    let (mut h, dir) = hooks("session-prune", true);
    h.handle(&launch("A", "l1", "Explore", "Look."));
    h.handle(&shell("A", "gh pr merge 77"));
    h.handle(&stop("A", "b1", "builder", "Opened PR #512."));
    assert!(h.guided.said_len() >= 2 && h.guided.owed_len() == 1, "A said lines and queued one");
    h.handle(&shell("B", "git status"));
    assert_eq!((h.guided.said_len(), h.guided.owed_len()), (0, 0), "B's first call drops A's state");
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_review_of_another_repos_pr_does_not_cover_the_handback() {
    let (mut h, dir) = hooks("other-repo", true);
    file_review(&mut h, "role: cost\nrepo: x/y\npr: 512\nhead: 6e828cc\nverdict: pass");
    h.handle(&stop("S", "b1", "builder", "Opened PR #512 (https://github.com/o/r/pull/512)."));
    let n = h.handle(&shell("S", "git status"));
    assert_eq!(says(&n, GUIDED_REVIEW_OWED), 1, "{}", n.context);
    assert!(n.context.contains("o/r#512"), "{}", n.context);
    // A repo-less hand-back still matches that number in any repo.
    h.handle(&stop("S", "b2", "builder", "Opened PR #512."));
    let m = h.handle(&shell("S", "git status"));
    assert_eq!(says(&m, GUIDED_REVIEW_OWED), 0, "{}", m.context);
    drop(h);
    let _ = std::fs::remove_dir_all(dir);
}
