//! The default recall's hits (journal:ATLAS-V03:0594): a superseded hit is
//! answered by its successor with the title it replaces, and an asking lane's
//! records come first, past the rows a plain search keeps. All text invented.

mod common;

use atlas::memory::rules::{self, in_lane};
use atlas::memory::{Draft, MemoryStore};

fn draft(title: &str, body: &str) -> Draft {
    Draft {
        title: title.into(),
        meta: String::new(),
        body: body.into(),
        reason: "fixture".into(),
        author: "test".into(),
        client: "claude-code".into(),
        provenance: None,
        time: Some("2026-11-10T14:00:00.000Z".into()),
    }
}

fn add(s: &mut MemoryStore, key: &str, lane: &str, title: &str, body: &str) {
    let mut w = s.writer().unwrap();
    w.create(key, "journal", "decision", lane, &draft(title, body), None).unwrap();
    w.commit().unwrap();
}

fn terms(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_string).collect()
}

#[test]
fn a_superseded_hit_is_answered_by_its_successor_with_the_replaced_title() {
    let t = common::Temp::new("lh-default-tag");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    add(&mut s, "journal:L:0001", "L", "Widget cache bound\nat 64", "the widget cache is bounded at sixty four entries");
    let new = draft("Cache grows", "nothing here repeats the old words");
    let mut w = s.writer().unwrap();
    w.supersede(&["journal:L:0001".to_string()], "journal:L:0002", "journal", "decision", "L", &new, None).unwrap();
    w.commit().unwrap();
    let (hits, _) = rules::live_recall(&s, &terms("widget cache bounded"), None, None, 1, None, 5).unwrap();
    let keys: Vec<&str> = hits.iter().map(|h| h.head.key.as_str()).collect();
    assert_eq!(keys, vec!["journal:L:0002"], "{hits:?}");
    // The title on one line, in quotes, after the key.
    assert_eq!(hits[0].tags, vec!["replaces journal:L:0001: \"Widget cache bound at 64\"".to_string()]);
}

#[test]
fn a_lane_ranks_first_past_the_rows_a_plain_search_keeps() {
    let t = common::Temp::new("lh-default-lane");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    // 60 better-ranked rows of other lanes (more than 48), one weak row of L.
    for i in 0..60 {
        add(
            &mut s,
            &format!("journal:O:{i:04}"),
            "O",
            &format!("other {i}"),
            &format!("gamma queue drains gamma queue drains oldest first {i}"),
        );
    }
    add(&mut s, "journal:L:0001", "L", "ours", "the gamma ring is ours");
    let q = terms("gamma queue drains");
    let (plain, _) = rules::live_recall(&s, &q, None, None, 1, None, 5).unwrap();
    assert!(plain.iter().all(|h| h.head.scope == "O"), "the lane row is not among the plain top 5: {plain:?}");
    let (laned, past) = rules::live_recall(&s, &q, None, None, 1, Some("L"), 5).unwrap();
    assert_eq!(laned[0].head.key, "journal:L:0001", "{laned:?}");
    assert_eq!(laned.len(), 5);
    assert!(past, "the cut dropped rows");
    // The rest keep their rank order.
    assert!(laned[1..].iter().all(|h| h.head.scope == "O"));
}

#[test]
fn with_no_lane_the_answer_is_the_ranked_rows_as_before() {
    let t = common::Temp::new("lh-default-nolane");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    for i in 0..9 {
        add(
            &mut s,
            &format!("journal:A:{i:04}"),
            if i % 2 == 0 { "A" } else { "B" },
            "row",
            &format!("gamma queue drains {}", "gamma ".repeat(i)),
        );
    }
    let q = terms("gamma queue drains");
    let mut rows = s.search_with(&q, None, None, 6, rules::Mode::Live).unwrap();
    let past = rows.len() > 5;
    rows.truncate(5);
    let want: Vec<String> = rows.iter().map(|r| r.0.key.clone()).collect();
    let (hits, got_past) = rules::live_recall(&s, &q, None, None, 1, None, 5).unwrap();
    assert_eq!(hits.iter().map(|h| h.head.key.clone()).collect::<Vec<_>>(), want);
    assert_eq!(got_past, past);
}

#[test]
fn a_sub_lane_is_in_its_lane_and_a_longer_name_is_not() {
    let t = common::Temp::new("lh-default-in");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    add(&mut s, "journal:L:0001", "L", "a", "x");
    add(&mut s, "journal:L/2:0001", "L/2", "b", "x");
    add(&mut s, "journal:LX:0001", "LX", "c", "x");
    let h = |k: &str| s.head(k).unwrap().unwrap();
    assert!(in_lane(&h("journal:L:0001"), "L") && in_lane(&h("journal:L/2:0001"), "L"));
    assert!(!in_lane(&h("journal:LX:0001"), "L") && !in_lane(&h("journal:L:0001"), "L/2"));
}

#[test]
fn a_lane_with_more_rows_than_the_cap_fills_the_answer_in_rank_order() {
    let t = common::Temp::new("lh-default-many");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    for i in 0..30 {
        let (lane, n) = if i % 3 == 0 { ("L", "mine") } else { ("O", "other") };
        add(&mut s, &format!("journal:{lane}:{i:04}"), lane, n, &format!("delta ring spins {} {i}", "delta ".repeat(i % 7)));
    }
    let q = terms("delta ring spins");
    let all = s.search_with(&q, None, None, 3000, rules::Mode::Live).unwrap();
    let want: Vec<String> = all.iter().filter(|r| r.0.scope == "L").take(4).map(|r| r.0.key.clone()).collect();
    let (hits, past) = rules::live_recall(&s, &q, None, None, 1, Some("L"), 4).unwrap();
    assert_eq!(hits.iter().map(|h| h.head.key.clone()).collect::<Vec<_>>(), want);
    assert!(past);
}

#[test]
fn a_sub_lane_agent_gets_its_own_rows_then_its_parent_lanes_then_the_rest() {
    let t = common::Temp::new("lh-default-sub");
    let mut s = MemoryStore::open(&t.path().join("m.sqlite")).unwrap();
    // The best-ranked rows are the other lane's; the parent's and the sub-lane's rank lower.
    for i in 0..6 {
        add(&mut s, &format!("journal:O:{i:04}"), "O", "other", &format!("zeta mill grinds {i}"));
    }
    add(&mut s, "journal:L:0001", "L", "parent", &format!("zeta mill grinds {}", "filler ".repeat(40)));
    add(&mut s, "journal:L/2:0001", "L/2", "mine", &format!("zeta mill grinds {}", "filler ".repeat(40)));
    add(&mut s, "journal:L/3:0001", "L/3", "sibling", &format!("zeta mill grinds {}", "filler ".repeat(40)));
    let q = terms("zeta mill grinds");
    let (hits, _) = rules::live_recall(&s, &q, None, None, 1, Some("L/2"), 8).unwrap();
    let keys: Vec<&str> = hits.iter().map(|h| h.head.key.as_str()).collect();
    assert_eq!(keys[0], "journal:L/2:0001", "{keys:?}");
    let near: Vec<&&str> = keys.iter().filter(|k| k.starts_with("journal:L")).collect();
    assert_eq!(
        keys[1..3].iter().filter(|k| k.starts_with("journal:L")).count(),
        2,
        "parent and sibling before the rest: {keys:?} {near:?}"
    );
    assert!(keys[3..].iter().all(|k| k.starts_with("journal:O")), "{keys:?}");
}
