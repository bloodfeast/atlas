//! Tests for the journal-event sync (journal:ATLAS-TRACKERS:0081): a scripted
//! transport answers from fixtures, so no site is ever called.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::api::tests::Script;
use super::http::{Failure, Response};
use super::sync::{apply, event_of, lane_tickets, with_tickets, Event};
use super::write::Env;
use super::{Ctx, Settings};
use crate::json;
use crate::memory::{Draft, MemoryStore};

const SITE: &str = "https://s.example.atlassian.net";
const LANE: &str = "SYNC-LANE";

fn env(n: &str) -> Option<String> {
    match n {
        "E" => Some("e@example.com".into()),
        "T" => Some("READ-SENTINEL".into()),
        "WT" => Some("WRITE-SENTINEL".into()),
        _ => None,
    }
}

fn cfg(sync: &str, writes: &str) -> Settings {
    let text = format!(
        r#"{{"atlassian": {{"site": "{SITE}", "email_env": "E", "token_env": "T", "jira_write_token_env": "WT",
        "min_interval_ms": 0, "max_retries": 1, "max_wait_s": 1, "backoff_ms": 1, "writes": {writes}, "sync": {sync}}}}}"#
    );
    Settings::from_config(Some(&json::parse(&text).unwrap())).unwrap().unwrap()
}

const NAMES: &str = r#""in_progress": "In Progress", "in_review": "In Review", "done": "Done""#;
const ALLOW: &str = r#"{"jira": {"PROJ": ["transition"]}}"#;

fn live() -> Settings {
    cfg(&format!(r#"{{"dry_run": false, {NAMES}}}"#), ALLOW)
}

fn tdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-sync-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn put(dir: &Path, lane: &str, entry: &str, title: &str, meta: &str) -> String {
    put_body(dir, lane, entry, title, meta, "")
}

fn put_body(dir: &Path, lane: &str, entry: &str, title: &str, meta: &str, body: &str) -> String {
    let mut st = MemoryStore::open(&dir.join("memory.sqlite")).unwrap();
    let mut w = st.writer().unwrap();
    let key = w.next_key(&format!("journal:{lane}:"), 4).unwrap();
    let d = Draft {
        title: title.into(),
        meta: meta.into(),
        body: body.into(),
        reason: "test".into(),
        author: "t".into(),
        client: "t".into(),
        provenance: None,
        time: None,
    };
    w.create(&key, "journal", entry, lane, &d, None).unwrap();
    w.add_refs(&key, &[("lane".to_string(), lane.to_string())]).unwrap();
    w.commit().unwrap();
    key
}

fn r(st: u16, body: &str) -> Result<Response, Failure> {
    Ok(Response { status: st, headers: vec![], body: body.as_bytes().to_vec() })
}

fn state(status: &str, category: &str) -> String {
    format!(
        r#"{{"key":"PROJ-12","fields":{{"project":{{"key":"PROJ"}},
        "status":{{"name":"{status}","id":"3","statusCategory":{{"key":"{category}"}}}}}}}}"#
    )
}

fn transitions() -> Result<Response, Failure> {
    r(
        200,
        r#"{"transitions":[{"id":"11","name":"Start","to":{"name":"In Progress","id":"10"}},
        {"id":"21","name":"Review","to":{"name":"In Review","id":"11"}},{"id":"31","name":"Finish","to":{"name":"Done","id":"12"}}]}"#,
    )
}

/// A lane with one ticket (a brief entry's `ticket:` meta), `apply` run over `answers`.
fn go(s: &Settings, e: Event, answers: Vec<Result<Response, Failure>>, tag: &str) -> (Vec<String>, Script, PathBuf) {
    let dir = tdir(tag);
    put(&dir, LANE, "brief", "brief", "ticket: PROJ-12\n");
    let t = Script::new(answers);
    let sleep = |_: Duration| {};
    let db = dir.join("atlas.db");
    let store = dir.join("memory.sqlite");
    let ctx = Ctx { settings: Some(s), db: &db, lean: None, store: &store, env: &env };
    let lines = apply(&ctx, s, &Env { t: &t, sleep: &sleep, now_s: 1_000_000, body: super::adf::BUILDER }, LANE, e);
    (lines, t, dir)
}

