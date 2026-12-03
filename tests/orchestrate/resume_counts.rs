//! #476: an agent the admission count left out (released, or idle past
//! `stale`) counts again at once when a SendMessage resumes it. Part of
//! `tests/orchestrate.rs` (its helpers).

use super::*;
use std::time::{Duration, SystemTime};

fn set_times(s: &Session, id: &str, at: SystemTime) {
    for name in [format!("agent-{id}.meta.json"), format!("agent-{id}.jsonl")] {
        let f = std::fs::File::options().write(true).open(s.dir.join(name)).unwrap();
        f.set_modified(at).unwrap();
    }
}

/// Red before: the 30 s skip list kept a resumed agent out of the count, so
/// a launch right after the resume went over its kind's cap by one.
#[test]
fn a_resumed_released_or_stale_agent_counts_on_the_next_launch() {
    for released in [true, false] {
        let arm = if released { "released" } else { "stale" };
        let t = Temp::new(if released { "orch-resume-released" } else { "orch-resume-stale" });
        let s = Session::new(t.path());
        let mut h = Hooks::open(settings(t.path(), &builders(1), &[])).unwrap();
        // File times are coarser than the process clock (see the first cap test).
        std::thread::sleep(Duration::from_millis(50));
        s.agent("b1", "general-purpose", "t-b1", "Kind: builder\nLane: RES\n\nBuild one.", 1000, false);
        if released {
            let stop = stop_agent(&mut h, &s, "b1");
            assert!(stop.block.is_none(), "{stop:?}");
        } else {
            set_times(&s, "b1", SystemTime::now() - Duration::from_secs(7 * 3600));
        }
        // A launch of another kind scans the folder and sets b1 aside.
        let seed = launch(&mut h, &s, "t-seed", "general-purpose", "Kind: reviewer\nLane: SEED\n\nReview it.");
        assert!(seed.deny.is_none(), "{arm}: {seed:?}");
        // SendMessage resumes it; a stale agent writes at once.
        let msg = h.handle(&HookEvent {
            tool_name: "SendMessage".into(),
            transcript_path: s.tp(),
            tool_input: json!({"to": "b1", "message": "go on"}),
            ..ev("PreToolUse")
        });
        assert!(msg.deny.is_none(), "{arm}: {msg:?}");
        if !released {
            set_times(&s, "b1", SystemTime::now());
        }
        let d = launch(&mut h, &s, "t-over", "general-purpose", "Kind: builder\nLane: OVER\n\nBuild three.");
        assert!(d.deny.as_deref().is_some_and(|r| r.contains("1 of 1 builder")), "{arm}: the resumed agent counts: {d:?}");
    }
}
