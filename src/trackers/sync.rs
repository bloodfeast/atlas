//! Jira status follows lane journal events (journal:ATLAS-TRACKERS:0080,
//! 0081). A brief's `Ticket: KEY` line links a lane to its issues (stored as
//! a `ticket:` meta line on the launch or brief entry); then a lane event
//! moves them: a launch or brief to the `in_progress` status, a `pr:` commit
//! entry to `in_review`, a merged-PR entry or `queue: KEY done` to `done`.
//!
//! No hook or journal call does any of that I/O: it only queues the event
//! ([`queue_event`]: one spool file), and a sender apart from it ([`kick`]:
//! a detached `atlas track sync --drain`) sends it.
//!
//! Every move is a [`super::write`] transition, so the allow-list
//! (`writes.jira.PROJ` names `transition`), the read-only refusal, the
//! pre-read and the safe-only retry all apply unchanged. On top of that:
//! `sync.dry_run` (on unless set false) journals what would be sent and sends
//! nothing, an issue already at the target or past it is left alone, and a
//! failed move is journaled once, in one compact line.
//!
//! ```json
//! {"project_tracking": {"atlassian": {"sync": {
//!   "dry_run": true, "in_progress": "In Progress", "in_review": "In Review", "done": "Done"}}}}
//! ```

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::write::{run, Env, Verb, WriteArgs};
use super::{Ctx, Settings};
use crate::json::Value;
use crate::memory::{Draft, MemoryStore};

/// A lane event that moves its tickets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A launch or a brief entry.
    Launch,
    /// A `pr:` commit entry.
    Pr,
    /// A merge entry or `queue: KEY done`.
    Done,
}

impl Event {
    /// The event in words.
    pub fn word(self) -> &'static str {
        match self {
            Event::Launch => "launch",
            Event::Pr => "pr",
            Event::Done => "done",
        }
    }

    fn rank(self) -> u8 {
        self as u8
    }
}

const EVENTS: [Event; 3] = [Event::Launch, Event::Pr, Event::Done];

/// `project_tracking.atlassian.sync`: the transition (or status) name or id
/// each event moves a ticket to. An event with none configured does nothing;
/// a setup with no `sync` section never moves a ticket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncCfg {
    /// Journal what would be done and send nothing (default true).
    pub dry_run: bool,
    /// Where a launch or brief moves a ticket.
    pub in_progress: Option<String>,
    /// Where a `pr:` commit entry moves it.
    pub in_review: Option<String>,
    /// Where a merge or `queue: KEY done` moves it.
    pub done: Option<String>,
}

impl SyncCfg {
    /// Reads `project_tracking.atlassian.sync`.
    ///
    /// # Errors
    ///
    /// A message naming the field.
    pub fn from_config(v: &Value) -> Result<SyncCfg, String> {
        let f = crate::config::Fields::new("project_tracking.atlassian.sync", v, &["dry_run", "in_progress", "in_review", "done"])
            .map_err(|e| e.to_string())?;
        let name = |k: &str| -> Result<Option<String>, String> {
            match f.string(k).map_err(|e| e.to_string())? {
                None => Ok(None),
                Some(s) if !s.trim().is_empty() && s.len() <= 64 && !s.chars().any(char::is_control) => Ok(Some(s.trim().to_string())),
                Some(_) => Err(format!("project_tracking.atlassian.sync.{k} is a transition or status name or id (at most 64 characters)")),
            }
        };
        Ok(SyncCfg {
            dry_run: f.boolean("dry_run").map_err(|e| e.to_string())?.unwrap_or(true),
            in_progress: name("in_progress")?,
            in_review: name("in_review")?,
            done: name("done")?,
        })
    }

    /// Where `e` moves a ticket.
    pub fn target(&self, e: Event) -> Option<&str> {
        match e {
            Event::Launch => self.in_progress.as_deref(),
            Event::Pr => self.in_review.as_deref(),
            Event::Done => self.done.as_deref(),
        }
    }