fn writes(t: &Script) -> Vec<(String, String)> {
    t.seen.borrow().iter().filter(|x| x.0 != "GET").map(|x| (x.0.clone(), x.1.clone())).collect()
}

fn sent_id(t: &Script) -> String {
    let seen = t.seen.borrow();
    let cfg = &seen.iter().rev().find(|x| x.0 != "GET").expect("a write was sent").3;
    let line = cfg.lines().find_map(|l| l.strip_prefix("data-binary = ")).expect("a body");
    line.replace('\\', "").chars().filter(|c| c.is_ascii_digit()).collect()
}

fn notes(dir: &Path) -> Vec<crate::memory::Head> {
    MemoryStore::open(&dir.join("memory.sqlite")).unwrap().lane(LANE).unwrap().into_iter().filter(|h| h.sub == "note").collect()
}

#[test]
fn the_ticket_line_parses_like_the_other_header_lines() {
    let d = crate::lanes::declared("Kind: builder\nLane: X\nTicket: PROJ-123, proj-7\n- **Ticket:** PROJ-123 and PROJ-9.\nDo it.");
    assert_eq!(d.tickets, vec!["PROJ-123", "PROJ-7", "PROJ-9"]);
    assert_eq!(d.lane.as_deref(), Some("X"));
    // Absent: nothing. Malformed words are dropped. Past the header lines it is body text.
    assert!(crate::lanes::declared("Kind: builder\nLane: X\nDo it.").tickets.is_empty());
    assert!(crate::lanes::declared("Lane: X\nTicket: nonsense 123 PROJ- -5 none\n").tickets.is_empty());
    let late = format!("Lane: X\n{}Ticket: PROJ-1\n", "x\n".repeat(60));
    assert!(crate::lanes::declared(&late).tickets.is_empty());
}

#[test]
fn each_journal_event_is_told_apart() {
    assert_eq!(event_of("brief", "Do it", ""), Some(Event::Launch));
    assert_eq!(event_of("commit", "pr:atlas-dev#430 head:abc1234", ""), Some(Event::Pr));
    assert_eq!(event_of("commit", "opened", "pr: 430\n"), Some(Event::Pr));
    assert_eq!(event_of("commit", "merged #430 (0b4d1260)", ""), Some(Event::Done));
    assert_eq!(event_of("note", "queue: journal:LANE:0007 done", ""), Some(Event::Done));
    assert_eq!(event_of("note", "Queue: journal:LANE:0007 Done.", ""), Some(Event::Done));
    assert_eq!(event_of("commit", "fix the parser", ""), None);
    assert_eq!(event_of("decision", "pr:atlas-dev#430", ""), None);
    assert_eq!(event_of("note", "queue: journal:LANE:0007 done when 0006 is merged", ""), None);
}

#[test]
fn a_brief_keeps_its_tickets_and_the_lane_family_finds_them() {
    let m = with_tickets(String::new(), "brief", "Lane: A\nTicket: PROJ-1, PROJ-2\n");
    assert_eq!(m, "ticket: PROJ-1, PROJ-2\n");
    assert_eq!(with_tickets("k: v".into(), "note", "Ticket: PROJ-1"), "k: v");
    assert_eq!(with_tickets("k: v".into(), "brief", "no tickets"), "k: v");
    let dir = tdir("family");
    put(&dir, "A", "brief", "b", &m);
    put(&dir, "A/2", "launch", "l", "ticket: PROJ-2, PROJ-3\n");
    put(&dir, "B", "brief", "b", "ticket: PROJ-9\n");
    let st = MemoryStore::open(&dir.join("memory.sqlite")).unwrap();
    assert_eq!(lane_tickets(&st, "A"), vec!["PROJ-1", "PROJ-2", "PROJ-3"]);
    assert_eq!(lane_tickets(&st, "A/2"), vec!["PROJ-1", "PROJ-2", "PROJ-3"]);
    assert!(lane_tickets(&st, "C").is_empty());
}

