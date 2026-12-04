//! The dogfood log's outcome writer: scores a row at hand-back.
//!
//! A row is appended at launch with `outcome` null and gets its `agent_id` at
//! the agent's start ([`crate::judge_enforce::fill_agent`]). At `SubagentStop`
//! [`apply_stop`] fills `outcome` from what the agent left: its journal
//! (gates, PR, handoff), its transcript's usage (tokens, list-price cost) and
//! the log itself (fix rounds: a later launch on the same brief, or one that
//! continues this run). [`apply_events`] fills `review` and `merged` later,
//! from a journal review entry or a merged-PR note naming the row's PR.
//!
//! The README's outcome schema is unchanged. Rows the writer fills carry
//! `outcome_by: "atlas"` (only those are recounted, so hand-scored rows are
//! never touched) and a top-level `pr`; `review_key` records the review entry
//! a row consumed, so a second sweep never gives one review to two rows.
//!
//! Every write takes the log's file lock, edits only the rows that change
//! (every other line stays byte for byte) and replaces the file by a rename.

use std::path::Path;

use crate::json::{self, Map, Value};

/// USD per million tokens: input, output, cache read, cache write 5m, 1h.
const PRICES: &[(&str, [f64; 5])] = &[
    ("claude-opus-5-5", [4.0, 20.0, 0.20, 5.0, 8.0]),
    ("claude-sonnet-5-5", [2.0, 10.0, 0.10, 2.5, 4.0]),
    ("claude-haiku-5-5", [0.10, 0.50, 0.01, 0.125, 0.20]),
    ("claude-fable-5-2", [8.0, 40.0, 0.20, 10.0, 16.0]),
];

/// One journal or handoff entry an agent wrote.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// `commit`, `handoff`, `review`, ... (the entry kind).
    pub sub: String,
    /// Headline.
    pub title: String,
    /// Meta lines.
    pub meta: String,
    /// Text.
    pub body: String,
}

/// A PR, `repo` empty when the text names only a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pr {
    /// The repo name, lowercased, or empty.
    pub repo: String,
    /// The PR number.
    pub n: u64,
}

impl Pr {
    fn text(&self) -> String {
        if self.repo.is_empty() {
            format!("#{}", self.n)
        } else {
            format!("{}#{}", self.repo, self.n)
        }
    }
    /// `repo#N`, `#N` or `N` (the repo lowercased).
    pub fn parse(s: &str) -> Option<Pr> {
        let s = s.trim().trim_end_matches([',', ';', '.']);
        let (repo, n) = match s.rsplit_once('#') {
            Some((r, n)) => (r, n),
            None => ("", s),
        };
        let n = n.parse().ok()?;
        Some(Pr { repo: repo.to_ascii_lowercase(), n })
    }
    /// The same PR: number and repo both equal, so a bare `#N` matches only
    /// another bare `#N`, never a named repo's PR.
    fn same(&self, o: &Pr) -> bool {
        self.n == o.n && self.repo == o.repo
    }
}

/// What a stop learned about its run.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// `pass`, `partial` or `fail`, when stated.
    pub gates: Option<String>,
    /// The PR the agent named.
    pub pr: Option<Pr>,
    /// The agent's own verdict (a reviewer's row).
    pub review: Option<String>,
    /// Handed back unfinished: a handoff and no commit.
    pub early_stop: bool,
    /// All token fields summed.
    pub tokens: Option<u64>,
    /// List-price cost, USD.
    pub cost_usd: Option<f64>,
    /// The agent's transcript could not be read: its facts are unknown, so
    /// the row says so instead of claiming no PR was named.
    pub transcript_missing: bool,
}

/// A PR event from the store: a review entry's verdict or a merge.
#[derive(Debug, Clone)]
pub struct PrEvent {
    /// The record key (a review is consumed once).
    pub key: String,
    /// The PR.
    pub pr: Pr,
    /// `Some(verdict)` for a review, `None` for a merge.
    pub verdict: Option<String>,
}

