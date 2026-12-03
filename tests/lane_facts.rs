//! The lane fact store (journal:ATLAS-V03:0528): a topic's record holds the
//! newest entry's answer and the ref it replaced, its versions the history,
//! and the launch's key list names the topics. All lanes and text here are
//! invented.

use atlas::memory::facts;
use atlas::memory::{Draft, MemoryStore};

const LANE: &str = "WIDGET-CACHE";

fn draft(title: &str, body: &str) -> Draft {
    Draft {
        title: title.into(),
        body: body.into(),
        reason: "testing facts".into(),
        author: "test".into(),
        client: "test".into(),
        ..Draft::default()
    }
}

fn entry(store: &mut MemoryStore, n: u32, title: &str, body: &str, topic: Option<&str>) -> String {
    let key = format!("journal:{LANE}:{n:04}");
    let mut w = store.writer().unwrap();
    w.create(&key, "journal", "decision", LANE, &draft(title, body), None).unwrap();
    if let Some(t) = topic {
        let h = w.head(&key).unwrap();
        facts::set(&mut w, LANE, t, &h, "test").unwrap();
    }
    w.commit().unwrap();
    key
}

fn reference(store: &MemoryStore, key: &str) -> String {
    facts::reference(&store.head(key).unwrap().unwrap())
}

#[test]
fn a_later_entry_on_the_topic_replaces_the_answer_and_keeps_the_history() {
    let mut s = MemoryStore::in_memory().unwrap();
    let old = entry(&mut s, 1, "Cache bound", "Owner: \"bound the widget cache at 64 entries\", no growth.", Some("cache-bound"));
    let new = entry(&mut s, 2, "Cache bound raised", "Owner: \"raise the bound to 128 entries\" (replaces 0001).", Some("cache-bound"));
    entry(&mut s, 3, "Unrelated note", "Nothing here.", None);
    let k = facts::key(LANE, "cache-bound");
    let h = s.head(&k).unwrap().unwrap();
    assert_eq!(h.kind, facts::KIND);
    assert_eq!(h.scope, LANE);
    assert!(h.body.starts_with("\"raise the bound to 128 entries\"\n"), "{}", h.body);
    assert_eq!(facts::ref_of(&h.body), Some(reference(&s, &new).as_str()));
    assert!(h.body.contains(&format!("replaces: {}", reference(&s, &old))), "{}", h.body);
    let versions = s.history(&k).unwrap();
    assert_eq!(versions.len(), 2);
    assert!(versions[0].body.contains(&reference(&s, &old)));
    assert_eq!(facts::topics(&s, LANE).unwrap(), vec!["cache-bound".to_string()]);
}

#[test]
fn the_same_entry_written_twice_changes_nothing() {
    let mut s = MemoryStore::in_memory().unwrap();
    let key = entry(&mut s, 1, "Cache bound", "Owner: \"bound it at 64\".", Some("cache-bound"));
    let mut w = s.writer().unwrap();
    let h = w.head(&key).unwrap();
    facts::set(&mut w, LANE, "cache-bound", &h, "test").unwrap();
    w.commit().unwrap();
    assert_eq!(s.history(&facts::key(LANE, "cache-bound")).unwrap().len(), 1);
}

#[test]
fn topics_are_normalised_and_meta_names_one() {
    assert_eq!(facts::topic("  Q-S table / #533 print switch!! ").as_deref(), Some("q-s-table-/-#533-print-switch"));
    assert_eq!(facts::topic("--").as_deref(), None);
    assert_eq!(facts::topic_of_meta("role: builder\nfact: Hub Backoff\n").as_deref(), Some("hub-backoff"));
    assert_eq!(facts::topic_of_meta("role: builder\n"), None);
}

#[test]
fn the_key_list_names_topics_within_its_room_and_counts_the_rest() {
    let mut s = MemoryStore::in_memory().unwrap();
    assert_eq!(facts::key_list(&s, LANE, 200).unwrap(), None);
    entry(&mut s, 1, "A", "\"alpha one\"", Some("alpha"));
    entry(&mut s, 2, "B", "\"beta two\"", Some("beta"));
    entry(&mut s, 3, "C", "\"gamma three\"", Some("gamma"));
    let all = facts::key_list(&s, LANE, 200).unwrap().unwrap();
    assert_eq!(all, format!("facts (recall key=fact:{LANE}/TOPIC): alpha, beta, gamma\n"));
    let cut = facts::key_list(&s, LANE, 50).unwrap().unwrap();
    assert!(cut.contains(": alpha;") && !cut.contains("beta") && cut.contains("; +2 more: "), "{cut}");
}