    /// The configured targets of `e` and of every later event: a ticket in
    /// one of them is at or past where `e` would move it.
    fn at_or_past(&self, e: Event) -> Vec<String> {
        EVENTS.iter().filter(|x| x.rank() >= e.rank()).filter_map(|x| self.target(*x)).map(str::to_string).collect()
    }
}

/// The event a journal entry is, if any: a brief is a launch; a commit
/// entry that records a merged PR ([`merged_pr`]) is done, one that starts
/// `pr:` (or carries a `pr:` meta line) is a pull request; any entry titled
/// `queue: KEY done` closes work.
pub fn event_of(entry: &str, text: &str, meta: &str) -> Option<Event> {
    let first = text.trim_start().lines().next().unwrap_or("").trim();
    let lower = first.to_ascii_lowercase();
    if crate::memory::since::done_key(first).is_some() {
        return Some(Event::Done);
    }
    let pr_meta = || meta.lines().any(|l| l.trim().to_ascii_lowercase().starts_with("pr:"));
    match entry {
        "brief" => Some(Event::Launch),
        "commit" if merged_pr(&lower) => Some(Event::Done),
        "commit" if lower.starts_with("pr:") || pr_meta() => Some(Event::Pr),
        _ => None,
    }
}

/// A first line (lower case) that records a merged PR, in the forms the
/// journal and atlas's own PR card take: `pr:REF merged ...` (also
/// `pr: REF merged`), or `merged pr:REF` / `merged #N`. A line that only
/// starts with "merge" (`merge main into x`, `mergeable`) is not one.
fn merged_pr(lower: &str) -> bool {
    let words: Vec<&str> = lower.split_whitespace().collect();
    let word = |i: usize| words.get(i).map_or("", |w| w.trim_end_matches(['.', ',', ';', ':']));
    match words.first().copied().unwrap_or("") {
        "pr:" => word(2) == "merged",
        w if w.starts_with("pr:") => word(1) == "merged",
        "merged" => {
            let next = word(1);
            next.starts_with("pr:") || (next.starts_with('#') && next.len() > 1 && next[1..].bytes().all(|b| b.is_ascii_digit()))
        }
        _ => false,
    }
}

/// `meta` with a `ticket:` line for the brief's `Ticket:` keys, when the
/// entry is a brief that names some (the line later events find by).
pub fn with_tickets(meta: String, entry: &str, text: &str) -> String {
    if entry != "brief" && entry != "queued" {
        return meta;
    }
    let t = crate::lanes::declared(text).tickets;
    if t.is_empty() {
        return meta;
    }
    let mut m = meta;
    if !m.is_empty() && !m.ends_with('\n') {
        m.push('\n');
    }
    m.push_str(&ticket_meta(&t));
    m
}

/// The meta line that stores a launch's tickets.
pub fn ticket_meta(tickets: &[String]) -> String {
    format!("ticket: {}\n", tickets.join(", "))
}

/// The tickets a lane (and its sub-lanes) names: the `ticket:` meta lines of
/// its brief and launch entries (not of queued work not yet started), each
/// key once.
pub fn lane_tickets(store: &MemoryStore, lane: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for h in store.lane_family(crate::lanes::parent_lane(lane)).unwrap_or_default() {
        if h.sub == "brief" || h.sub == "launch" {
            add_meta_tickets(&mut out, &h.meta);
        }
    }
    out
}

fn add_meta_tickets(out: &mut Vec<String>, meta: &str) {
    for l in meta.lines() {
        if let Some(v) = l.trim().strip_prefix("ticket:") {
            for k in v.split([',', ' ']).map(str::trim).filter(|k| super::write::issue_key_shaped(k)) {
                if !out.iter().any(|x| x == k) {
                    out.push(k.to_string());
                }
            }
        }
    }
}