#[test]
fn each_event_sends_its_configured_transition() {
    let s = live();
    for (e, from, id, word) in
        [(Event::Launch, "To Do", "11", "launch"), (Event::Pr, "In Progress", "21", "pr"), (Event::Done, "In Review", "31", "done")]
    {
        let (lines, t, dir) = go(&s, e, vec![r(200, &state(from, "indeterminate")), transitions(), r(204, "")], word);
        assert_eq!(writes(&t).len(), 1, "{word}: {lines:?}");
        assert_eq!(sent_id(&t), id, "{word}");
        assert!(lines.len() == 1 && lines[0].starts_with("track sync PROJ-12 "), "{word}: {lines:?}");
        // The applied write is journaled under the lane with the ticket key.
        assert!(notes(&dir).iter().any(|h| h.title.contains("PROJ-12") && h.meta.contains("target: PROJ-12")), "{word}");
    }
}

#[test]
fn a_ticket_at_or_past_the_target_is_left_alone() {
    let s = live();
    // Already there, past it (a later configured status), and past it by category.
    for (e, status, cat, tag) in [
        (Event::Launch, "In Progress", "indeterminate", "idem-same"),
        (Event::Launch, "In Review", "indeterminate", "idem-later"),
        (Event::Pr, "Done", "done", "idem-done"),
        (Event::Launch, "Closed", "done", "idem-cat"),
        (Event::Done, "Done", "done", "idem-end"),
    ] {
        let (lines, t, dir) = go(&s, e, vec![r(200, &state(status, cat))], tag);
        assert!(lines.is_empty() && writes(&t).is_empty(), "{tag}: {lines:?}");
        assert!(notes(&dir).is_empty(), "{tag}: nothing to journal");
    }
    // Behind the target it does send.
    let (_, t, _) = go(&s, Event::Pr, vec![r(200, &state("To Do", "new")), transitions(), r(204, "")], "idem-behind");
    assert_eq!(writes(&t).len(), 1);
}

