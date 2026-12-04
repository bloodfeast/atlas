//! #474: a journal write with a project tracking sync configured never calls
//! the tracker transport; the event is queued and sent off the tool call.

use super::tests::served;
use super::*;

fn call(s: &mut Server, name: &str, args: Value) -> (String, bool) {
    let params = json!({"name": name, "arguments": args});
    let r = handle(s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})).unwrap();
    let r = &r["result"];
    (r["content"][0]["text"].as_str().unwrap_or_default().to_string(), r["isError"] == Value::Bool(true))
}

#[test]
fn a_journal_write_never_calls_the_tracker_transport() {
    let (dir, mut s, mut settings) = served("sync-journal");
    settings.trackers = Some(crate::trackers::sync::fixture_settings());
    let store = settings.store.clone();
    s.set_memory(settings);
    crate::trackers::sync::TEST_TRANSPORT.with(|c| *c.borrow_mut() = Some(std::rc::Rc::new(crate::trackers::sync::Panics)));
    for (entry, text) in [
        ("brief", "Kind: builder\nLane: SYNC-L\nTicket: PROJ-12\n\nDo it."),
        ("commit", "pr:atlas#9 head:abc1234"),
        ("commit", "pr:atlas#9 merged"),
        ("note", "queue: journal:SYNC-L:0001 done"),
    ] {
        let (t, err) = call(&mut s, "journal", json!({"lane": "SYNC-L", "entry": entry, "text": text}));
        assert!(!err, "{entry}: {t}");
        assert!(!t.contains("track sync"), "{entry}: nothing is sent while the tool call waits: {t}");
    }
    crate::trackers::sync::TEST_TRANSPORT.with(|c| *c.borrow_mut() = None);
    // Each event is queued for the sender instead.
    let spool = std::fs::read_dir(crate::trackers::sync::spool_dir(&store)).unwrap().count();
    assert_eq!(spool, 4, "one queued event per lane event");
    let _ = std::fs::remove_dir_all(&dir);
}