/// The tickets `queue: KEY done` moves: those linked to KEY, never the
/// writer's lane or the whole lane family. Linked are the queued item's own
/// (its `ticket:` meta or `Ticket:` header line) and those of the briefs and
/// launches whose `Queue:` line names KEY; with none linked, those of KEY's
/// own lane only (not its sub-lanes).
pub fn queue_tickets(store: &MemoryStore, key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(Some(h)) = store.head(key) {
        add_meta_tickets(&mut out, &h.meta);
        for k in crate::lanes::declared(&h.body).tickets {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    let Some(lane) = lane_of_queue_key(key) else { return out };
    let family = store.lane_family(crate::lanes::parent_lane(lane)).unwrap_or_default();
    for h in family.iter().filter(|h| h.sub == "brief" || h.sub == "launch") {
        if crate::queue::queue_line(&h.body).as_deref() == Some(key) {
            add_meta_tickets(&mut out, &h.meta);
        }
    }
    if out.is_empty() {
        for h in family.iter().filter(|h| h.scope == lane && (h.sub == "brief" || h.sub == "launch")) {
            add_meta_tickets(&mut out, &h.meta);
        }
    }
    out
}

/// A note under the lane: what sync did or would do, with the ticket key.
fn note(ctx: &Ctx<'_>, lane: &str, title: &str, meta: String, body: &str) {
    let d = Draft {
        title: title.chars().take(200).collect(),
        meta,
        body: body.to_string(),
        reason: "a project tracking sync (atlas track sync)".into(),
        author: "atlas".into(),
        client: "atlas-track".into(),
        provenance: None,
        time: None,
    };
    let _ = (|| -> crate::Result<()> {
        let mut store = MemoryStore::open(ctx.store)?;
        let mut w = store.writer()?;
        let key = w.next_key(&format!("journal:{lane}:"), 4)?;
        w.create(&key, "journal", "note", lane, &d, None)?;
        w.add_refs(&key, &[("lane".to_string(), lane.to_string())])?;
        w.commit()?;
        Ok(())
    })();
}

/// Moves the lane's tickets for `e`; the compact lines to show (empty when
/// nothing moved, nothing was due, or the lane has no ticket).
pub fn apply(ctx: &Ctx<'_>, s: &Settings, env: &Env<'_>, lane: &str, e: Event) -> Vec<String> {
    let p = Pending { lane: lane.to_string(), event: e, queue_key: None, tickets: Vec::new() };
    send(ctx, s, env, &p)
}

/// Moves the tickets of one queued event ([`Pending::tickets`], else as
/// [`resolve`] finds them); the compact lines, as [`apply`].
fn send(ctx: &Ctx<'_>, s: &Settings, env: &Env<'_>, p: &Pending) -> Vec<String> {
    let Some(cfg) = &s.sync else { return Vec::new() };
    let (lane, e) = (p.lane.as_str(), p.event);
    let Some(target) = cfg.target(e) else { return Vec::new() };
    let tickets = match MemoryStore::open(ctx.store) {
        Ok(store) => resolve(&store, p),
        Err(_) => return Vec::new(),
    };
    let mut lines = Vec::new();
    for t in tickets {
        let a = WriteArgs {
            verb: Verb::Transition,
            target: t.clone(),
            to: Some(target.to_string()),
            apply: !cfg.dry_run,
            lane: Some(lane.to_string()),
            skip_if_in: cfg.at_or_past(e),
            ..WriteArgs::default()
        };
        let r = run(ctx, s, env, &a);
        let first = r.text.lines().next().unwrap_or("").chars().take(120).collect::<String>();
        let meta = format!("verb: transition\ntarget: {t}\nevent: {}\nto: {target}\n", e.word());
        if r.code != 0 {
            let line = format!("track sync {t} -> {target}: not moved ({first})");
            note(ctx, lane, &line, format!("{meta}status: failed\n"), "A failed sync never blocks the journal or the launch.");
            lines.push(line);
        } else if cfg.dry_run && r.text.starts_with("POST ") {
            let line = format!("track sync {t} -> {target}: dry-run, nothing sent ({})", e.word());
            note(ctx, lane, &line, format!("{meta}status: dry-run\n"), &r.text);
            lines.push(line);
        } else if r.text.contains("nothing sent") {
            // Already at the target or past it: idempotent, silent.
        } else {
            lines.push(format!("track sync {first}"));
        }
    }
    lines
}

/// In tests: settings with a live (not dry-run) sync of every event and
/// the `PROJ` transitions allowed, on a made-up site.
#[cfg(test)]
pub(crate) fn fixture_settings() -> Settings {
    // Made-up credentials, so a call would get as far as the transport.
    for (k, v) in [("ATLAS_SYNC_FIXTURE_E", "e@example.com"), ("ATLAS_SYNC_FIXTURE_T", "READ"), ("ATLAS_SYNC_FIXTURE_WT", "WRITE")] {
        std::env::set_var(k, v);
    }
    let text = r#"{"atlassian": {"site": "https://s.example.atlassian.net", "email_env": "ATLAS_SYNC_FIXTURE_E",
        "token_env": "ATLAS_SYNC_FIXTURE_T", "jira_write_token_env": "ATLAS_SYNC_FIXTURE_WT",
        "min_interval_ms": 0, "max_retries": 1, "max_wait_s": 1, "backoff_ms": 1,
        "writes": {"jira": {"PROJ": ["transition"]}},
        "sync": {"dry_run": false, "in_progress": "In Progress", "in_review": "In Review", "done": "Done"}}}"#;
    Settings::from_config(Some(&crate::json::parse(text).expect("fixture json"))).expect("fixture settings").expect("configured")
}

