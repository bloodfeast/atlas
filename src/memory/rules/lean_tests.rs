//! The lane path of `live_recall` reads full heads only for the rows it keeps,
//! and answers as the window path did: an oracle copy of that path, run over
//! a fixture whose window a few hundred rows can exceed. All text invented.

use super::*;
use crate::memory::{Draft, MemoryStore, FULL_HEADS_READ};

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

fn terms(q: &str) -> Vec<String> {
    q.split_whitespace().map(str::to_string).collect()
}

/// The fb99932e lane path: every window row read in full, then the cut.
#[allow(clippy::too_many_arguments)]
fn oracle(
    store: &MemoryStore,
    terms: &[String],
    kind: Option<&str>,
    scope: Option<&str>,
    need: usize,
    lane: Option<&str>,
    cap: usize,
    window: usize,
) -> (Vec<LiveHit>, bool) {
    let mut rows = store.search_with(terms, kind, scope, if lane.is_some() { window } else { cap + 1 }, Mode::Live).unwrap();
    let mut past;
    match lane {
        None => {
            past = rows.len() > cap;
            rows.truncate(cap);
        }
        Some(l) => {
            past = rows.len() >= window;
            let (mut top, mut near) = (0, [0usize; 2]);
            let before = rows.len();
            rows.retain(|(h, _, _)| {
                let tier = usize::from(lane_tier(h, l));
                top += 1;
                if tier < 2 {
                    near[tier] += 1;
                }
                top <= cap || (tier < 2 && near[tier] <= cap)
            });
            past |= rows.len() < before;
        }
    }
    let mut hits = live_hits(store, rows, terms, kind, scope, need, lane).unwrap();
    if lane.is_some() {
        let before = hits.len();
        let mut kept = 0;
        hits.retain(|x| {
            kept += usize::from(!x.sure);
            x.sure || kept <= cap
        });
        past |= hits.len() < before;
    }
    (hits, past)
}

/// 160 journal rows over lanes A, A/1, B, C and a few of A/2, ranked unevenly, plus two
/// superseded pairs (one successor live, one retired).
fn fixture(tag: &str) -> (MemoryStore, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("atlas-lean-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = MemoryStore::open(&dir.join("m.sqlite")).unwrap();
    let lanes = ["A", "A", "A/1", "B", "C"];
    let mut w = s.writer().unwrap();
    for i in 0..160usize {
        let body = format!("gamma queue drains {}{}", "gamma ".repeat(i % 7), "pad ".repeat(i / 3 + if i % 5 < 3 { 30 } else { 0 }));
        w.create(
            &format!("journal:X:{i:04}"),
            "journal",
            "decision",
            if i == 0 { "A/2" } else { lanes[i % 5] },
            &draft(&format!("row {i}"), &body),
            None,
        )
        .unwrap();
    }
    w.create("journal:S:0001", "journal", "decision", "A/2", &draft("old one", "gamma gamma queue drains old"), None).unwrap();
    w.create("journal:S:0003", "journal", "decision", "A/2", &draft("old three", "gamma queue drains old again"), None).unwrap();
    w.commit().unwrap();
    let mut w = s.writer().unwrap();
    w.supersede(&["journal:S:0001".to_string()], "journal:S:0002", "journal", "decision", "A", &draft("new one", "no shared words"), None)
        .unwrap();
    w.supersede(
        &["journal:S:0003".to_string()],
        "journal:S:0004",
        "journal",
        "decision",
        "A",
        &draft("new three", "no shared words"),
        None,
    )
    .unwrap();
    w.commit().unwrap();
    let mut w = s.writer().unwrap();
    w.retire("journal:S:0004", "fixture").unwrap();
    w.commit().unwrap();
    (s, dir)
}

fn view(h: &[LiveHit], past: bool) -> String {
    let mut o = format!("past={past}\n");
    for x in h {
        o +=
            &format!("{} {:?} {} {:?} sure={} first={} {}\n", x.head.key, x.head, x.score.to_bits(), x.tags, x.sure, x.first, x.head.scope);
    }
    o
}

#[test]
fn the_lean_lane_path_equals_the_window_path() {
    let (s, dir) = fixture("eq");
    let q = terms("gamma queue drains");
    let window = 60;
    let mut cases = 0;
    for lane in [None, Some("A"), Some("A/2"), Some("B"), Some("Z")] {
        for (kind, scope) in [(None, None), (Some("journal"), None), (None, Some("B")), (Some("nothing"), None)] {
            for cap in [0, 3, 8, 100] {
                for need in [1, 2] {
                    let want = oracle(&s, &q, kind, scope, need, lane, cap, window);
                    let got = live_recall_in(&s, &q, kind, scope, need, lane, cap, window).unwrap();
                    assert_eq!(
                        view(&got.0, got.1),
                        view(&want.0, want.1),
                        "lane {lane:?} kind {kind:?} scope {scope:?} cap {cap} need {need}"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert_eq!(cases, 160);
    // The fixture exercises the cut: tier 1 rows exist for A/2, and the window drops rows.
    let (_, past) = live_recall_in(&s, &q, None, None, 1, Some("A/2"), 3, window).unwrap();
    assert!(past);
    let walked = s.ranked_rows(&q, None, None, window, Mode::Live, true).unwrap();
    let tiers: Vec<u8> = walked.iter().map(|(h, _)| lane_tier(h, "A/2")).collect();
    assert!(tiers.contains(&0) && tiers.contains(&1) && tiers.contains(&2), "{tiers:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_lane_path_reads_full_heads_only_for_the_rows_it_keeps() {
    let (s, dir) = fixture("count");
    let q = terms("gamma queue drains");
    let (window, cap) = (150, 3);
    let walked = s.ranked_rows(&q, None, None, window, Mode::Live, true).unwrap().len();
    assert_eq!(walked, window, "the window spans more rows than the cut keeps");
    let before = FULL_HEADS_READ.with(std::cell::Cell::get);
    let (hits, _) = live_recall_in(&s, &q, None, None, 1, Some("A/2"), cap, window).unwrap();
    let read = FULL_HEADS_READ.with(std::cell::Cell::get) - before;
    assert!(read <= 3 * cap, "read {read} full heads for a window of {walked}");
    assert!(hits.len() >= cap);
    let _ = std::fs::remove_dir_all(dir);
}