/// What a write did.
#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    /// The row was filled.
    Filled,
    /// No row of that agent: the log is unchanged.
    NoRow,
    /// Nothing changed.
    Same,
}

/// Tokens (all fields summed) and list-price cost of a subagent transcript,
/// each API message counted once, by its last record.
pub fn spend(transcript: &str, agent_id: &str) -> Option<(u64, f64)> {
    let mut last: Vec<(String, Value)> = Vec::new();
    for line in transcript.lines().filter(|l| l.contains("\"usage\"")) {
        let Ok(v) = json::parse(line) else { continue };
        if v["type"].as_str() != Some("assistant") || v["agentId"].as_str().is_some_and(|a| a != agent_id) {
            continue;
        }
        let m = &v["message"];
        let Some(id) = m["id"].as_str() else { continue };
        if !m["usage"].is_object() {
            continue;
        }
        match last.iter_mut().find(|(i, _)| i == id) {
            Some(slot) => slot.1 = m.clone(),
            None => last.push((id.to_string(), m.clone())),
        }
    }
    if last.is_empty() {
        return None;
    }
    let (mut tokens, mut usd) = (0u64, 0.0f64);
    for (_, m) in &last {
        let u = &m["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let cc = &u["cache_creation"];
        let (mut w5, w1) = (cc["ephemeral_5m_input_tokens"].as_u64().unwrap_or(0), cc["ephemeral_1h_input_tokens"].as_u64().unwrap_or(0));
        if !cc.is_object() {
            w5 = n("cache_creation_input_tokens");
        }
        let t = [n("input_tokens"), n("output_tokens"), n("cache_read_input_tokens"), w5, w1];
        tokens += t.iter().sum::<u64>();
        // The price order is input, output, read, write 5m, write 1h.
        if let Some((_, p)) = PRICES.iter().find(|(name, _)| Some(*name) == m["model"].as_str()) {
            usd += t.iter().zip(p).map(|(n, p)| *n as f64 * p).sum::<f64>() / 1e6;
        }
    }
    Some((tokens, (usd * 100.0).round() / 100.0))
}

/// The README's review word for a verdict text, when it holds one.
pub fn review_word(text: &str) -> Option<&'static str> {
    let t = text.to_ascii_lowercase();
    ["merge with follow-ups", "merge with follow ups", "request changes", "fix first", "merge", "pass"].iter().find(|w| t.contains(*w)).map(|w| match *w {
        "merge with follow-ups" | "merge with follow ups" => "merge with follow-ups",
        "request changes" | "fix first" => "request changes",
        "merge" => "merge",
        _ => "pass",
    })
}

/// `pass`, `partial` or `fail` when `text` states the gates' result: whole
/// words in the stretch after a "gate" word ("red" is not "required"; "0
/// failed" is no failure, "2 failed" is).
pub fn gates_of(text: &str) -> Option<&'static str> {
    // "red-first" and "red log" name the red-first evidence, not a red gate.
    let mut t = text.to_ascii_lowercase().replace("red-first", "redfirst").replace("red first", "redfirst");
    // "red log" is red-first evidence only after a red-first mention; bare
    // ("gates red log at X") it states a red gate.
    while let Some(at) = t.find("red log") {
        let near = &t[at.saturating_sub(80)..at];
        let evidence = near.contains("redfirst");
        t.replace_range(at..at + 7, if evidence { "redlog" } else { "red_log" });
    }
    let mut found = None;
    for (at, _) in t.match_indices("gate") {
        let mut w: String = t[at..].chars().take(40).collect();
        // Finish the word the cut fell in.
        w.extend(t[at + w.len()..].chars().take_while(char::is_ascii_alphanumeric));
        let words: Vec<&str> = w.split(|c: char| !c.is_ascii_alphanumeric()).filter(|x| !x.is_empty()).collect();
        let has = |set: &[&str]| words.iter().any(|x| set.contains(x));
        const GREEN: [&str; 4] = ["pass", "passed", "passes", "green"];
        // "1 fail (fixed, rerun green)": a failure fixed and then green is no
        // failure; "fixed" with no green or pass after it still is.
        let fixed_green = |i: usize| {
            words[i + 1..].iter().position(|x| *x == "fixed").is_some_and(|f| words[i + 2 + f..].iter().any(|x| GREEN.contains(x)))
        };
        let failing = words.iter().enumerate().any(|(i, x)| match *x {
            "red" | "broken" => !fixed_green(i),
            "fail" | "failed" | "failing" | "failure" | "failures" => {
                // "N failed": a count of zero is no failure.
                i.checked_sub(1).and_then(|j| words[j].parse::<u64>().ok()).is_none_or(|n| n > 0) && !fixed_green(i)
            }
            _ => false,
        });
        found = if failing {
            Some("fail")
        } else if has(&["partial", "skipped"]) {
            Some("partial")
        } else if has(&GREEN) {
            Some("pass")
        } else {
            found
        };
    }
    found
}