/// In tests: a transport that panics when called (the hook and journal
/// paths must never call one).
#[cfg(test)]
pub(crate) struct Panics;

#[cfg(test)]
impl super::http::Transport for Panics {
    fn send(&self, r: &super::http::Request<'_>) -> Result<super::http::Response, super::http::Failure> {
        panic!("the tracker transport was called on a hook or journal path: {}", r.url)
    }
}

#[cfg(test)]
thread_local! {
    /// In tests, the transport the sender uses in place of curl (none: curl).
    pub(crate) static TEST_TRANSPORT: std::cell::RefCell<Option<std::rc::Rc<dyn super::http::Transport>>> =
        const { std::cell::RefCell::new(None) };
}

/// One lane event waiting to be sent: recorded on the hook or journal path
/// by [`enqueue`] (a small spool file: no network, no store write) and sent
/// later by [`drain`], off every hook and tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// The lane the event happened in.
    pub lane: String,
    /// The event.
    pub event: Event,
    /// For `queue: KEY done`: the item whose tickets move ([`queue_tickets`]).
    pub queue_key: Option<String>,
    /// The tickets the event names itself (a launch's or a brief's `Ticket:`
    /// line); empty: found when it is sent ([`resolve`]).
    pub tickets: Vec<String>,
}

impl Pending {
    fn to_text(&self) -> String {
        let mut t = format!("lane: {}\nevent: {}\n", self.lane, self.event.word());
        if let Some(k) = &self.queue_key {
            t.push_str(&format!("queue: {k}\n"));
        }
        if !self.tickets.is_empty() {
            t.push_str(&ticket_meta(&self.tickets));
        }
        t
    }

    fn parse(text: &str) -> Option<Pending> {
        let mut p = Pending { lane: String::new(), event: Event::Launch, queue_key: None, tickets: Vec::new() };
        let mut event = None;
        for l in text.lines() {
            let Some((k, v)) = l.split_once(':') else { continue };
            let v = v.trim();
            match k.trim() {
                "lane" => p.lane = v.to_string(),
                "event" => event = EVENTS.iter().copied().find(|e| e.word() == v),
                "queue" => p.queue_key = Some(v.to_string()),
                "ticket" => add_meta_tickets(&mut p.tickets, l),
                _ => {}
            }
        }
        p.event = event?;
        (!p.lane.is_empty()).then_some(p)
    }
}

