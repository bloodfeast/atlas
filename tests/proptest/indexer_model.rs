//! A model of servers sharing one index: the indexer loop's own per-root
//! bookkeeping (`code_index::RootTrack`, which `code_index::run` keeps, and
//! `stands_down`) driven through random edits, edits during a run, marks,
//! failed runs, and passes with and without a full walk, on a simulated clock.
//! Only the world is the model's: the clock, the servers, the store, a watcher
//! that sees every edit, and the lease that serialises runs.
//!
//! The properties, for one root:
//! - the servers settle: once events stop, no server runs again;
//! - no edit is lost: unless a run failed, the stored fingerprint is the last
//!   version's;
//! - no useless run: a server never starts a run whose fingerprint is stored
//!   (checked on the world's store at the moment a lease is taken, so it holds
//!   whatever predicate `stands_down` uses);
//! - no stale failure: the root's displayed state ([`RootTrack::state`], the
//!   one the loop shows) is never `Failed` after a pass that ended a run, stood
//!   down for stored files, or walked and found the store current.
//!
//! Edits move the version up, and `Revert` moves it back to an earlier one,
//! so a fingerprint can be the one a failed or stored run had.
use atlas::code_index::{stands_down, RootState, RootTrack};
use proptest::prelude::*;

/// What a pass taught the server about the store.
#[derive(Debug, Clone, Copy)]
enum Learned {
    /// Its run ended and stored.
    RunEnded,
    /// Another server had stored these files: it stood down.
    StoodDown,
    /// Nothing beyond what a walk may have shown it.
    Other,
}

/// The quiet time, in passes.
const QUIET: i64 = 2;

#[derive(Debug, Clone)]
enum Event {
    Edit,
    /// The files return to an earlier version's content, `back` versions
    /// down (taken modulo the versions there are).
    Revert(u32),
    Mark,
    /// A pass of one server's loop, with a full walk or without (a healthy
    /// watcher between safety-net walks).
    Pass(usize, bool),
    /// A server's run, if one is going, fails.
    Fail(usize),
}

#[derive(Debug, Default)]
struct Server {
    /// Which configuration or version: servers of one variant compute one
    /// fingerprint for the same files.
    variant: u8,
    /// The loop's own per-root bookkeeping, as `code_index::run` keeps it.
    track: RootTrack<i64>,
    started: bool,
    notified: bool,
    running: Option<String>,
    runs: u32,
}

#[derive(Debug, Default)]
struct World {
    version: u32,
    stored: Option<String>,
    lease: Option<usize>,
    now: i64,
    servers: Vec<Server>,
    useless: u32,
    /// Displayed states that held a failure the server had been told was
    /// over.
    bad: Vec<String>,
}

fn fingerprint(variant: u8, version: u32) -> String {
    format!("v{variant}:{version}")
}

impl World {
    fn new(variants: &[u8]) -> World {
        World { servers: variants.iter().map(|&variant| Server { variant, ..Server::default() }).collect(), ..World::default() }
    }

    fn edit(&mut self) {
        self.version += 1;
        for s in &mut self.servers {
            s.notified = true;
        }
    }

    /// The files go back to the content of an earlier version: a revert, or
    /// a branch switch back. Its fingerprint was seen before.
    fn revert(&mut self, back: u32) {
        if self.version > 0 {
            self.version -= 1 + back % self.version;
            for s in &mut self.servers {
                s.notified = true;
            }
        }
    }

    /// A pass of server `i`, then what the root shows. A failure the server
    /// has been told no longer holds must not show: its own run ended, it
    /// stood down because the files were stored, or a walk found the stored
    /// fingerprint to be today's.
    fn pass(&mut self, i: usize, walk: bool) {
        let walked_before = walk || !self.servers[i].started;
        let learned = self.pass_inner(i, walk);
        let current = fingerprint(self.servers[i].variant, self.version);
        let shown = self.servers[i].track.state(None);
        let current_stored = self.stored.as_deref() == Some(current.as_str());
        let knows = match learned {
            Learned::RunEnded | Learned::StoodDown => true,
            Learned::Other => walked_before && current_stored,
        };
        if knows && matches!(shown, RootState::Failed(_)) {
            self.bad.push(format!("server {i} shows {shown:?} after {learned:?} with {:?} stored, version {}", self.stored, self.version));
        }
    }