fn pr_in(text: &str) -> Option<Pr> {
    let mut hit = None;
    for (at, _) in text.match_indices("pr:") {
        let rest = text[at + 3..].trim_start_matches([' ', '\t']);
        let tok = rest.split_whitespace().next().unwrap_or("");
        if let Some(p) = Pr::parse(tok) {
            hit = Some(p);
        }
    }
    hit
}

/// The facts an agent's journal entries state: the last gates result in a
/// commit or handoff, the last PR named, its own verdict (a `review` entry's
/// `verdict:` meta line), and whether it stopped early.
pub fn facts_from(entries: &[Entry]) -> Facts {
    let mut f = Facts::default();
    let (mut handoff, mut commit) = (false, false);
    for e in entries {
        match e.sub.as_str() {
            "handoff" => handoff = true,
            "commit" => commit = true,
            _ => {}
        }
        if matches!(e.sub.as_str(), "commit" | "handoff") {
            if let Some(g) = gates_of(&format!("{}\n{}", e.title, e.body)) {
                f.gates = Some(g.to_string());
            }
        }
        for t in [e.meta.as_str(), e.title.as_str(), e.body.as_str()] {
            if let Some(p) = pr_in(t) {
                f.pr = Some(p);
            }
        }
        if e.sub == "review" {
            let v = e.meta.lines().find_map(|l| l.strip_prefix("verdict:"));
            if let Some(w) = v.and_then(review_word) {
                f.review = Some(w.to_string());
            }
        }
    }
    f.early_stop = handoff && !commit;
    f
}

/// How long a hook waits for the log's lock: the hooks have a short budget,
/// and a stop skipped here is retried at a later one.
///
/// Worst case for one stop that skips: the lock wait (200 ms) plus the
/// rename retries (200 ms) plus the drain (one in-place log rewrite per held
/// agent id). The bound is per wait, not per hook, and a stop that skips
/// makes no second wait.
pub const HOOK_LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// How many later stops retry a stop skipped on a held lock or a refused
/// rename; a rename refused for good (an ACL, a reader) must not be retried
/// for ever.
pub const SKIP_RETRIES: u8 = 8;

/// The try count after one more skip of a stop, or `None` once it is spent.
pub fn next_skip_try(tries: u8) -> Option<u8> {
    (tries < SKIP_RETRIES).then_some(tries + 1)
}

fn is_journal_name(n: &str) -> bool {
    matches!(n, "journal" | "handoff") || n.ends_with("__journal") || n.ends_with("__handoff")
}