/// The event a journal entry just written is, as a [`Pending`], if any. For
/// `queue: KEY done` the lane is KEY's, not the one written under.
pub fn pending_of(lane: &str, entry: &str, text: &str, meta: &str) -> Option<Pending> {
    let event = event_of(entry, text, meta)?;
    let first = text.trim_start().lines().next().unwrap_or("").trim();
    let queue_key = crate::memory::since::done_key(first).map(str::to_string);
    let lane = queue_key.as_deref().and_then(lane_of_queue_key).unwrap_or(lane).to_string();
    let tickets = if event == Event::Launch { crate::lanes::declared(text).tickets } else { Vec::new() };
    Some(Pending { lane, event, queue_key, tickets })
}

/// The tickets `p` moves: its own, else for `queue: KEY done` those linked
/// to KEY ([`queue_tickets`]), else the lane's ([`lane_tickets`]).
pub fn resolve(store: &MemoryStore, p: &Pending) -> Vec<String> {
    if !p.tickets.is_empty() {
        return p.tickets.clone();
    }
    match &p.queue_key {
        Some(k) => queue_tickets(store, k),
        None => lane_tickets(store, &p.lane),
    }
}

/// The spool folder beside the memory store: one file per pending event.
pub fn spool_dir(store: &Path) -> PathBuf {
    let mut n = store.file_name().unwrap_or_default().to_os_string();
    n.push(".track-sync");
    store.with_file_name(n)
}

static SEQ: AtomicU64 = AtomicU64::new(0);

/// The spool folders this process has made (made once, not on every event).
static MADE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Records `p` for the sender: one small new file in the spool, written in
/// one call; no network and no store write, so a hook or a journal call pays
/// one file create (about 0.3 ms on a Windows desktop). A sender that finds
/// it still empty leaves it for the next pass. Nothing is recorded (false)
/// when the event has no configured target.
///
/// # Errors
///
/// The spool file could not be written.
pub fn enqueue(store: &Path, s: &Settings, p: &Pending) -> std::io::Result<bool> {
    use std::io::Write;
    if s.sync.as_ref().and_then(|c| c.target(p.event)).is_none() {
        return Ok(false);
    }
    let dir = spool_dir(store);
    let mut made = MADE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !made.contains(&dir) {
        std::fs::create_dir_all(&dir)?;
        made.push(dir.clone());
    }
    drop(made);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = format!("{nanos:020}-{}-{}.ev", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    let file = match std::fs::File::create_new(dir.join(&name)) {
        // The folder was removed since this process made it.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&dir)?;
            std::fs::File::create_new(dir.join(&name))?
        }
        r => r?,
    };
    (&file).write_all(p.to_text().as_bytes())?;
    Ok(true)
}

/// How long a spool file that does not parse is left for its writer to
/// finish before it is dropped.
const UNFINISHED: Duration = Duration::from_secs(60);

/// How long a claimed event waits before another sender takes it again (its
/// sender died): longer than the slowest send, retries included.
const STALE_CLAIM: Duration = Duration::from_secs(3600);

/// The lane that journals what the sender cannot attribute to a lane (a file
/// that does not parse); it is created in the store by that first note.
const SYNC_LANE: &str = "TRACK-SYNC";

/// Journals under `lane`, once per spool file, that `ev` cannot be sent: a
/// `.stuck` marker beside it records that this was said (the sender is a fresh
/// process per pass); [`clear_stuck`] removes it when the file goes.
pub(super) fn report_once(ctx: &Ctx<'_>, lane: &str, ev: &Path, what: &str) {
    // Another sender claimed or moved the file since: nothing is stuck.
    if !ev.exists() {
        return;
    }
    let name = ev.file_name().and_then(|n| n.to_str()).unwrap_or("?");
    if std::fs::File::create_new(ev.with_extension("stuck")).is_ok() {
        note(ctx, lane, &format!("track sync spool file {name}: {what}"), "status: stuck\n".into(), "Left in the spool; no retry storm.");
    }
}