    fn pass_inner(&mut self, i: usize, walk: bool) -> Learned {
        self.now += 1;
        let (now, version) = (self.now, self.version);
        let s = &mut self.servers[i];
        if let Some(walked) = s.running.take() {
            // The run ends: it stores its walk's fingerprint, which the
            // server remembers.
            self.stored = Some(walked.clone());
            s.track.run_done(walked);
            s.runs += 1;
            self.lease = None;
            return Learned::RunEnded;
        }
        let current = fingerprint(s.variant, version);
        if walk || !s.started {
            s.track.walked(self.stored.as_deref(), &current, !s.started, now, now - QUIET);
            s.started = true;
            s.notified = false;
        } else if s.notified {
            s.track.touched(now);
            s.notified = false;
        }
        let Some(at) = s.track.changed else { return Learned::Other };
        if now - at < QUIET {
            return Learned::Other;
        }
        if self.lease.is_some_and(|h| h != i) {
            s.track.touched(now);
            return Learned::Other;
        }
        if stands_down(self.stored.as_deref(), &current) {
            s.track.stood_down(current);
            return Learned::StoodDown;
        }
        if self.stored.as_deref() == Some(current.as_str()) {
            self.useless += 1;
        }
        self.lease = Some(i);
        s.track.run_started();
        s.running = Some(current);
        Learned::Other
    }

    fn fail(&mut self, i: usize) {
        let s = &mut self.servers[i];
        if s.running.take().is_some() {
            s.track.run_failed(String::new());
            self.lease = None;
        }
    }

    /// Every server's passes in turn, a full walk every fourth round.
    fn quiet_rounds(&mut self, rounds: usize) {
        for r in 0..rounds {
            for i in 0..self.servers.len() {
                self.pass(i, r % 4 == 0);
            }
        }
    }

    fn runs(&self) -> Vec<u32> {
        self.servers.iter().map(|s| s.runs).collect()
    }
}

fn event(servers: usize) -> impl Strategy<Value = Event> {
    prop_oneof![
        2 => Just(Event::Edit),
        1 => (0u32..6).prop_map(Event::Revert),
        1 => Just(Event::Mark),
        8 => (0..servers, any::<bool>()).prop_map(|(i, w)| Event::Pass(i, w)),
        1 => (0..servers).prop_map(Event::Fail),
    ]
}

fn scenario() -> impl Strategy<Value = (Vec<u8>, Vec<Event>)> {
    prop::collection::vec(0u8..2, 1..5).prop_flat_map(|variants| {
        let n = variants.len();
        (Just(variants), prop::collection::vec(event(n), 0..60))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn servers_settle_index_every_edit_and_never_run_for_nothing((variants, events) in scenario()) {
        let mut w = World::new(&variants);
        let mut failed = false;
        for e in &events {
            match *e {
                Event::Edit => w.edit(),
                Event::Revert(back) => w.revert(back),
                Event::Mark => w.stored = Some(String::new()),
                Event::Pass(i, walk) => w.pass(i, walk),
                Event::Fail(i) => {
                    failed |= w.servers[i].running.is_some();
                    w.fail(i);
                }
            }
        }
        w.quiet_rounds(40);
        let settled = w.runs();
        w.quiet_rounds(40);
        prop_assert_eq!(w.runs(), settled.clone(), "the servers did not settle: runs {:?}, variants {:?}", settled, variants);
        if !failed {
            let last = format!(":{}", w.version);
            prop_assert!(w.stored.as_deref().is_some_and(|f| f.ends_with(&last)), "the last edit was not indexed: stored {:?}, version {}", w.stored, w.version);
        }
        prop_assert_eq!(w.useless, 0, "a run started for a fingerprint already stored");
        prop_assert!(w.bad.is_empty(), "a stale failure was shown: {:?}", w.bad);
    }
}