/// The record keys (`journal:LANE:0001`, `handoff:LANE:001`) the agent's own
/// journal and handoff calls filed, in order: each call's tool result in its
/// transcript names the key.
pub fn written_keys(transcript: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut results: Vec<(String, String)> = Vec::new();
    for line in transcript.lines() {
        if !(line.contains("\"tool_use\"") || line.contains("\"tool_result\"")) {
            continue;
        }
        let Ok(v) = json::parse(line) else { continue };
        let Value::Array(items) = &v["message"]["content"] else { continue };
        for it in items {
            match it["type"].as_str() {
                Some("tool_use") if it["name"].as_str().is_some_and(is_journal_name) => {
                    if let Some(id) = it["id"].as_str() {
                        ids.push(id.to_string());
                    }
                }
                Some("tool_result") => {
                    let text = match &it["content"] {
                        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
                        c => c.as_str().unwrap_or("").to_string(),
                    };
                    results.push((it["tool_use_id"].as_str().unwrap_or("").to_string(), text));
                }
                _ => {}
            }
        }
    }
    let mut out: Vec<String> = Vec::new();
    for id in &ids {
        for (_, text) in results.iter().filter(|(r, _)| r == id) {
            let key = text
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.')))
                .find(|t| (t.starts_with("journal:") || t.starts_with("handoff:")) && t.rsplit(':').next().is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())));
            if let Some(k) = key {
                if !out.iter().any(|o| o == k) {
                    out.push(k.to_string());
                }
            }
        }
    }
    out
}

/// The facts the entries an agent itself filed state: its own keys read from
/// its transcript, each looked up with `lookup`. Another agent's entries in
/// the same lane never count.
pub fn facts_for_agent(transcript: &str, lookup: &dyn Fn(&str) -> Option<Entry>) -> Facts {
    let entries: Vec<Entry> = written_keys(transcript).iter().filter_map(|k| lookup(k)).collect();
    facts_from(&entries)
}

/// The launch time of the oldest row this writer filled that still lacks a
/// review or a merge and names a PR, or `None` when no row is owed one: the
/// sweep reads only the journal entries since then. A read, no lock. A PR
/// closed unmerged keeps its row owed (nothing in the store says "closed"), so
/// `since` stays that old until a hand score fills the row: a known limit,
/// the sweep stays correct and only reads more.
pub fn oldest_owed(log: &Path) -> Option<String> {
    let text = std::fs::read_to_string(log).ok()?;
    text.lines()
        .filter_map(|l| json::parse(l.trim_end()).ok())
        .filter(|v| v["outcome_by"].as_str() == Some("atlas") && v["outcome"].is_object() && is_work(v) && v["pr"].as_str().is_some())
        .filter(|v| v["outcome"]["review"].is_null() || v["outcome"]["merged"] != Value::Bool(true))
        .filter_map(|v| v["ts"].as_str().map(str::to_string))
        .min()
}

/// The log's lines, each with its own line ending as found.
fn read_rows(log: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(log).ok()?;
    Some(text.split_inclusive('\n').map(str::to_string).collect())
}

fn write_rows(log: &Path, rows: &[String]) -> std::io::Result<()> {
    let text = rows.concat();
    let name = log.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = log.with_file_name(format!("{name}.tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    // Retries stay inside the hook's budget.
    let start = std::time::Instant::now();
    loop {
        match std::fs::rename(&tmp, log) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && start.elapsed() < HOOK_LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                // A rename refused past the budget is a skip like a held lock:
                // the caller keeps the facts for a later stop.
                let kind = if e.kind() == std::io::ErrorKind::PermissionDenied { std::io::ErrorKind::TimedOut } else { e.kind() };
                return Err(std::io::Error::new(kind, e));
            }
        }
    }
}

/// The log's lock for a hook: a bounded wait ([`HOOK_LOCK_WAIT`]) and a
/// `TimedOut` error past it, so the caller skips and a later sweep fills it.
pub fn lock(log: &Path) -> std::io::Result<crate::fsio::FileLock> {
    match crate::fsio::FileLock::acquire_or_time_out(log, HOOK_LOCK_WAIT) {
        Ok(Some(g)) => Ok(g),
        Ok(None) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("{} is locked by another atlas command; skipped (a later sweep fills it)", log.display()),
        )),
        Err(e) => Err(std::io::Error::other(e)),
    }
}

