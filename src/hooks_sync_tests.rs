//! #474: an agent launch with a `Ticket:` line and a sync configured never
//! calls the tracker transport on the hook path; the ticket is kept on the
//! launch entry for the sender.

use super::*;

#[test]
fn a_launch_never_calls_the_tracker_transport() {
    let dir = std::env::temp_dir().join(format!("atlas-hook-sync-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let vault = dir.join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    let db = dir.join("vaults.sqlite");
    drop(crate::store::Store::open(&db, crate::paths::Vaults::new(&[("v".into(), vault)]).unwrap()).unwrap());
    let mut s = Settings::from_config(None, &db).unwrap();
    s.snapshot_secs = 0;
    s.trackers = Some(crate::trackers::sync::fixture_settings());
    let mut h = Hooks::open(s).unwrap();
    crate::trackers::sync::TEST_TRANSPORT.with(|c| *c.borrow_mut() = Some(std::rc::Rc::new(crate::trackers::sync::Panics)));
    let l = LaunchEntry {
        agent: "a1",
        agent_type: "builder",
        model: "opus",
        description: "d",
        brief: "Kind: builder\nLane: SYNC-L\nTicket: PROJ-12\n\nDo it.",
        session: "S",
        transcript: "",
    };
    let key = h.file_launch(&l, None).unwrap();
    crate::trackers::sync::TEST_TRANSPORT.with(|c| *c.borrow_mut() = None);
    let head = h.store.head(&key).unwrap().unwrap();
    assert!(head.meta.contains("ticket: PROJ-12"), "{}", head.meta);
    // The launch is queued for the sender instead.
    assert!(crate::trackers::sync::has_pending(&h.settings.store));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}