#[test]
fn the_allow_list_still_refuses_a_move() {
    let s = cfg(&format!(r#"{{"dry_run": false, {NAMES}}}"#), r#"{"jira": {"PROJ": ["comment"]}}"#);
    let (lines, t, dir) = go(&s, Event::Launch, vec![r(200, &state("To Do", "new"))], "allow");
    assert!(writes(&t).is_empty());
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("track sync PROJ-12 -> In Progress: not moved (") && lines[0].contains("not allowed"), "{}", lines[0]);
    assert!(notes(&dir).iter().any(|h| h.title == lines[0] && h.meta.contains("status: failed")));
    // No allow-list entry at all.
    let s = cfg(&format!(r#"{{"dry_run": false, {NAMES}}}"#), "{}");
    let (_, t, _) = go(&s, Event::Launch, vec![r(200, &state("To Do", "new"))], "allow-none");
    assert!(writes(&t).is_empty());
}

#[test]
fn dry_run_is_the_default_and_sends_nothing() {
    for sync in [format!("{{{NAMES}}}"), format!(r#"{{"dry_run": true, {NAMES}}}"#)] {
        let s = cfg(&sync, ALLOW);
        assert!(s.sync.as_ref().unwrap().dry_run);
        let (lines, t, dir) = go(&s, Event::Pr, vec![r(200, &state("In Progress", "indeterminate")), transitions()], "dry");
        assert!(writes(&t).is_empty(), "{:?}", t.seen.borrow());
        assert_eq!(lines, vec!["track sync PROJ-12 -> In Review: dry-run, nothing sent (pr)"]);
        let n = notes(&dir);
        assert!(
            n.len() == 1 && n[0].title == lines[0] && n[0].meta.contains("target: PROJ-12") && n[0].meta.contains("status: dry-run"),
            "{n:?}"
        );
    }
    assert!(!live().sync.unwrap().dry_run);
}

#[test]
fn no_sync_section_no_ticket_or_no_target_does_nothing() {
    let bare = Settings::from_config(Some(
        &json::parse(&format!(r#"{{"atlassian": {{"site": "{SITE}", "email_env": "E", "token_env": "T"}}}}"#)).unwrap(),
    ))
    .unwrap()
    .unwrap();
    assert!(bare.sync.is_none());
    let (lines, t, _) = go(&bare, Event::Launch, vec![], "off");
    assert!(lines.is_empty() && t.seen.borrow().is_empty());
    // An event with no configured target is skipped.
    let s = cfg(r#"{"dry_run": false, "done": "Done"}"#, ALLOW);
    let (lines, t, _) = go(&s, Event::Launch, vec![], "no-target");
    assert!(lines.is_empty() && t.seen.borrow().is_empty());
    // A lane without a ticket does nothing.
    let dir = tdir("no-ticket");
    put(&dir, LANE, "brief", "brief", "");
    let tr = Script::new(vec![]);
    let sleep = |_: Duration| {};
    let (db, store) = (dir.join("atlas.db"), dir.join("memory.sqlite"));
    let s = live();
    let ctx = Ctx { settings: Some(&s), db: &db, lean: None, store: &store, env: &env };
    let lines = apply(&ctx, &s, &Env { t: &tr, sleep: &sleep, now_s: 1, body: super::adf::BUILDER }, LANE, Event::Launch);
    assert!(lines.is_empty() && tr.seen.borrow().is_empty());
}

#[test]
fn a_failed_move_is_one_compact_line_and_blocks_nothing() {
    let s = live();
    let (lines, t, dir) =
        go(&s, Event::Launch, vec![r(200, &state("To Do", "new")), transitions(), r(400, r#"{"errorMessages":["bad"]}"#)], "fail");
    assert_eq!(writes(&t).len(), 1);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("track sync PROJ-12 -> In Progress: not moved (") && lines[0].len() < 260, "{}", lines[0]);
    // The lane's own entries are intact: the brief is still there beside the one note.
    let st = MemoryStore::open(&dir.join("memory.sqlite")).unwrap();
    let all = st.lane(LANE).unwrap();
    assert!(all.iter().any(|h| h.sub == "brief") && notes(&dir).len() == 1);
}

#[test]
fn only_an_explicit_merge_record_is_done() {
    let merged =
        ["pr:atlas-dev#474 merged", "pr: #474 merged as 0b4d1260", "PR:atlas#9 Merged.", "merged #430 (0b4d1260)", "merged pr:atlas#9"];
    for t in merged {
        assert_eq!(event_of("commit", t, ""), Some(Event::Done), "{t}");
    }
    for t in ["merge main into track-sync", "merge of main 532da052", "mergeable", "Merged main into the branch", "merged"] {
        assert_eq!(event_of("commit", t, ""), None, "{t}");
    }
    // A PR line that is not merged is a pull request, mergeable or not.
    assert_eq!(event_of("commit", "pr:atlas#9 head:abc1234 mergeable", ""), Some(Event::Pr));
    assert_eq!(event_of("commit", "merge main into x", "pr: 9\n"), Some(Event::Pr));
}

#[test]
fn a_ticket_line_counts_only_in_the_header() {
    let fenced = "Kind: builder\nLane: X\n\nThe header takes a line like:\n\n```text\nKind: builder\nTicket: PROJ-1\n```\n";
    assert!(crate::lanes::declared(fenced).tickets.is_empty());
    let quoted = "Kind: builder\nLane: X\n\n> Ticket: PROJ-2\n";
    assert!(crate::lanes::declared(quoted).tickets.is_empty());
    let prose = "Kind: builder\nLane: X\n\nTicket: PROJ-3 (was PROJ-4) is the one.\n";
    assert!(crate::lanes::declared(prose).tickets.is_empty());
    let fence_first = "```\nTicket: PROJ-5\n```\nKind: builder\n";
    assert!(crate::lanes::declared(fence_first).tickets.is_empty());
    assert_eq!(crate::lanes::declared("Kind: builder\nLane: X\nTicket: PROJ-6\n\nDo it.").tickets, vec!["PROJ-6"]);
}

#[test]
fn a_queued_event_is_sent_and_journaled_by_the_drain() {
    let s = live();
    let dir = tdir("drain");
    put(&dir, LANE, "brief", "brief", "ticket: PROJ-12\n");
    let store = dir.join("memory.sqlite");
    let p = super::sync::Pending { lane: LANE.into(), event: Event::Pr, queue_key: None, tickets: Vec::new() };
    assert!(super::sync::enqueue(&store, &s, &p).unwrap());
    assert!(super::sync::has_pending(&store));
    // No target for the event: nothing is queued.
    let off = cfg(r#"{"dry_run": false, "done": "Done"}"#, ALLOW);
    assert!(!super::sync::enqueue(&store, &off, &p).unwrap());
    let t = Script::new(vec![r(200, &state("In Progress", "indeterminate")), transitions(), r(204, "")]);
    let sleep = |_: Duration| {};
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(&s), db: &db, lean: None, store: &store, env: &env };
    let lines = super::sync::drain(&ctx, &s, &Env { t: &t, sleep: &sleep, now_s: 1, body: super::adf::BUILDER });
    assert_eq!(writes(&t).len(), 1, "{lines:?}");
    assert_eq!(sent_id(&t), "21");
    assert!(notes(&dir).iter().any(|h| h.meta.contains("target: PROJ-12")), "the move is journaled under the lane");
    // Sent once: the spool is empty and a second drain sends nothing.
    assert!(!super::sync::has_pending(&store));
    let t2 = Script::new(vec![]);
    assert!(super::sync::drain(&ctx, &s, &Env { t: &t2, sleep: &sleep, now_s: 1, body: super::adf::BUILDER }).is_empty());
    assert!(t2.seen.borrow().is_empty());
    // A file its writer has not finished (empty) is left for the next pass.
    let d = super::sync::spool_dir(&store);
    std::fs::remove_dir_all(&d).unwrap();
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("00000000000000000001-1-0.ev"), "").unwrap();
    let t3 = Script::new(vec![]);
    assert!(super::sync::drain(&ctx, &s, &Env { t: &t3, sleep: &sleep, now_s: 1, body: super::adf::BUILDER }).is_empty());
    assert!(super::sync::has_pending(&store) && t3.seen.borrow().is_empty());
}

#[test]
fn queue_done_moves_only_the_tickets_linked_to_its_key() {
    let dir = tdir("qdone");
    put(&dir, "A", "brief", "lane brief", "ticket: PROJ-1\n");
    let linked = put(&dir, "A", "queued", "item one", "ticket: PROJ-2\n");
    let bare = put(&dir, "A", "queued", "item two", "");
    put_body(&dir, "A/2", "launch", "launch", "ticket: PROJ-4\n", &format!("Kind: builder\nLane: A/2\nQueue: {linked}\n\nDo it."));
    put(&dir, "B", "brief", "other lane", "ticket: PROJ-9\n");
    let st = MemoryStore::open(&dir.join("memory.sqlite")).unwrap();
    // Linked: the item's own ticket and its launch's, not the lane brief's or another lane's.
    assert_eq!(super::sync::queue_tickets(&st, &linked), vec!["PROJ-2", "PROJ-4"]);
    // Nothing linked: KEY's own lane only, not its sub-lanes.
    assert_eq!(super::sync::queue_tickets(&st, &bare), vec!["PROJ-1"]);
    // `queue: KEY done` written under another lane is KEY's event, not the writer's lane's.
    let p = super::sync::pending_of("B", "note", &format!("queue: {linked} done"), "").unwrap();
    assert_eq!((p.lane.as_str(), p.event, p.queue_key.as_deref()), ("A", Event::Done, Some(linked.as_str())));
    assert_eq!(super::sync::resolve(&st, &p), vec!["PROJ-2", "PROJ-4"]);
    // A queued item's Ticket: header line is kept as its meta; a pr commit is the lane's.
    assert_eq!(with_tickets(String::new(), "queued", "Kind: builder\nLane: A\nTicket: PROJ-7\n"), "ticket: PROJ-7\n");
    let p = super::sync::pending_of("A", "commit", "pr:atlas#9 head:abc1234", "").unwrap();
    assert_eq!((p.event, p.queue_key), (Event::Pr, None));
}

#[test]
fn the_sync_section_is_checked() {
    for bad in [r#"{"dry_run": "no"}"#, r#"{"in_progress": ""}"#, r#"{"nope": 1}"#] {
        let text = format!(r#"{{"atlassian": {{"site": "{SITE}", "email_env": "E", "token_env": "T", "sync": {bad}}}}}"#);
        let e = Settings::from_config(Some(&json::parse(&text).unwrap())).unwrap_err();
        assert!(e.contains("sync"), "{bad}: {e}");
    }
}

/// Runs the server's sender loop over a simulated minute; each spawn is one
/// `drain` pass (the real sender's work). Returns the spawn count.
fn spawns_in_a_minute(dir: &Path, s: &Settings) -> u32 {
    let store = dir.join("memory.sqlite");
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(s), db: &db, lean: None, store: &store, env: &env };
    let count = std::cell::Cell::new(0u32);
    let clock = std::cell::Cell::new(Duration::ZERO);
    let spawn = || {
        count.set(count.get() + 1);
        // Without a backoff the loop would spin: cut it off at a generous cap.
        if count.get() > 500 {
            return false;
        }
        let t = Script::new(vec![]);
        let sleep = |_: Duration| {};
        super::sync::drain(&ctx, s, &Env { t: &t, sleep: &sleep, now_s: 1, body: super::adf::BUILDER });
        true
    };
    let sleep = |d: Duration| {
        clock.set(clock.get() + d);
        clock.get() <= Duration::from_secs(60)
    };
    super::sync::sender_loop(&super::sync::spool_dir(&store), &spawn, &sleep);
    count.get()
}

fn sync_notes(dir: &Path, lane: &str) -> Vec<crate::memory::Head> {
    MemoryStore::open(&dir.join("memory.sqlite")).unwrap().lane(lane).unwrap().into_iter().filter(|h| h.sub == "note").collect()
}

#[test]
fn an_unreadable_event_does_not_make_a_spawn_storm() {
    let s = live();
    let dir = tdir("storm-bad");
    let spool = super::sync::spool_dir(&dir.join("memory.sqlite"));
    std::fs::create_dir_all(&spool).unwrap();
    // Half-written: not yet old, so it stays for its writer.
    std::fs::write(spool.join("00000000000000000001-1-0.ev"), "garbage").unwrap();
    let n = spawns_in_a_minute(&dir, &s);
    assert!((1..=8).contains(&n), "spawns in a simulated minute: {n}");
}

#[test]
fn an_event_that_cannot_be_renamed_is_bounded_and_reported_once() {
    let s = live();
    let dir = tdir("storm-rename");
    put(&dir, LANE, "brief", "brief", "ticket: PROJ-12\n");
    let store = dir.join("memory.sqlite");
    let p = super::sync::Pending { lane: LANE.into(), event: Event::Pr, queue_key: None, tickets: Vec::new() };
    assert!(super::sync::enqueue(&store, &s, &p).unwrap());
    let spool = super::sync::spool_dir(&store);
    let ev = std::fs::read_dir(&spool).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "ev")).unwrap();
    // A folder where the claim would go: the rename fails on every system.
    std::fs::create_dir(ev.with_extension("claimed")).unwrap();
    let n = spawns_in_a_minute(&dir, &s);
    assert!((1..=8).contains(&n), "spawns in a simulated minute: {n}");
    assert!(ev.exists(), "left in place");
    assert_eq!(sync_notes(&dir, LANE).len(), 1, "reported once, under the event's own lane");
    assert!(sync_notes(&dir, "TRACK-SYNC").is_empty(), "the fixed lane is only for unparseable files");
}

/// One `drain` pass with an empty transport.
fn one_drain(dir: &Path, s: &Settings) {
    let store = dir.join("memory.sqlite");
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(s), db: &db, lean: None, store: &store, env: &env };
    let t = Script::new(vec![]);
    let sleep = |_: Duration| {};
    super::sync::drain(&ctx, s, &Env { t: &t, sleep: &sleep, now_s: 1, body: super::adf::BUILDER });
}

#[test]
fn the_stuck_marker_goes_when_the_claim_succeeds() {
    let s = live();
    let dir = tdir("stuck-claim");
    put(&dir, LANE, "brief", "brief", "ticket: PROJ-12\n");
    let store = dir.join("memory.sqlite");
    let p = super::sync::Pending { lane: LANE.into(), event: Event::Pr, queue_key: None, tickets: Vec::new() };
    assert!(super::sync::enqueue(&store, &s, &p).unwrap());
    let spool = super::sync::spool_dir(&store);
    let ev = std::fs::read_dir(&spool).unwrap().flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "ev")).unwrap();
    let block = ev.with_extension("claimed");
    std::fs::create_dir(&block).unwrap();
    one_drain(&dir, &s);
    assert!(ev.with_extension("stuck").exists(), "marked while stuck");
    std::fs::remove_dir(&block).unwrap();
    one_drain(&dir, &s);
    assert!(!ev.exists() && !ev.with_extension("stuck").exists(), "marker cleared with the file");
}

#[test]
fn a_lost_claim_race_reports_nothing() {
    let s = live();
    let dir = tdir("lost-race");
    let store = dir.join("memory.sqlite");
    let db = dir.join("atlas.db");
    let ctx = Ctx { settings: Some(&s), db: &db, lean: None, store: &store, env: &env };
    let spool = super::sync::spool_dir(&store);
    std::fs::create_dir_all(&spool).unwrap();
    // The file is gone: another sender claimed it (or moved it aside).
    let ev = spool.join("00000000000000000005-1-0.ev");
    super::sync::report_once(&ctx, LANE, &ev, "cannot be claimed (renamed); skipped until it can");
    assert!(!ev.with_extension("stuck").exists(), "no marker for a vanished file");
    assert!(sync_notes(&dir, LANE).is_empty(), "no false stuck note");
    super::sync::set_aside(&ctx, &ev);
    assert!(!ev.with_extension("stuck").exists(), "no orphan marker after a lost set-aside");
    assert!(sync_notes(&dir, "TRACK-SYNC").is_empty());
}

#[test]
fn the_stuck_marker_goes_when_the_file_is_set_aside() {
    let s = live();
    let dir = tdir("stuck-aside");
    let store = dir.join("memory.sqlite");
    let spool = super::sync::spool_dir(&store);
    std::fs::create_dir_all(&spool).unwrap();
    let ev = spool.join("00000000000000000003-1-0.ev");
    std::fs::write(&ev, "").unwrap();
    let f = std::fs::File::options().write(true).open(&ev).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(120)).unwrap();
    drop(f);
    // A file named `bad` blocks the folder: the move fails and is reported once.
    std::fs::write(spool.join("bad"), "x").unwrap();
    one_drain(&dir, &s);
    assert!(ev.with_extension("stuck").exists(), "marked while stuck");
    assert_eq!(sync_notes(&dir, "TRACK-SYNC").len(), 1);
    std::fs::remove_file(spool.join("bad")).unwrap();
    one_drain(&dir, &s);
    assert!(!ev.exists() && spool.join("bad").join("00000000000000000003-1-0.ev").exists());
    assert!(!ev.with_extension("stuck").exists(), "marker cleared with the file");
}

#[test]
fn an_old_unparseable_event_is_moved_aside_and_journaled_once() {
    let s = live();
    let dir = tdir("storm-aside");
    let store = dir.join("memory.sqlite");
    let spool = super::sync::spool_dir(&store);
    std::fs::create_dir_all(&spool).unwrap();
    let ev = spool.join("00000000000000000002-1-0.ev");
    std::fs::write(&ev, "").unwrap();
    let f = std::fs::File::options().write(true).open(&ev).unwrap();
    f.set_modified(std::time::SystemTime::now() - Duration::from_secs(120)).unwrap();
    drop(f);
    let n = spawns_in_a_minute(&dir, &s);
    assert!(n <= 3, "spawns: {n}");
    assert!(!ev.exists() && spool.join("bad").join("00000000000000000002-1-0.ev").exists(), "moved aside, not deleted");
    let notes = sync_notes(&dir, "TRACK-SYNC");
    assert_eq!(notes.len(), 1);
    assert!(notes[0].title.contains("00000000000000000002-1-0.ev"), "named: {}", notes[0].title);
}