/// Holds a write a hook could not make inside its lock budget: one file per
/// hold beside the log (`<log>.pending-<time>-<pid>-<n>`), made whole under a
/// temporary name and then renamed into place, so a drain never reads a
/// half-written hold and never takes a file a holder is still writing. The
/// line is `A<TAB>row` for an append or `F<TAB>tool<TAB>agent` for an agent
/// id; the next locked write lands it ([`lock_and_drain`]). No lock is needed.
/// Held writes live on disk, so a restart loses none.
///
/// # Errors
///
/// The hold file could not be written.
pub fn hold(log: &Path, line: &str) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let base = format!("{}-{nanos:039}-{:010}-{n:010}", pending_prefix(log), std::process::id());
    let tmp = log.with_file_name(format!("{base}.tmp"));
    std::fs::write(&tmp, format!("{line}\n"))?;
    let dest = log.with_file_name(&base);
    std::fs::rename(&tmp, &dest).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn pending_prefix(log: &Path) -> String {
    let name = log.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{name}.pending")
}

/// The hold files beside the log, in the order they were made. A file an
/// older drain left (`.pending`, `.pending<pid>`) counts too: it is recovered.
fn held_files(log: &Path) -> Vec<std::path::PathBuf> {
    let prefix = pending_prefix(log);
    let dir = log.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<std::path::PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(&prefix) && !n.to_string_lossy().ends_with(".tmp")))
        .collect();
    v.sort();
    v
}