/// Removes the `.stuck` marker of `ev`, once the file has left the spool.
fn clear_stuck(ev: &Path) {
    let _ = std::fs::remove_file(ev.with_extension("stuck"));
}

/// Moves a spool file that cannot be read or parsed into `bad/` beside the
/// spool and journals it once with its name; never deleted, never retried.
pub(super) fn set_aside(ctx: &Ctx<'_>, ev: &Path) {
    let Some(dir) = ev.parent() else { return };
    let bad = dir.join("bad");
    let name = ev.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
    if std::fs::create_dir_all(&bad).is_ok() && std::fs::rename(ev, bad.join(&name)).is_ok() {
        clear_stuck(ev);
        note(ctx, SYNC_LANE, &format!("track sync spool file {name}: unreadable, moved to bad/"), "status: bad\n".into(), "Not retried.");
    } else {
        report_once(ctx, SYNC_LANE, ev, "unreadable and cannot be moved aside; skipped");
    }
}

/// The events waiting (`.ev` files), oldest first; a claim older than
/// [`STALE_CLAIM`] is put back first.
fn pending_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        match p.extension().and_then(|x| x.to_str()) {
            Some("ev") => out.push(p),
            Some("claimed") => {
                let age = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                let back = p.with_extension("ev");
                if age.is_some_and(|a| a > STALE_CLAIM) && std::fs::rename(&p, &back).is_ok() {
                    out.push(back);
                }
            }
            _ => {}
        }
    }
    out.sort();
    out
}

/// Whether events wait in the spool of the memory store `store`.
pub fn has_pending(store: &Path) -> bool {
    !pending_files(&spool_dir(store)).is_empty()
}

/// Sends every pending event, oldest first, with `env`'s transport. Each is
/// claimed first (renamed), so two senders never send one event twice, and
/// removed once sent. What each did is journaled under its lane ([`send`],
/// and the write itself); the lines are for a caller that shows them.
pub fn drain(ctx: &Ctx<'_>, s: &Settings, env: &Env<'_>) -> Vec<String> {
    let mut lines = Vec::new();
    for ev in pending_files(&spool_dir(ctx.store)) {
        let Some(p) = std::fs::read_to_string(&ev).ok().as_deref().and_then(Pending::parse) else {
            // Its writer may not have finished; moved aside once it is old.
            let age = std::fs::metadata(&ev).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a > UNFINISHED) {
                set_aside(ctx, &ev);
            }
            continue;
        };
        let claimed = ev.with_extension("claimed");
        if std::fs::rename(&ev, &claimed).is_err() {
            report_once(ctx, &p.lane, &ev, "cannot be claimed (renamed); skipped until it can");
            continue;
        }
        clear_stuck(&ev);
        // The claim's age starts now, for another sender's stale check.
        if let Ok(f) = std::fs::File::options().write(true).open(&claimed) {
            let _ = f.set_modified(SystemTime::now());
        }
        lines.extend(send(ctx, s, env, &p));
        let _ = std::fs::remove_file(&claimed);
    }
    lines
}

/// [`drain`] with the real transport: what the sender runs.
pub fn drain_now(ctx: &Ctx<'_>, s: &Settings) -> Vec<String> {
    let curl = super::http::Curl::default();
    let sleep = |d: Duration| std::thread::sleep(d);
    let now_s = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    #[cfg(test)]
    if let Some(t) = TEST_TRANSPORT.with(|c| c.borrow().clone()) {
        return drain(ctx, s, &Env { t: &*t, sleep: &sleep, now_s, body: super::adf::BUILDER });
    }
    drain(ctx, s, &Env { t: &curl, sleep: &sleep, now_s, body: super::adf::BUILDER })
}

static SERVED: AtomicBool = AtomicBool::new(false);
static DRAINING: AtomicBool = AtomicBool::new(false);

