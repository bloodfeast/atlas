//! #349: the lane names a SubagentStart reads twice (its brief's lane, then
//! the lanes its brief names) come from one lane status read per store
//! stamp, and any write to the store reads them again.

use super::*;

fn hooks(name: &str) -> (PathBuf, Hooks) {
    let dir = std::env::temp_dir().join(format!("atlas-hook-lanecache-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let vault = dir.join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    let db = dir.join("vaults.sqlite");
    drop(crate::store::Store::open(&db, crate::paths::Vaults::new(&[("v".into(), vault)]).unwrap()).unwrap());
    let mut s = Settings::from_config(None, &db).unwrap();
    s.snapshot_secs = 0;
    (dir, Hooks::open(s).unwrap())
}

fn journal(store: &mut MemoryStore, lane: &str) {
    let mut w = store.writer().unwrap();
    let key = w.next_key(&format!("journal:{lane}:"), 4).unwrap();
    let d = crate::memory::Draft {
        title: "t".into(),
        body: "b".into(),
        reason: "r".into(),
        author: "t".into(),
        client: "t".into(),
        ..Default::default()
    };
    w.create(&key, "journal", "decision", lane, &d, None).unwrap();
    w.commit().unwrap();
}

fn status_order(h: &Hooks) -> Vec<String> {
    h.store.lanes().unwrap().into_iter().map(|l| l.lane).filter(|l| !l.starts_with("session:")).collect()
}

#[test]
fn lane_names_are_read_once_per_store_stamp() {
    let (dir, mut h) = hooks("stamp");
    journal(&mut h.store, "LANE-A");
    journal(&mut h.store, "session:x");
    assert_eq!(h.lane_names().unwrap(), vec!["LANE-A".to_string()]);
    // The store is unchanged: the names read last answer, with no new read
    // (a name planted in them is still there).
    h.lane_names.lock().unwrap().as_mut().unwrap().1.push("PLANTED".into());
    assert_eq!(h.lane_names().unwrap(), vec!["LANE-A".to_string(), "PLANTED".to_string()]);
    assert_eq!(h.known_lanes(), vec!["LANE-A".to_string(), "PLANTED".to_string()]);
    // This connection's own write reads them again.
    journal(&mut h.store, "LANE-B");
    let names = h.lane_names().unwrap();
    assert!(names.contains(&"LANE-B".to_string()) && !names.contains(&"PLANTED".to_string()), "{names:?}");
    assert_eq!(names, status_order(&h));
    // So does another connection's commit.
    h.lane_names.lock().unwrap().as_mut().unwrap().1.push("PLANTED".into());
    {
        let mut other = MemoryStore::open(h.store.path()).unwrap();
        journal(&mut other, "LANE-C");
    }
    let names = h.lane_names().unwrap();
    assert!(names.contains(&"LANE-C".to_string()) && !names.contains(&"PLANTED".to_string()), "{names:?}");
    assert_eq!(names, status_order(&h));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}