fn append_row(log: &Path, row: &str) -> std::io::Result<()> {
    // Idempotent: a row already in the log (a drain died after landing it,
    // before removing its file) is not landed again.
    if std::fs::read_to_string(log).is_ok_and(|t| t.lines().any(|l| l == row)) {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    std::io::Write::write_all(&mut f, format!("{row}\n").as_bytes())
}

/// Lands the held writes ([`hold`]) in order. The caller holds the lock. Each
/// hold file is removed only once its line landed, so a crash or a failed
/// read leaves it for the next drain, and landing is idempotent (an append
/// skips a row already in the log, a fill skips an id already filled).
fn drain(log: &Path) {
    for p in held_files(log) {
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let mut all = true;
        for l in text.lines() {
            let mut it = l.splitn(3, '\t');
            let ok = match (it.next(), it.next(), it.next()) {
                (Some("A"), Some(row), None) => append_row(log, row).is_ok(),
                (Some("F"), Some(tool), Some(agent)) => match crate::judge_enforce::fill_in(log, tool, agent) {
                    Ok(true) => true,
                    // The row is not there (or already filled): say so, do not drop silently.
                    Ok(false) => {
                        eprintln!("atlas judge log {}: no unfilled row for tool_use_id {tool}; agent id {agent} not filled", log.display());
                        true
                    }
                    Err(_) => false,
                },
                _ => true,
            };
            all &= ok;
        }
        if all {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// [`lock`], then lands the writes held by earlier hooks.
pub fn lock_and_drain(log: &Path) -> std::io::Result<crate::fsio::FileLock> {
    let g = lock(log)?;
    drain(log);
    Ok(g)
}

fn is_work(v: &Value) -> bool {
    // A brief writer's row was a research row before it had its own kind.
    matches!(crate::judge_enforce::row_kind(v), "builder" | "research" | crate::judge_enforce::BRIEF_WRITER)
}

/// A row's outcome object, made if null, in the README's field order.
fn outcome_mut(row: &mut Value) -> &mut Map {
    if !row["outcome"].is_object() {
        let mut m = Map::new();
        for (k, v) in [
            ("gates", Value::Null),
            ("review", Value::Null),
            ("fix_rounds", Value::from(0u64)),
            ("fix_cell", Value::Null),
            ("merged", Value::Null),
            ("brandon_reject", Value::Bool(false)),
            ("tokens", Value::Null),
            ("cost_usd", Value::Null),
        ] {
            m.insert(k.to_string(), v);
        }
        row["outcome"] = Value::Object(m);
    }
    match &mut row["outcome"] {
        Value::Object(m) => m,
        _ => unreachable!("outcome was just made an object"),
    }
}

fn set(m: &mut Map, k: &str, v: Value) -> bool {
    if m.get(k) == Some(&v) {
        return false;
    }
    m.insert(k.to_string(), v);
    true
}

/// Appends `note` to the row's `outcome_note` unless it already holds `marker`.
fn add_note(row: &mut Value, marker: &str, note: &str) {
    let old = row["outcome_note"].as_str().map(str::to_string);
    row["outcome_note"] = Value::from(old.map_or(note.to_string(), |o| if o.contains(marker) { o } else { format!("{o}; {note}") }).as_str());
}

fn ser(v: &Value) -> String {
    v.to_string()
}

/// Fills the outcome of `agent_id`'s row from `facts`, then recounts the fix
/// rounds of the rows this writer filled. A field `facts` leaves empty keeps
/// what the row has. Returns [`Applied::NoRow`] with the log untouched when
/// no row names the agent.
///
/// # Errors
///
/// The lock, read or write failed; nothing was written.
pub fn apply_stop(log: &Path, agent_id: &str, facts: &Facts) -> std::io::Result<Applied> {
    if agent_id.is_empty() {
        return Ok(Applied::NoRow);
    }
    let _g = lock_and_drain(log)?;
    let Some(mut lines) = read_rows(log) else { return Ok(Applied::NoRow) };
    let mut rows: Vec<Option<Value>> = lines.iter().map(|l| json::parse(l.trim_end()).ok()).collect();
    let Some(me) = rows.iter().position(|r| r.as_ref().is_some_and(|v| v["agent_id"].as_str() == Some(agent_id))) else {
        return Ok(Applied::NoRow);
    };
    // A row someone else scored (its `outcome_by` is not atlas) is never rewritten.
    if rows[me].as_ref().is_some_and(|v| v["outcome"].is_object() && v["outcome_by"].as_str() != Some("atlas")) {
        return Ok(Applied::Same);
    }
    let mut changed = vec![false; rows.len()];
    {
        let row = rows[me].as_mut().expect("matched row");
        let reviewer = crate::judge_enforce::row_kind(row) == "reviewer";
        let m = outcome_mut(row);
        let s = |o: &Option<String>| o.as_ref().map_or(Value::Null, |x| Value::from(x.as_str()));
        if facts.gates.is_some() {
            set(m, "gates", s(&facts.gates));
        }
        if reviewer && facts.review.is_some() {
            set(m, "review", s(&facts.review));
        }
        if let Some(t) = facts.tokens {
            set(m, "tokens", Value::from(t));
        }
        if let Some(c) = facts.cost_usd {
            set(m, "cost_usd", json::to_value(&c));
        }
        row["outcome_by"] = Value::from("atlas");
        if let Some(p) = &facts.pr {
            row["pr"] = Value::from(p.text().as_str());
        }
        if facts.early_stop {
            add_note(row, "early stop", "early stop: handoff filed without a commit (atlas outcome writer)");
        }
        if facts.transcript_missing {
            add_note(row, "transcript unreadable", "transcript unreadable: gates, PR and tokens unknown (atlas outcome writer)");
        } else if row["pr"].is_null() && !reviewer {
            add_note(row, "no PR named", "no PR named in the journal: review and merged cannot be filled (atlas outcome writer)");
        }
        changed[me] = true;
    }
    recount(&mut rows, &mut changed);
    flush(log, &mut lines, &rows, &changed)
}

/// The rows after row `i` that continue its work: the same lane and brief
/// (a builder or research launch), the same named PR (a fix round on a new
/// brief), or one that names its run as continued.
fn later(rows: &[Option<Value>], i: usize) -> Vec<usize> {
    let a = rows[i].as_ref().expect("row");
    let (lane, brief, id) = (a["lane"].as_str(), a["brief"].as_str().unwrap_or(""), a["agent_id"].as_str());
    let pr = a["pr"].as_str().and_then(Pr::parse).filter(|p| !p.repo.is_empty());
    (i + 1..rows.len())
        .filter(|&k| {
            let Some(b) = &rows[k] else { return false };
            let same = is_work(b) && !brief.is_empty() && b["lane"].as_str() == lane && b["brief"].as_str() == Some(brief);
            let same_pr = is_work(b) && pr.as_ref().is_some_and(|p| b["pr"].as_str().and_then(Pr::parse).is_some_and(|q| q.same(p)));
            same || same_pr || (id.is_some() && b["continued_run"].as_str() == id)
        })
        .collect()
}

fn recount(rows: &mut [Option<Value>], changed: &mut [bool]) {
    for i in 0..rows.len() {
        let mine = rows[i].as_ref().is_some_and(|v| v["outcome_by"].as_str() == Some("atlas") && v["outcome"].is_object() && is_work(v));
        if !mine {
            continue;
        }
        let ks = later(rows, i);
        let cell = ks.first().and_then(|&k| rows[k].as_ref()).and_then(|b| b["launched"].as_str().map(str::to_string));
        let row = rows[i].as_mut().expect("row");
        let m = outcome_mut(row);
        let mut c = set(m, "fix_rounds", Value::from(ks.len() as u64));
        c |= set(m, "fix_cell", cell.as_deref().map_or(Value::Null, Value::from));
        changed[i] |= c;
    }
}

fn flush(log: &Path, lines: &mut [String], rows: &[Option<Value>], changed: &[bool]) -> std::io::Result<Applied> {
    let mut any = false;
    for (i, c) in changed.iter().enumerate() {
        if *c {
            // The row keeps the line ending it had.
            let end = &lines[i][lines[i].trim_end_matches(['\r', '\n']).len()..];
            let new = format!("{}{end}", ser(rows[i].as_ref().expect("changed row")));
            if lines[i] != new {
                lines[i] = new;
                any = true;
            }
        }
    }
    if any {
        write_rows(log, lines)?;
        Ok(Applied::Filled)
    } else {
        Ok(Applied::Same)
    }
}

/// Fills `review` and `merged` of the rows this writer filled, from PR
/// events. A review goes to the first row of its PR (a builder or research
/// row, in log order) whose review is still null, once per entry key; a merge
/// sets `merged` on every row of the PR.
///
/// # Errors
///
/// As [`apply_stop`].
pub fn apply_events(log: &Path, events: &[PrEvent]) -> std::io::Result<Applied> {
    if events.is_empty() {
        return Ok(Applied::Same);
    }
    let _g = lock_and_drain(log)?;
    let Some(mut lines) = read_rows(log) else { return Ok(Applied::NoRow) };
    let mut rows: Vec<Option<Value>> = lines.iter().map(|l| json::parse(l.trim_end()).ok()).collect();
    let mut changed = vec![false; rows.len()];
    let pr_of = |v: &Value| v["pr"].as_str().and_then(Pr::parse);
    for ev in events {
        let consumed = rows.iter().flatten().any(|v| v["review_key"].as_str() == Some(ev.key.as_str()));
        for i in 0..rows.len() {
            let Some(row) = rows[i].as_mut() else { continue };
            let mine = row["outcome_by"].as_str() == Some("atlas") && row["outcome"].is_object() && is_work(row);
            if !mine || !pr_of(row).is_some_and(|p| p.same(&ev.pr)) {
                continue;
            }
            match &ev.verdict {
                None => {
                    let m = outcome_mut(row);
                    changed[i] |= set(m, "merged", Value::Bool(true));
                }
                Some(v) => {
                    let Some(w) = review_word(v) else { break };
                    if consumed || !row["outcome"]["review"].is_null() {
                        if consumed {
                            break;
                        }
                        continue;
                    }
                    set(outcome_mut(row), "review", Value::from(w));
                    row["review_key"] = Value::from(ev.key.as_str());
                    changed[i] = true;
                    break;
                }
            }
        }
    }
    flush(log, &mut lines, &rows, &changed)
}