/// Marks this process as the atlas server, which takes the hooks and the
/// journal calls: [`kick`] then starts the sender from a thread of its own.
pub fn set_served() {
    SERVED.store(true, Ordering::Relaxed);
}

/// Starts the sender for what [`enqueue`] recorded and never waits on it.
/// The sender is always a detached `atlas track sync --drain` (command line
/// atlas: the server itself never calls Jira). In the server (which takes
/// the hooks and the journal calls) a background thread starts it, one at a
/// time, waits for it and starts another while events remain, so the hook
/// or tool call pays only for starting that thread. In any other process (a
/// command hook not served, `atlas queue done`) it is started at once and
/// outlives that process. A build with test seams starts none (its tests
/// drain by hand).
pub fn kick() {
    if cfg!(any(test, feature = "test-seams")) {
        return;
    }
    if SERVED.load(Ordering::Relaxed) {
        kick_thread();
    } else if let Some(mut child) = start_sender() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn kick_thread() {
    // A running sender's thread reads the spool again before it stops.
    if DRAINING.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new().name("atlas-track-sync".into()).spawn(|| {
        if let Some(spool) = SPOOL.get() {
            let spawn = || start_sender().map(|mut c| c.wait()).is_some();
            let sleep = |d: Duration| {
                std::thread::sleep(d);
                true
            };
            // An event recorded as the loop ended starts another round.
            while sender_loop(&spool_dir(spool), &spawn, &sleep) {
                DRAINING.store(false, Ordering::Release);
                if !has_pending(spool) || DRAINING.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
        }
        DRAINING.store(false, Ordering::Release);
    });
    if spawned.is_err() {
        DRAINING.store(false, Ordering::Release);
    }
}

/// First and longest wait between senders that claimed nothing.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_CAP: Duration = Duration::from_secs(60);

/// The server's sender loop. `spawn` runs one sender to its end (false: it
/// could not start; the next event retries). A new sender follows at once only
/// when the last one claimed an event (a `.ev` left the spool); otherwise the
/// wait doubles up to [`BACKOFF_CAP`], so a file that never parses or never
/// renames costs a bounded number of spawns. `sleep` returns false to stop.
/// True when the spool was found empty.
pub(crate) fn sender_loop(spool: &Path, spawn: &dyn Fn() -> bool, sleep: &dyn Fn(Duration) -> bool) -> bool {
    let mut wait = BACKOFF_MIN;
    loop {
        let before = pending_files(spool);
        if before.is_empty() {
            return true;
        }
        if !spawn() {
            return false;
        }
        let after = pending_files(spool);
        if before.iter().any(|f| !after.contains(f)) {
            wait = BACKOFF_MIN;
            continue;
        }
        if !sleep(wait) {
            return false;
        }
        wait = (wait * 2).min(BACKOFF_CAP);
    }
}

/// The memory store whose spool the server's sender thread re-checks.
static SPOOL: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The sender: this atlas, `track sync --drain`, with the configuration this
/// process read, detached and with no stdio.
fn start_sender() -> Option<std::process::Child> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.args(crate::pr_autostart::config_args(std::env::args().skip(1)))
        .args(["track", "sync", "--drain"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::pr_autostart::spawn_detached(cmd).ok()
}

/// The hook and journal step: records the event `p` (when its target is
/// configured) and starts the sender. Nothing is sent on the caller's
/// thread; a spool that cannot be written is one compact line on stderr.
pub fn queue_event(s: &Settings, store: &Path, p: &Pending) {
    match enqueue(store, s, p) {
        Ok(true) => {
            let _ = SPOOL.set(store.to_path_buf());
            kick();
        }
        Ok(false) => {}
        Err(e) => eprintln!("atlas track sync: {} {} not queued: {e}", p.lane, p.event.word()),
    }
}

/// The lane of a queue item key (`journal:LANE:0007`).
pub fn lane_of_queue_key(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("journal:")?;
    rest.rsplit_once(':').map(|(l, _)| l).filter(|l| !l.is_empty())
}
