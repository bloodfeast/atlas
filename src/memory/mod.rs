//! The memory store: records atlas is authoritative for (memories, rules,
//! handoffs, lane journals), kept apart from the derived index.
//!
//! Durability rules, each enforced below the code that writes:
//!
//! * One SQLite file of its own (`memory.store`), `synchronous=FULL`. The
//!   index database can be deleted and rebuilt; this one never is.
//! * `versions` is append-only and `records` rows are never deleted: SQLite
//!   triggers refuse the statements, whatever the caller.
//! * Every version carries the SHA-256 of its text and a per-record hash
//!   chain (`chain = sha256(previous chain || sha)`), so an edit to a stored
//!   version is detectable.
//! * Every committed version is appended to `<store>.jsonl` beside the file:
//!   a plain-text copy that [`check`] replays.
//! * A reversal is a supersede: the old record stays, marked, and stays
//!   recallable.
//!
//! See `docs/design/atlas-c.md`.

use std::fs::OpenOptions;
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use crate::db::{params, Connection, OptionalExtension};

use crate::error::{Error, Result};
use crate::json::{self, Value};

pub mod archive;
pub mod check;
pub mod export;
pub mod facts;
pub mod import;
pub mod recall;
pub mod rules;
pub mod select;
pub mod settings;
pub mod since;
pub mod sync;
pub mod tree;
pub mod vectors;

/// The schema. `versions` and `records` are guarded by triggers.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS records(
    rid INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    sub TEXT NOT NULL DEFAULT '',
    scope TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    head INTEGER NOT NULL,
    created TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS records_scope ON records(scope, kind, rid);
CREATE TABLE IF NOT EXISTS versions(
    vid INTEGER PRIMARY KEY,
    rid INTEGER NOT NULL REFERENCES records(rid),
    seq INTEGER NOT NULL,
    time TEXT NOT NULL,
    title TEXT NOT NULL,
    meta TEXT NOT NULL,
    body TEXT NOT NULL,
    sha TEXT NOT NULL,
    chain TEXT NOT NULL,
    reason TEXT NOT NULL,
    author TEXT NOT NULL,
    client TEXT NOT NULL,
    pid INTEGER NOT NULL,
    src TEXT, src_path TEXT, src_line INTEGER, src_sha TEXT,
    UNIQUE(rid, seq)
);
CREATE TABLE IF NOT EXISTS supersedes(
    new_rid INTEGER NOT NULL, old_rid INTEGER NOT NULL, time TEXT NOT NULL, reason TEXT NOT NULL,
    PRIMARY KEY(new_rid, old_rid)
);
CREATE INDEX IF NOT EXISTS supersedes_old ON supersedes(old_rid, time);
CREATE TABLE IF NOT EXISTS refs(rid INTEGER NOT NULL, kind TEXT NOT NULL, target TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS refs_target ON refs(kind, target);
CREATE TABLE IF NOT EXISTS placement(export TEXT NOT NULL, ord INTEGER NOT NULL, rid INTEGER NOT NULL, PRIMARY KEY(export, ord));
CREATE INDEX IF NOT EXISTS placement_rid ON placement(rid);
CREATE TABLE IF NOT EXISTS export_files(export TEXT NOT NULL, path TEXT NOT NULL, sha TEXT NOT NULL, time TEXT NOT NULL, PRIMARY KEY(export, path));
CREATE TABLE IF NOT EXISTS mem_meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS retirements(rid INTEGER NOT NULL, time TEXT NOT NULL, reason TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS retirements_rid ON retirements(rid, time);
CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(title, body, tokenize='unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS records_vocab USING fts5vocab(records_fts, 'row');
CREATE TRIGGER IF NOT EXISTS versions_no_update BEFORE UPDATE ON versions BEGIN SELECT RAISE(ABORT, 'versions are append-only'); END;
CREATE TRIGGER IF NOT EXISTS versions_no_delete BEFORE DELETE ON versions BEGIN SELECT RAISE(ABORT, 'versions are append-only'); END;
CREATE TRIGGER IF NOT EXISTS records_no_delete BEFORE DELETE ON records BEGIN SELECT RAISE(ABORT, 'records are never deleted'); END;
CREATE TRIGGER IF NOT EXISTS records_head_forward BEFORE UPDATE OF head ON records WHEN NEW.head < OLD.head
    BEGIN SELECT RAISE(ABORT, 'a record head only moves forward'); END;
CREATE TRIGGER IF NOT EXISTS records_key_fixed BEFORE UPDATE OF key, kind, rid ON records
    BEGIN SELECT RAISE(ABORT, 'a record key and kind never change'); END;
";

/// The schema's version (`PRAGMA user_version`). An older store is brought up
/// by [`migrate`], a newer one is refused (see [`MemoryStore::open`]).
///
/// 3 adds the worktree ownership ledger ([`crate::worktree_ledger::SCHEMA`]).
/// An atlas built for 2 refuses a store at 3 ([`Error::StoreTooNew`]).
pub const SCHEMA_VERSION: i64 = 3;

/// The schema texts a store at [`SCHEMA_VERSION`] holds, in order: [`SCHEMA`]
/// (versions 1 and 2, unchanged since), then the ledger (version 3).
fn schema_parts() -> [&'static str; 2] {
    [SCHEMA, crate::worktree_ledger::SCHEMA]
}

/// Brings a store at version `from` (0 is a fresh file) up to
/// [`SCHEMA_VERSION`]. Run by [`make_schema`] inside its one
/// `BEGIN IMMEDIATE` transaction, so the steps and the version land together:
/// a crash or an error at any statement leaves the store at `from`.
///
/// Versions 0 to 3 differ only by what the [`schema_parts`] make with
/// `IF NOT EXISTS`, so every older store takes that one step; no row is
/// changed. A step that transforms rows for version N goes after it as
/// `if from < N { ... }`; the version is written last. `fail` is the test
/// failpoint, called after each statement with its number.
fn migrate(conn: &Connection, from: i64, fail: &mut dyn FnMut(usize) -> Result<()>) -> Result<()> {
    debug_assert!(from < SCHEMA_VERSION);
    let mut step = 0;
    for part in schema_parts() {
        crate::db::execute_each(conn, part, || {
            step += 1;
            fail(step)
        })?;
    }
    conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    fail(step + 1)
}

/// Where the copy of a store at version `from` is kept before it is
/// migrated: `memory.sqlite.v2.bak` beside `memory.sqlite`.
pub fn backup_path(path: &Path, from: i64) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".v{from}.bak"));
    PathBuf::from(s)
}

/// Copies the store at `path` to [`backup_path`] with `VACUUM INTO` on a
/// second, read-only connection, while the caller holds the write lock: the
/// copy is the last committed state, which no other process can change
/// before the migration commits. Written to a `.tmp` name, synced, then
/// renamed, so a crash never leaves a partial copy under the final name.
fn backup(path: &Path, from: i64) -> Result<PathBuf> {
    let out = backup_path(path, from);
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let src = Connection::open_with_flags(path, crate::db::OpenFlags::SQLITE_OPEN_READ_ONLY | crate::db::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    src.busy_timeout(BUSY_TIMEOUT)?;
    src.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
    drop(src);
    // Windows flushes only through a handle that can write.
    OpenOptions::new().write(true).open(&tmp)?.sync_all()?;
    std::fs::rename(&tmp, &out)?;
    #[cfg(unix)]
    if let Some(d) = out.parent() {
        std::fs::File::open(d)?.sync_all()?;
    }
    Ok(out)
}

/// The refusal for a memory store at `version`, when it is newer than this
/// binary reads.
fn too_new(path: &Path, version: i64) -> Option<Error> {
    (version > SCHEMA_VERSION).then(|| Error::StoreTooNew {
        store: "memory store".into(),
        path: path.display().to_string(),
        found: version.to_string(),
        supported: SCHEMA_VERSION.to_string(),
    })
}

/// Runs `f`, a side-table write on the memory store (`mem_meta`), as one
/// write transaction after [`check_locked`]. Already inside a transaction,
/// `f` runs in it.
///
/// # Errors
///
/// [`Error::StoreTooNew`] (nothing written), or what `f` returns.
pub(crate) fn guarded<T>(conn: &Connection, path: &Path, f: impl FnOnce() -> Result<T>) -> Result<T> {
    if !conn.is_autocommit() {
        return f();
    }
    let tx = crate::db::Transaction::new_unchecked(conn, crate::db::TransactionBehavior::Immediate)?;
    check_locked(&tx, path)?;
    let r = f()?;
    tx.commit()?;
    Ok(r)
}

/// The check at the start of every write transaction (`conn` holds the write
/// lock): one `PRAGMA user_version` read, so a session that opened the store
/// before a newer atlas upgraded it stops writing from then on.
///
/// # Errors
///
/// [`Error::StoreTooNew`], or [`Error::Db`].
pub(crate) fn check_locked(conn: &Connection, path: &Path) -> Result<()> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match too_new(path, v) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// The schema step of [`MemoryStore::open`], under the write lock: reads the
/// version again (another binary may have changed it since the first read),
/// refuses a newer store with nothing written, migrates an older one, and
/// leaves a current one alone.
///
/// # Errors
///
/// [`Error::StoreTooNew`] (rolled back), or [`Error::Db`].
fn make_schema(conn: &Connection, path: &Path) -> Result<Option<Migrated>> {
    make_schema_with(conn, path, &mut |_| Ok(()))
}

/// What [`make_schema`] did to an existing store: the version it found and
/// where its copy is ([`backup_path`]; `None` for a file that held nothing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migrated {
    /// The version the store was at.
    pub from: i64,
    /// The copy taken before the migration.
    pub backup: Option<PathBuf>,
}

/// [`make_schema`] with a failpoint: `fail(0)` after the copy, then
/// `fail(n)` after each migration statement and the version write (see
/// [`migrate`]). An error there rolls everything back.
fn make_schema_with(conn: &Connection, path: &Path, fail: &mut dyn FnMut(usize) -> Result<()>) -> Result<Option<Migrated>> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let made = (|| -> Result<Option<Migrated>> {
        let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if let Some(e) = too_new(path, v) {
            return Err(e);
        }
        if v >= SCHEMA_VERSION {
            // Another process migrated it while this one waited for the lock.
            conn.execute_batch("COMMIT")?;
            return Ok(None);
        }
        // A file with anything in it is copied first, under the lock; no
        // copy, no migration.
        let held: i64 = conn.query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))?;
        let copy = if held > 0 && !path.as_os_str().is_empty() { Some(backup(path, v)?) } else { None };
        fail(0)?;
        migrate(conn, v, fail)?;
        conn.execute_batch("COMMIT")?;
        Ok(Some(Migrated { from: v, backup: copy }))
    })();
    if made.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    made
}

/// Whether the memory store at `path` is newer than this binary reads, read
/// without writing anything: a read-only open of `user_version` (for
/// `atlas doctor`). `None` when it is not, or when it cannot be read.
pub fn store_skew(path: &Path) -> Option<Error> {
    let conn = Connection::open_with_flags(path, crate::db::OpenFlags::SQLITE_OPEN_READ_ONLY | crate::db::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).ok()?;
    too_new(path, v)
}

/// The most words one search sends to FTS5 (the rarest ones).
pub const SEARCH_TERMS: usize = 12;
/// The words a filtered search keeps, all a query has up to this many (see
/// [`recall::terms`]). The words are picked by how rare they are in the whole
/// store, which says nothing of a scope or kind, so a filter cannot spare any: the
/// words dropped could be the only ones its records hold.
pub const FILTERED_TERMS: usize = 48;
/// The rows a search with `limit` 0 answers: no limit but this window.
pub const UNLIMITED_ROWS: usize = 8;

/// How many of a query's words a search keeps. Unfiltered, a long prompt is
/// searched by its rarest words only: they carry the signal, and every common word
/// adds a long posting list to scan. Filtered, see [`FILTERED_TERMS`]; such a call
/// already walks every match.
fn terms_kept(kind: Option<&str>, scope: Option<&str>) -> usize {
    if kind.is_some() || scope.is_some() {
        FILTERED_TERMS
    } else {
        SEARCH_TERMS
    }
}

/// How many unlinked rules and memories a query with `memory.rules` on keeps
/// whatever else matches better (see [`MemoryStore::search_sure`]). Beyond the
/// usual rows, so nothing that came before is lost for them.
pub const SURE_RULINGS: usize = 2;

/// How many unlinked rules and memories [`MemoryStore::search_sure`] reads for
/// those: a query of common words matches hundreds. Linked ones are all read.
const SURE_SCAN: usize = 64;

/// Placement ords are spaced so a record can be put between two others.
pub const ORD_STEP: i64 = 1 << 16;

/// Journal entry kinds the journal tool writes (`records.sub` for kind
/// `journal`). Not `goal`: that entry is written with its goal version by
/// `goal::append_entry` only (atlas-goal design 2.1).
pub const ENTRIES: &[&str] = &["brief", "decision", "measurement", "commit", "question", "answered", "next", "note", "cap", "checkpoint", "queued", "review", "idea", "defer", "reopen"];

/// Where an imported text came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Provenance {
    /// The source's name (an export name, or a tool).
    pub src: String,
    /// The file, relative to the source root.
    pub path: String,
    /// The 1-based line the text starts on.
    pub line: i64,
    /// SHA-256 of the whole source file at import.
    pub sha: String,
}

/// The text of a new version and who wrote it.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    /// One line: what the record is.
    pub title: String,
    /// Metadata text (a memory's frontmatter, verbatim; `key: value` lines
    /// otherwise).
    pub meta: String,
    /// The text, exact.
    pub body: String,
    /// Why this version is written.
    pub reason: String,
    /// Who asked for it.
    pub author: String,
    /// The MCP client or command that wrote it.
    pub client: String,
    /// Where the text came from, for imports.
    pub provenance: Option<Provenance>,
    /// The version's time when the source states one (UTC, as [`now`]
    /// writes it); `None` is the time of the write.
    pub time: Option<String>,
}

/// A record's current version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    /// Row id.
    pub rid: i64,
    /// The stable key.
    pub key: String,
    /// The kind: `memory`, `rule`, `section`, `block`, `handoff`,
    /// `journal`, `decision`, `goal`, or a tool's own (`intent`, ...).
    pub kind: String,
    /// The sub-kind: a journal entry kind or a memory type.
    pub sub: String,
    /// The lane, or the export a block belongs to.
    pub scope: String,
    /// `active`, `superseded`, or `retired` (its source item was removed).
    pub status: String,
    /// Version number, from 1.
    pub seq: i64,
    /// When this version was written (UTC).
    pub time: String,
    /// One line.
    pub title: String,
    /// Metadata text.
    pub meta: String,
    /// The text. Empty on a body-free row ([`MemoryStore::active_entries_no_body`],
    /// [`MemoryStore::head_no_body`]), as are `sha`, `chain` and `anchor`.
    pub body: String,
    /// SHA-256 of this version's text.
    pub sha: String,
    /// The hash chain at this version.
    pub chain: String,
    /// The key of the record that superseded this one, if any.
    pub superseded_by: Option<String>,
    /// When it was superseded.
    pub superseded_time: Option<String>,
    /// Where the head version came from in its source, `path:line`, for a
    /// record imported or synced from a file.
    pub anchor: Option<String>,
    /// The source or export that `anchor` is in (`intent`), when known.
    pub anchor_src: Option<String>,
}

/// What a write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The record's key.
    pub key: String,
    /// The version written.
    pub seq: i64,
    /// Its SHA-256.
    pub sha: String,
    /// False when the text equals the head and nothing was written.
    pub changed: bool,
}

/// Where a new record goes in an export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// At the end.
    End,
    /// At the start.
    Start,
    /// Right after the record with this key.
    After(String),
}

/// The SHA-256 of a version's text: title, meta and body framed by lengths,
/// so no two different triples hash alike.
pub fn version_sha(title: &str, meta: &str, body: &str) -> String {
    let mut buf = Vec::with_capacity(title.len() + meta.len() + body.len() + 48);
    for part in [title, meta, body] {
        buf.extend_from_slice(&(part.len() as u64).to_le_bytes());
        buf.extend_from_slice(part.as_bytes());
    }
    crate::sha256::hex(&buf)
}

/// The next link of a record's hash chain.
pub fn chain_next(prev: &str, sha: &str) -> String {
    let mut s = String::with_capacity(prev.len() + sha.len());
    s.push_str(prev);
    s.push_str(sha);
    crate::sha256::hex(s.as_bytes())
}

/// The current UTC time with milliseconds.
pub fn now() -> String {
    crate::discussion::utc_now_ms()
}

/// The longest title a record gets. A text's first line past it is cut at a
/// clause by [`short_title`], and the whole line stays in the body.
pub const TITLE_CHARS: usize = 120;

/// A title from a text's first line: whole when it fits in [`TITLE_CHARS`]
/// characters, else cut at the last sentence or clause end that fits
/// (`. `, `; `, `: `, `, `, ` (`) and leaves no parenthesis open, else at
/// the last space.
pub fn short_title(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() <= TITLE_CHARS {
        return line.to_string();
    }
    let end = line.char_indices().nth(TITLE_CHARS).map_or(line.len(), |(i, _)| i);
    let window = &line[..end];
    let balanced = |t: &str| t.matches('(').count() <= t.matches(')').count();
    for marks in [&[". ", "? ", "! "][..], &["; ", ": "][..], &[", ", " ("][..]] {
        let mut at: Vec<usize> = marks.iter().flat_map(|m| window.match_indices(m).map(|(i, _)| i)).filter(|i| *i >= 20).collect();
        at.sort_unstable();
        if let Some(i) = at.into_iter().rev().find(|i| balanced(&window[..*i])) {
            return window[..i].trim_end_matches([',', ';', ':', ' ']).trim().to_string();
        }
    }
    window.rfind(' ').map_or(window, |i| &window[..i]).trim().to_string()
}

/// The title and body of a text whose first line `head` is its title and
/// `rest` the remainder: a `head` too long for a title is cut by
/// [`short_title`] and kept whole at the top of the body, so nothing is
/// lost and a short line is never repeated.
pub fn title_and_body(head: &str, rest: &str) -> (String, String) {
    let head = head.trim();
    let title = short_title(head);
    let body = if title != head { format!("{head}\n{rest}") } else { rest.to_string() };
    (title, body)
}

type Vocab = (Vec<u8>, std::collections::HashMap<String, i64>);

/// The memory store.
pub struct MemoryStore {
    conn: Connection,
    path: PathBuf,
    jsonl: PathBuf,
    /// Document frequency per FTS term, with the index's structure record it
    /// was read at (any write to the index, from any connection, changes it;
    /// a commit that leaves the index alone does not).
    vocab: std::cell::RefCell<Option<Vocab>>,
    /// What this open migrated, if it did.
    migrated: Option<Migrated>,
}

/// The shortest `expected_sha` prefix a revision accepts.
pub const MIN_SHA_PREFIX: usize = 12;

/// The recorded end of the `.jsonl` copy's committed lines.
fn jsonl_end(c: &Connection) -> Result<Option<u64>> {
    let v: Option<String> = c.query_row("SELECT value FROM mem_meta WHERE key = 'jsonl_end'", [], |r| r.get(0)).optional()?;
    Ok(v.and_then(|s| s.parse().ok()))
}

/// Whether one `.jsonl` line could be a committed one: the store holds what
/// it says (a version's key, seq and sha; a supersede's row; a placement; a
/// refs row; a status). None for a line that says nothing checkable (a
/// respace, which only comes with a place).
fn line_in_store(c: &Connection, line: &str) -> crate::db::Result<Option<bool>> {
    let Ok(v) = json::parse(line) else { return Ok(Some(false)) };
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let rid: Option<i64> = c.prepare_cached("SELECT rid FROM records WHERE key = ?1")?.query_row([s("key")], |r| r.get(0)).optional()?;
    let Some(rid) = rid else { return Ok(Some(false)) };
    let one = |sql: &str, p: &[&dyn crate::db::ToSql]| -> crate::db::Result<bool> { Ok(c.prepare_cached(sql)?.query_row(p, |_| Ok(())).optional()?.is_some()) };
    Ok(Some(match v.get("op").and_then(Value::as_str) {
        Some("create" | "version") => {
            let seq = v.get("seq").and_then(Value::as_i64).unwrap_or(-1);
            one("SELECT 1 FROM versions WHERE rid = ?1 AND seq = ?2 AND sha = ?3", &[&rid, &seq, &s("sha")])?
        }
        Some("retire") => one("SELECT 1 FROM records WHERE rid = ?1 AND status = 'retired'", &[&rid])?,
        Some("reactivate") => one("SELECT 1 FROM records WHERE rid = ?1 AND status = 'active'", &[&rid])?,
        Some("supersede") => one("SELECT 1 FROM supersedes WHERE new_rid = ?1 AND time = ?2", &[&rid, &s("time")])?,
        Some("place") => {
            let ord = v.get("ord").and_then(Value::as_i64).unwrap_or(i64::MIN);
            one("SELECT 1 FROM placement WHERE export = ?1 AND ord = ?2 AND rid = ?3", &[&s("export"), &ord, &rid])?
        }
        Some("unplace") => !one("SELECT 1 FROM placement WHERE export = ?1 AND rid = ?2", &[&s("export"), &rid])?,
        Some("refs") => {
            let mut all = true;
            for p in v.get("refs").and_then(Value::as_array).into_iter().flatten() {
                let (k, t) = (p.get(0).and_then(Value::as_str).unwrap_or(""), p.get(1).and_then(Value::as_str).unwrap_or(""));
                all &= one("SELECT 1 FROM refs WHERE rid = ?1 AND kind = ?2 AND target = ?3", &[&rid, &k, &t])?;
            }
            all
        }
        Some("respace") => return Ok(None),
        _ => false,
    }))
}

/// What one `.jsonl` line past the recorded end is, by the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineState {
    /// The store holds what it says: a committed line.
    Held,
    /// The store has never held it: its record is not in the store, or it
    /// is a version the store does not have. Only a batch that appended and
    /// never committed leaves such a line past the end.
    Foreign,
    /// Neither: a line that says nothing checkable (a respace), one whose
    /// state a later line may have changed (a retire, a refs row), or one
    /// that does not parse.
    Unsure,
}

fn line_state(c: &Connection, line: &str) -> crate::db::Result<LineState> {
    let Ok(v) = json::parse(line) else {
        // A torn append that a whole line from another writer was appended
        // onto: that line is judged on its own, so it is never cut.
        return match line.rfind("{\"op\":") {
            Some(p) if p > 0 && line_state(c, &line[p..])? == LineState::Held => Ok(LineState::Held),
            _ => Ok(LineState::Unsure),
        };
    };
    let key = v.get("key").and_then(Value::as_str).unwrap_or("");
    let rid: Option<i64> = c.prepare_cached("SELECT rid FROM records WHERE key = ?1")?.query_row([key], |r| r.get(0)).optional()?;
    if v.get("op").and_then(Value::as_str) == Some("respace") {
        return Ok(LineState::Unsure);
    }
    let Some(rid) = rid else { return Ok(LineState::Foreign) };
    let version = matches!(v.get("op").and_then(Value::as_str), Some("create" | "version"));
    if version {
        let seq = v.get("seq").and_then(Value::as_i64).unwrap_or(-1);
        let sha = v.get("sha").and_then(Value::as_str).unwrap_or("");
        let held = c.prepare_cached("SELECT 1 FROM versions WHERE rid = ?1 AND seq = ?2 AND sha = ?3")?.query_row(params![rid, seq, sha], |_| Ok(())).optional()?.is_some();
        return Ok(if held { LineState::Held } else { LineState::Foreign });
    }
    Ok(if line_in_store(c, line)? == Some(true) { LineState::Held } else { LineState::Unsure })
}

/// The `.jsonl` copy past its recorded end, judged line by line against
/// the store (see [`MemoryStore::copy_tail`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyTail {
    /// Where the committed lines end: just past the last line the store
    /// holds, or the recorded end when it holds none past it.
    pub end: u64,
    /// Whole lines before `end` that the store has never held (each a byte
    /// range, newline included): a batch that appended and never committed,
    /// followed by lines a writer that does not record the end (an atlas
    /// older than 0.2) committed after it.
    pub uncommitted: Vec<std::ops::Range<u64>>,
}

/// Judges the lines of `bytes` (the copy as read) past the recorded `end`.
///
/// Uncommitted lines only ever come from a batch killed between its append
/// and its commit, and every 0.2 batch first deals with what such a batch
/// left, under the write lock, so they are the copy's last lines unless an
/// older writer (which appends after its commit and records no end)
/// appended after them. So: everything past the last line the store holds
/// is uncommitted (a whole batch, or a torn last line), and is cut; a line
/// before it is kept, since a committed line is never cut, and one the
/// store has never held is reported in `uncommitted` instead.
///
/// # Errors
///
/// [`Error::Db`].
fn copy_tail(c: &Connection, bytes: &[u8], end: u64) -> Result<CopyTail> {
    let len = bytes.len() as u64;
    if len <= end {
        return Ok(CopyTail { end: len, uncommitted: Vec::new() });
    }
    let mut at = end;
    let mut keep = end;
    let mut foreign: Vec<std::ops::Range<u64>> = Vec::new();
    // The key of the last line the store has never held: the lines after it
    // for the same record (its refs) came in the same batch, though the
    // store may hold a row like theirs from an earlier one.
    let mut foreign_key: Option<String> = None;
    // Only whole lines: a last line without its newline is a torn append,
    // never committed.
    for line in bytes[end as usize..].split_inclusive(|b| *b == b'\n').filter(|l| l.ends_with(b"\n")) {
        let r = at..at + line.len() as u64;
        at = r.end;
        let text = std::str::from_utf8(line).ok().map(str::trim_end);
        let parsed = text.and_then(|t| json::parse(t).ok());
        let key = parsed.as_ref().and_then(|v| v.get("key")).and_then(Value::as_str).map(str::to_string);
        let version = parsed.as_ref().and_then(|v| v.get("op")).and_then(Value::as_str).is_some_and(|o| o == "create" || o == "version");
        let mut state = match text {
            Some(t) => line_state(c, t)?,
            None => LineState::Unsure,
        };
        if state != LineState::Foreign && !version && key.is_some() && key == foreign_key {
            state = LineState::Foreign;
        }
        foreign_key = if state == LineState::Foreign { key } else { None };
        match state {
            LineState::Held => keep = r.end,
            LineState::Foreign => foreign.push(r),
            LineState::Unsure => {}
        }
    }
    foreign.retain(|r| r.end <= keep);
    Ok(CopyTail { end: keep, uncommitted: foreign })
}

/// The line that takes an uncommitted line's place in the copy, at the same
/// length: a no-op every reader skips.
fn void_line(len: usize) -> Vec<u8> {
    const VOID: &[u8] = b"{\"op\":\"void\"}";
    let mut v = if len > VOID.len() { VOID.to_vec() } else { Vec::new() };
    v.resize(len.saturating_sub(1), b' ');
    v.push(b'\n');
    v
}

/// Records where the copy's committed lines end when nothing has yet: a
/// fresh store, or one an atlas older than 0.2 wrote (whose copy holds only
/// committed lines, appended after each commit). Without it a fresh store's
/// first batch killed between its append and its commit left a line that
/// read as an older writer's committed one.
fn record_jsonl_end(c: &Connection, path: &Path, jsonl: &Path) -> Result<()> {
    guarded(c, path, || {
        if jsonl_end(c)?.is_none() {
            let len = std::fs::metadata(jsonl).map_or(0, |m| m.len());
            c.prepare_cached("INSERT INTO mem_meta(key, value) VALUES('jsonl_end', ?1)")?.execute([len.to_string()])?;
        }
        Ok(())
    })
}

/// The `.jsonl` copy beside a store file.
pub fn jsonl_path(store: &Path) -> PathBuf {
    let mut p = store.as_os_str().to_owned();
    p.push(".jsonl");
    PathBuf::from(p)
}

/// The head query, with the columns stored after `versions.meta` given:
/// read (body, sha, chain; the anchor), or left empty.
macro_rules! head_sql {
    ($body_sha_chain:literal, $anchor:literal) => {
        concat!(
            "SELECT r.rid, r.key, r.kind, r.sub, r.scope, r.status, v.seq, v.time, v.title, v.meta, ",
            $body_sha_chain,
            ",
    (SELECT n.key FROM supersedes s JOIN records n ON n.rid = s.new_rid WHERE s.old_rid = r.rid AND r.status = 'superseded' ORDER BY s.time DESC, s.rowid DESC LIMIT 1),
    (SELECT s.time FROM supersedes s WHERE s.old_rid = r.rid AND r.status = 'superseded' ORDER BY s.time DESC, s.rowid DESC LIMIT 1), ",
            $anchor,
            " FROM records r JOIN versions v ON v.vid = r.head"
        )
    };
}
const HEAD_SQL: &str = head_sql!("v.body, v.sha, v.chain", "v.src_path, v.src_line, v.src");
/// [`HEAD_SQL`] for a caller that reads only meta and titles (the work
/// queue, where a refused launch's body is its whole brief, 20 KB and
/// more). Body, sha, chain and anchor are left empty: every column stored
/// after the body is, since reading one walks the body's overflow pages.
const HEAD_SQL_NO_BODY: &str = head_sql!("'', '', ''", "NULL, NULL, NULL");
/// A search's head, read in full: no supersede columns, as a search's caller
/// asks [`rules::live_of`] for those.
const FULL_HEAD_SQL: &str = "SELECT r.rid, r.key, r.kind, r.sub, r.scope, r.status, v.seq, v.time, v.title, v.meta, v.body, v.sha, v.chain, NULL, NULL, v.src_path, v.src_line, v.src
     FROM records r JOIN versions v ON v.vid = r.head WHERE r.rid = ?1";
/// A search walk's light row: what decides whether a row passes and how near
/// a lane it is, from `records` alone, with no version read.
const LIGHT_HEAD_SQL: &str = "SELECT r.rid, r.key, r.kind, r.sub, r.scope, r.status, 0, '', '', '', '', '', '', NULL, NULL, NULL, NULL, NULL FROM records r WHERE r.rid = ?1";

#[cfg(test)]
thread_local! {
    /// Full heads a search read on this thread, for the tests that count them.
    pub(crate) static FULL_HEADS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count one full head read (tests only).
fn count_full_head() {
    #[cfg(test)]
    FULL_HEADS_READ.with(|c| c.set(c.get() + 1));
}

fn head_row(row: &crate::db::Row<'_>) -> crate::db::Result<Head> {
    Ok(Head {
        rid: row.get(0)?,
        key: row.get(1)?,
        kind: row.get(2)?,
        sub: row.get(3)?,
        scope: row.get(4)?,
        status: row.get(5)?,
        seq: row.get(6)?,
        time: row.get(7)?,
        title: row.get(8)?,
        // A goal's issued met token reads `issued` (crate::goal::redact_meta).
        meta: crate::goal::redact_meta(&row.get::<_, String>(2)?, row.get(9)?),
        body: row.get(10)?,
        sha: row.get(11)?,
        chain: row.get(12)?,
        superseded_by: row.get(13)?,
        superseded_time: row.get(14)?,
        anchor: match (row.get::<_, Option<String>>(15)?, row.get::<_, Option<i64>>(16)?) {
            (Some(p), Some(l)) if !p.is_empty() && l > 0 => Some(format!("{p}:{l}")),
            _ => None,
        },
        anchor_src: row.get::<_, Option<String>>(17)?.filter(|s| !s.is_empty()),
    })
}

/// One stored version, for `memory_log` and the integrity check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionRow {
    /// Version row id.
    pub vid: i64,
    /// The record's key.
    pub key: String,
    /// The record's kind.
    pub kind: String,
    /// The record's scope.
    pub scope: String,
    /// Version number.
    pub seq: i64,
    /// When written.
    pub time: String,
    /// Title.
    pub title: String,
    /// Meta.
    pub meta: String,
    /// Body.
    pub body: String,
    /// Stored sha.
    pub sha: String,
    /// Stored chain.
    pub chain: String,
    /// Why.
    pub reason: String,
    /// Who asked.
    pub author: String,
}

/// A query's filters for [`MemoryStore::log`].
#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    /// Only this key.
    pub key: Option<String>,
    /// Only this kind.
    pub kind: Option<String>,
    /// Only this scope.
    pub scope: Option<String>,
    /// Only versions at or after this time (string compare on UTC).
    pub since: Option<String>,
    /// Only versions by this author.
    pub author: Option<String>,
    /// At most this many rows.
    pub limit: usize,
}

/// One lane's state for `journal_status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneStatus {
    /// The lane.
    pub lane: String,
    /// Journal and handoff records.
    pub entries: i64,
    /// Time of the newest one.
    pub last: String,
    /// The newest commit entry's title.
    pub last_commit: String,
    /// Questions not yet answered.
    pub open_questions: i64,
    /// Handoff records.
    pub handoffs: i64,
    /// Time of the newest work record, empty when there is none: a record
    /// [`WORK_SQL`] passes, where a note counts only while no `queued` entry
    /// waits in the lane (a note in a planned lane is a brief addition).
    pub last_work: String,
    /// Active `queued` entries: planned work waiting in the lane.
    pub queued: i64,
}

/// Days without a journal or handoff record after which a lane is idle, and
/// `journal_status` leaves it out unless asked for `all`.
pub const IDLE_DAYS: i64 = 14;

impl LaneStatus {
    /// Whether the lane is active at `now`: it has an open question, a
    /// queued entry, or a record from the last [`IDLE_DAYS`]. A handoff alone
    /// does not keep a lane active, since handoffs never close and most old
    /// lanes carry one. A time that cannot be read counts as active, so a
    /// lane is never hidden by a parse.
    pub fn active(&self, now: &str) -> bool {
        self.open_questions > 0 || self.queued > 0 || crate::queue::minutes_between(&self.last, now).is_none_or(|m| m <= IDLE_DAYS * 24 * 60)
    }
}

/// The open-question test, in SQL over `records r`: an active question no
/// `answers` ref closes, an `answers` ref older than the newest `reopens`
/// ref to it aside (#406: a false close has an undo). `lanes()`,
/// `open_questions()` and the checkpoint card (`checkpoint::state`) all
/// count by it.
pub const OPEN_QUESTION_SQL: &str = "(r.kind = 'journal' AND r.sub = 'question' AND r.status = 'active'
    AND NOT EXISTS (SELECT 1 FROM refs f WHERE f.kind = 'answers' AND f.target = r.key
        AND f.rid > (SELECT COALESCE(MAX(o.rid), 0) FROM refs o WHERE o.kind = 'reopens' AND o.target = r.key)))";

/// The work-record test, in SQL over `records r` and its head `versions v`:
/// an active journal entry or handoff that is not a `queued` entry and that
/// atlas did not write itself (the queue's notes, client `atlas-queue`; the
/// hook's cap and compaction notes, client `atlas-hook`).
pub const WORK_SQL: &str =
    "(r.status = 'active' AND v.client NOT IN ('atlas-queue', 'atlas-hook') AND NOT (r.kind = 'journal' AND r.sub = 'queued'))";

/// How long a store connection waits on another writer.
pub const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl MemoryStore {
    /// Opens (creating if needed) a store file.
    ///
    /// # Arguments
    ///
    /// * `path` - the SQLite file. Its folder is created if missing.
    ///
    /// # Errors
    ///
    /// [`Error::StoreTooNew`] if a newer atlas made the store: it is then not
    /// opened and nothing in it is written. [`Error::Db`] or [`Error::Io`] if
    /// it cannot be opened or its schema made.
    pub fn open(path: &Path) -> Result<MemoryStore> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let conn = Connection::open(path)?;
        // BUSY_TIMEOUT, polled without SQLite's back-off (#340).
        crate::hook_budget::bound(&conn)?;
        // The schema is made once; a store at the current version opens
        // with two pragma reads (start to first answer is an aim of 5 ms).
        // A newer store is refused before anything is written: running this
        // binary's schema over it and writing its version would downgrade it.
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if let Some(e) = too_new(path, version) {
            return Err(e);
        }
        let mut migrated = None;
        if version < SCHEMA_VERSION {
            // Two sessions can open a fresh store at once. Switching to WAL
            // answers SQLITE_BUSY at once (the busy handler is not consulted
            // for a journal mode change), so it is retried until the busy
            // timeout; the schema is then made under the write lock, and
            // only by the first session to take it. The switch runs before
            // the version is read again under that lock, so in the race a
            // newer binary that upgraded the store just now can see its
            // journal mode set to WAL: harmless while every version uses WAL.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                match conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get::<_, String>(0)) {
                    Ok(_) => break,
                    Err(e) if crate::db::is_busy(&e) && std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            migrated = make_schema(&conn, path)?;
            if let Some(m) = migrated.as_ref().filter(|m| m.from > 0 || m.backup.is_some()) {
                eprintln!(
                    "atlas: memory store {} upgraded from schema {} to {SCHEMA_VERSION}; the copy taken before is {}. An atlas older than this one now refuses the store.",
                    path.display(),
                    m.from,
                    m.backup.as_ref().map_or_else(|| "none (the file was empty)".to_string(), |b| b.display().to_string())
                );
            }
        }
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
        let jsonl = jsonl_path(path);
        if jsonl_end(&conn)?.is_none() {
            record_jsonl_end(&conn, path, &jsonl)?;
        }
        Ok(MemoryStore { conn, path: path.to_path_buf(), jsonl, vocab: Default::default(), migrated })
    }

    /// An in-memory store with no `.jsonl` copy (round-trip checks, tests).
    ///
    /// # Errors
    ///
    /// [`Error::Db`] if the schema cannot be made.
    pub fn in_memory() -> Result<MemoryStore> {
        let conn = Connection::open_in_memory()?;
        for part in schema_parts() {
            conn.execute_batch(part)?;
        }
        Ok(MemoryStore { conn, path: PathBuf::new(), jsonl: PathBuf::new(), vocab: Default::default(), migrated: None })
    }

    /// What this open migrated: `None` when the store was already at
    /// [`SCHEMA_VERSION`] (or another process migrated it first).
    pub fn migrated(&self) -> Option<&Migrated> {
        self.migrated.as_ref()
    }

    /// The connection (read paths in other modules).
    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// The store file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The `.jsonl` copy.
    pub fn jsonl(&self) -> &Path {
        &self.jsonl
    }

    /// Starts a write batch: one transaction (it takes the write lock), and
    /// the batch's `.jsonl` lines appended under that lock on commit.
    ///
    /// The store records where the copy's committed lines end
    /// (`jsonl_end`, written in each batch's transaction, and when the store
    /// is opened if nothing has yet). Lines past it are judged against the
    /// store here, under the lock, before this batch appends (see
    /// [`copy_tail`]): those after the last line the store holds were
    /// appended by a batch that never committed (a crash between the append
    /// and the commit) and are cut off; one the store has never held that
    /// lines committed by an older writer follow is overwritten in place,
    /// at the same length, with a `void` line, so no committed line moves.
    ///
    /// # Errors
    ///
    /// [`Error::Db`] if the transaction cannot start; [`Error::Io`] if the
    /// copy cannot be cut back.
    pub fn writer(&mut self) -> Result<Writer<'_>> {
        let tx = self.conn.transaction_with_behavior(crate::db::TransactionBehavior::Immediate)?;
        // Under the lock: a newer atlas may have upgraded the store since this
        // one opened it, and then nothing more is written (dropping `tx`
        // rolls back).
        check_locked(&tx, &self.path)?;
        if !self.jsonl.as_os_str().is_empty() {
            let end = jsonl_end(&tx)?;
            if let (Some(end), Ok(m)) = (end, std::fs::metadata(&self.jsonl)) {
                if m.len() > end {
                    let bytes = std::fs::read(&self.jsonl)?;
                    let tail = copy_tail(&tx, &bytes, end)?;
                    if tail.end < bytes.len() as u64 || !tail.uncommitted.is_empty() {
                        let mut f = OpenOptions::new().write(true).open(&self.jsonl)?;
                        for r in &tail.uncommitted {
                            f.seek(std::io::SeekFrom::Start(r.start))?;
                            f.write_all(&void_line((r.end - r.start) as usize))?;
                        }
                        if tail.end < bytes.len() as u64 {
                            f.set_len(tail.end)?;
                        }
                        f.sync_data()?;
                    }
                }
            }
        }
        Ok(Writer { tx, log: String::new(), jsonl: self.jsonl.clone(), pid: std::process::id() as i64, no_index: false })
    }

    /// Where the `.jsonl` copy's committed lines end, in bytes (`None` for a
    /// store written before this was recorded).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn jsonl_end(&self) -> Result<Option<u64>> {
        jsonl_end(&self.conn)
    }

    /// The committed lines of `bytes` (the `.jsonl` copy as read): where
    /// they end, and the lines before that end the store has never held
    /// (see [`copy_tail`]); the whole copy for a store whose end was never
    /// recorded.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn copy_tail(&self, bytes: &[u8]) -> Result<CopyTail> {
        match jsonl_end(&self.conn)? {
            Some(end) => copy_tail(&self.conn, bytes, end),
            None => Ok(CopyTail { end: bytes.len() as u64, uncommitted: Vec::new() }),
        }
    }

    /// Whether atlas has written export `export`'s file `rel` (relative to
    /// the export folder) at least once.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn exported(&self, export: &str, rel: &Path) -> Result<bool> {
        let rel = rel.to_string_lossy().replace('\\', "/");
        Ok(self.conn.prepare_cached("SELECT 1 FROM export_files WHERE export = ?1 AND path = ?2")?.query_row([export, rel.as_str()], |_| Ok(())).optional()?.is_some())
    }

    /// A record's head.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn head(&self, key: &str) -> Result<Option<Head>> {
        Ok(self.conn.prepare_cached(&format!("{HEAD_SQL} WHERE r.key = ?1"))?.query_row([key], head_row).optional()?)
    }

    /// Heads by row ids, in the order given; missing ids are skipped.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn heads_by_rid(&self, rids: &[i64]) -> Result<Vec<Head>> {
        let mut st = self.conn.prepare_cached(&format!("{HEAD_SQL} WHERE r.rid = ?1"))?;
        let mut out = Vec::with_capacity(rids.len());
        for r in rids {
            if let Some(h) = st.query_row([r], head_row).optional()? {
                out.push(h);
            }
        }
        Ok(out)
    }

    /// Every head of a kind (and scope, when given), oldest record first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn heads(&self, kind: Option<&str>, scope: Option<&str>) -> Result<Vec<Head>> {
        heads_on(&self.conn, kind, scope)
    }

    /// The active journal entries of one kind (`records.sub`), oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn active_entries(&self, sub: &str) -> Result<Vec<Head>> {
        self.entries(HEAD_SQL, sub)
    }

    /// [`MemoryStore::active_entries`] with `body`, `sha`, `chain` and the
    /// anchor left empty (meta and titles only).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn active_entries_no_body(&self, sub: &str) -> Result<Vec<Head>> {
        self.entries(HEAD_SQL_NO_BODY, sub)
    }

    /// [`MemoryStore::active_entries_no_body`] whose head version is newer
    /// than `since` (the store's time form), oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn active_entries_since_no_body(&self, sub: &str, since: &str) -> Result<Vec<Head>> {
        entries_since_on(&self.conn, sub, since)
    }

    fn entries(&self, head_sql: &str, sub: &str) -> Result<Vec<Head>> {
        let sql = format!("{head_sql} WHERE r.kind = 'journal' AND r.sub = ?1 AND r.status = 'active' ORDER BY r.rid");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([sub], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The journal entries of one kind on one lane (its case ignored), in
    /// any status, oldest first: meta and titles only.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn lane_entries_no_body(&self, sub: &str, lane: &str) -> Result<Vec<Head>> {
        let sql = format!("{HEAD_SQL_NO_BODY} WHERE r.kind = 'journal' AND r.sub = ?1 AND r.scope = ?2 COLLATE NOCASE ORDER BY r.rid");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([sub, lane], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The journal entries of one kind, in any status, whose meta holds a
    /// line starting `line` (the queue's `ticket:` items), oldest first:
    /// meta and titles only.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn entries_with_line_no_body(&self, sub: &str, line: &str) -> Result<Vec<Head>> {
        let sql = format!(
            "{HEAD_SQL_NO_BODY} WHERE r.kind = 'journal' AND r.sub = ?1 AND (substr(v.meta, 1, length(?2)) = ?2 OR instr(v.meta, char(10) || ?2) > 0) ORDER BY r.rid"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([sub, line], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// [`MemoryStore::head`], meta and title only (as
    /// [`MemoryStore::active_entries_no_body`]).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn head_no_body(&self, key: &str) -> Result<Option<Head>> {
        Ok(self.conn.prepare_cached(&format!("{HEAD_SQL_NO_BODY} WHERE r.key = ?1"))?.query_row([key], head_row).optional()?)
    }

    /// Why a record was last retired, if it was.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn retired_reason(&self, rid: i64) -> Result<Option<String>> {
        let sql = "SELECT reason FROM retirements WHERE rid = ?1 ORDER BY time DESC, rowid DESC LIMIT 1";
        Ok(self.conn.prepare_cached(sql)?.query_row([rid], |r| r.get(0)).optional()?)
    }

    /// The meta of every journal note whose meta starts with `prefix`
    /// (the work queue's `done:` and `met:` marks), oldest first: one query,
    /// with no bodies.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn note_metas(&self, prefix: &str) -> Result<Vec<String>> {
        let sql = "SELECT v.meta FROM records r JOIN versions v ON v.vid = r.head WHERE r.kind = 'journal' AND r.sub = 'note' AND substr(v.meta, 1, length(?1)) = ?1 ORDER BY r.rid";
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([prefix], |r| r.get(0))?.collect::<crate::db::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// The newest record id (0 for an empty store).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn max_rid(&self) -> Result<i64> {
        Ok(self.conn.prepare_cached("SELECT coalesce(max(rid), 0) FROM records")?.query_row([], |r| r.get(0))?)
    }

    /// The active journal notes after record id `rid` whose meta starts with
    /// `prefix` (the PR event notes), oldest first, meta and titles only. A
    /// range over the row id: only records newer than `rid` are read.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn notes_after(&self, rid: i64, prefix: &str) -> Result<Vec<Head>> {
        let sql = format!("{HEAD_SQL_NO_BODY} WHERE r.rid > ?1 AND r.kind = 'journal' AND r.sub = 'note' AND r.status = 'active' AND substr(v.meta, 1, length(?2)) = ?2 ORDER BY r.rid");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map(crate::db::params![rid, prefix], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The key and meta of every active review: journal entries of kind
    /// `review`, and notes with a `review:` meta line (the form before the
    /// kind existed). Oldest first, one query, no bodies.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn review_metas(&self) -> Result<Vec<(String, String)>> {
        let sql = "SELECT r.key, v.meta FROM records r JOIN versions v ON v.vid = r.head WHERE r.kind = 'journal' AND r.status = 'active'
            AND (r.sub = 'review' OR (r.sub = 'note' AND (substr(v.meta, 1, 7) = 'review:' OR instr(v.meta, char(10) || 'review:') > 0))) ORDER BY r.rid";
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<Vec<(String, String)>>>()?;
        Ok(rows)
    }

    /// Every version of a record, oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn history(&self, key: &str) -> Result<Vec<VersionRow>> {
        self.log(&LogFilter { key: Some(key.to_string()), limit: usize::MAX, ..LogFilter::default() }).map(|mut v| {
            v.reverse();
            v
        })
    }

    /// Versions newest first, filtered.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn log(&self, f: &LogFilter) -> Result<Vec<VersionRow>> {
        let sql = "SELECT v.vid, r.key, r.kind, r.scope, v.seq, v.time, v.title, v.meta, v.body, v.sha, v.chain, v.reason, v.author
            FROM versions v JOIN records r ON r.rid = v.rid
            WHERE (?1 IS NULL OR r.key = ?1) AND (?2 IS NULL OR r.kind = ?2) AND (?3 IS NULL OR r.scope = ?3)
              AND (?4 IS NULL OR v.time >= ?4) AND (?5 IS NULL OR v.author = ?5)
            ORDER BY v.vid DESC LIMIT ?6";
        let limit = i64::try_from(f.limit).unwrap_or(i64::MAX);
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st
            .query_map(params![f.key, f.kind, f.scope, f.since, f.author, limit], |r| {
                Ok(VersionRow {
                    vid: r.get(0)?,
                    key: r.get(1)?,
                    kind: r.get(2)?,
                    scope: r.get(3)?,
                    seq: r.get(4)?,
                    time: r.get(5)?,
                    title: r.get(6)?,
                    meta: crate::goal::redact_meta(&r.get::<_, String>(2)?, r.get(7)?),
                    body: r.get(8)?,
                    sha: r.get(9)?,
                    chain: r.get(10)?,
                    reason: r.get(11)?,
                    author: r.get(12)?,
                })
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Full-text search over active heads, best first, with the bm25 score
    /// negated (higher is better) and the number of distinct query terms the
    /// record contains.
    ///
    /// # Arguments
    ///
    /// * `terms` - query words (already split and cleaned; ORed). The 12 rarest,
    ///   or with a filter up to [`FILTERED_TERMS`].
    /// * `kind`, `scope` - optional filters.
    /// * `limit` - the most rows; 0 means [`UNLIMITED_ROWS`].
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn search(&self, terms: &[String], kind: Option<&str>, scope: Option<&str>, limit: usize) -> Result<Vec<(Head, f64, usize)>> {
        self.search_with(terms, kind, scope, limit, rules::Mode::Today)
    }

    /// [`MemoryStore::search`] under a `memory.rules` mode. [`rules::Mode::Live`]
    /// also returns superseded records that have a live successor, so a caller can
    /// answer a hit on one with it (see [`rules::live_view`]); one with none would
    /// show nothing and only use up the limit. [`rules::Mode::Off`] leaves out
    /// rules and memories. Both are decided here, before the limit, or what they
    /// drop could cut a list short and read as no match.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn search_with(&self, terms: &[String], kind: Option<&str>, scope: Option<&str>, limit: usize, mode: rules::Mode) -> Result<Vec<(Head, f64, usize)>> {
        let rows = self.ranked_rows(terms, kind, scope, limit, mode, false)?;
        self.full_rows(rows, terms, false)
    }

    /// The rows of [`MemoryStore::search_with`] before their heads are read in
    /// full: the walk of the ranking that decides which rows pass and stops at
    /// `limit`, in rank order with each score. With `light` a row carries only
    /// its rid, key, kind, scope and status (no title, meta or body), enough
    /// to apply a lane's cut; [`MemoryStore::full_rows`] reads the rest for the
    /// rows kept.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub(crate) fn ranked_rows(&self, terms: &[String], kind: Option<&str>, scope: Option<&str>, limit: usize, mode: rules::Mode, light: bool) -> Result<Vec<(Head, f64)>> {
        if terms.is_empty() || !self.any_record(kind, scope)? {
            return Ok(Vec::new());
        }
        let picked = self.rarest(terms, terms_kept(kind, scope))?;
        if picked.is_empty() {
            return Ok(Vec::new());
        }
        let q = picked.iter().map(|t| format!("\"{}\"", t.replace('"', ""))).collect::<Vec<_>>().join(" OR ");
        // Rank in FTS5 alone, then fetch the few heads: joining inside the
        // ranked query measured 3.4x slower.
        let ranking = "SELECT rowid, -bm25(records_fts, 2.0, 1.0) FROM records_fts WHERE records_fts MATCH ?1 ORDER BY bm25(records_fts, 2.0, 1.0)";
        let mut st = self.conn.prepare_cached(if light { LIGHT_HEAD_SQL } else { FULL_HEAD_SQL })?;
        let passes = |h: &Head| -> Result<bool> {
            if h.kind == "block" || kind.is_some_and(|k| k != h.kind) || scope.is_some_and(|s| s != h.scope) || (mode == rules::Mode::Off && rules::managed_kind(&h.kind)) {
                return Ok(false);
            }
            Ok(h.status == "active" || (mode == rules::Mode::Live && h.status == "superseded" && rules::live_of(self, &h.key)?.is_some()))
        };
        let want = if limit == 0 { UNLIMITED_ROWS } else { limit };
        // One page is enough unless most of it is dropped. LIMIT gives the ranking
        // a top-N sort, far cheaper than sorting every match.
        let page = want * 2 + 8;
        let first: Vec<(i64, f64)> = self.conn.prepare_cached(&format!("{ranking} LIMIT ?2"))?.query_map(params![q, page as i64], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<_>>()?;
        let mut rows: Vec<(Head, f64)> = Vec::with_capacity(want);
        for &(rid, score) in &first {
            if !light {
                count_full_head();
            }
            let Some(h) = st.query_row([rid], head_row).optional()? else { continue };
            if passes(&h)? {
                rows.push((h, score));
                if rows.len() == want {
                    break;
                }
            }
        }
        // Ranked rows the filters drop must not use up the answer, or a list cut
        // here would look complete. Rank once, every match, and read a body only
        // for a row that passes: `records` alone says which do. No cap on the
        // matches walked, since any cap could drop a match ranked past it. One
        // ranking also means a write between two pages cannot skip a record.
        if rows.len() < want && first.len() == page {
            rows.clear();
            let pass = self.passing_rids(kind, scope, mode)?;
            let ranked: Vec<(i64, f64)> = self.conn.prepare_cached(ranking)?.query_map([&q], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<_>>()?;
            for (rid, score) in ranked {
                if !pass.contains(&rid) {
                    continue;
                }
                if !light {
                    count_full_head();
                }
                let Some(h) = st.query_row([rid], head_row).optional()? else { continue };
                if passes(&h)? {
                    rows.push((h, score));
                    if rows.len() == want {
                        break;
                    }
                }
            }
        }
        Ok(rows)
    }

    /// Read the full head of each walked row and count how many of `terms` its
    /// title and body hold. With `light`, the rows are light and each is read
    /// again by rid; otherwise they are full and only counted.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub(crate) fn full_rows(&self, rows: Vec<(Head, f64)>, terms: &[String], light: bool) -> Result<Vec<(Head, f64, usize)>> {
        let mut st = self.conn.prepare_cached(FULL_HEAD_SQL)?;
        let mut out = Vec::with_capacity(rows.len());
        for (h, score) in rows {
            let h = if light {
                count_full_head();
                match st.query_row([h.rid], head_row).optional()? {
                    Some(h) => h,
                    None => continue,
                }
            } else {
                h
            };
            let hay = format!("{}
{}", h.title, h.body).to_lowercase();
            let matched = terms.iter().filter(|t| contains_word(&hay, t)).count();
            out.push((h, score, matched));
        }
        Ok(out)
    }

    /// Whether any record has this kind and scope; true with no filter. Records
    /// are never deleted, so a filter nothing holds answers here, unranked.
    fn any_record(&self, kind: Option<&str>, scope: Option<&str>) -> Result<bool> {
        let (sql, args): (&str, Vec<&str>) = match (kind, scope) {
            (None, None) => return Ok(true),
            (Some(k), Some(s)) => ("SELECT EXISTS(SELECT 1 FROM records WHERE scope = ?1 AND kind = ?2)", vec![s, k]),
            (None, Some(s)) => ("SELECT EXISTS(SELECT 1 FROM records WHERE scope = ?1)", vec![s]),
            (Some(k), None) => ("SELECT EXISTS(SELECT 1 FROM records WHERE kind = ?1)", vec![k]),
        };
        Ok(self.conn.prepare_cached(sql)?.query_row(crate::db::params_from_iter(args), |r| r.get(0))?)
    }

    /// The records [`MemoryStore::search_with`] may answer with, by `records` alone:
    /// a superseded one's successor is still to check.
    fn passing_rids(&self, kind: Option<&str>, scope: Option<&str>, mode: rules::Mode) -> Result<std::collections::HashSet<i64>> {
        let mut sql = String::from(match mode {
            rules::Mode::Live => "SELECT rid FROM records WHERE status IN ('active', 'superseded') AND kind <> 'block'",
            rules::Mode::Today => "SELECT rid FROM records WHERE status = 'active' AND kind <> 'block'",
            rules::Mode::Off => "SELECT rid FROM records WHERE status = 'active' AND kind NOT IN ('block', 'rule', 'memory')",
        });
        let mut args: Vec<&str> = Vec::new();
        if let Some(s) = scope {
            args.push(s);
            sql.push_str(" AND scope = ?1");
        }
        if let Some(k) = kind {
            args.push(k);
            sql.push_str(&format!(" AND kind = ?{}", args.len()));
        }
        let rids = self.conn.prepare_cached(&sql)?.query_map(crate::db::params_from_iter(args), |r| r.get(0))?.collect::<crate::db::Result<_>>()?;
        Ok(rids)
    }

    /// The rules and memories a query with `memory.rules` on may not lose to a
    /// better match elsewhere (see [`rules::live_hits`]), each ranked only among
    /// its own kind so nothing else can push it past a cut-off: every replaced
    /// or linked one, then the [`SURE_RULINGS`] best others, all holding at
    /// least `need` of the query's words.
    ///
    /// # Arguments
    ///
    /// * `terms` - the query's words.
    /// * `kind`, `scope` - optional filters, as in [`MemoryStore::search`].
    /// * `need` - the fewest of `terms` a record holds to count as about them.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn search_sure(&self, terms: &[String], kind: Option<&str>, scope: Option<&str>, need: usize) -> Result<Vec<(Head, f64, usize)>> {
        let picked = self.rarest(terms, terms_kept(kind, scope))?;
        if picked.is_empty() || kind.is_some_and(|k| !rules::managed_kind(k)) {
            return Ok(Vec::new());
        }
        // Which rows count, known before the ranking so the ranking stays the
        // plain query: a filter inside it measured about 180x slower.
        let managed = "SELECT rid, status FROM records WHERE kind IN ('rule', 'memory') AND status IN ('active', 'superseded')";
        let mut marked: std::collections::HashSet<i64> = self.conn.prepare_cached("SELECT rid FROM refs WHERE kind IN ('amends', 'amended_by')")?.query_map([], |r| r.get(0))?.collect::<crate::db::Result<_>>()?;
        let mut rulings: std::collections::HashSet<i64> = std::collections::HashSet::new();
        for row in self.conn.prepare_cached(managed)?.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (rid, status) = row?;
            rulings.insert(rid);
            if status == "superseded" {
                marked.insert(rid);
            }
        }
        let q = picked.iter().map(|t| format!("\"{}\"", t.replace('"', ""))).collect::<Vec<_>>().join(" OR ");
        let sql = "SELECT rowid, -bm25(records_fts, 2.0, 1.0) FROM records_fts WHERE records_fts MATCH ?1 ORDER BY bm25(records_fts, 2.0, 1.0)";
        let ranked: Vec<(i64, f64)> = self.conn.prepare_cached(sql)?.query_map([q], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<_>>()?;
        let mut out: Vec<(Head, f64, usize)> = Vec::new();
        let (mut others, mut read) = (0, 0);
        for (rid, score) in ranked {
            if !rulings.contains(&rid) {
                continue;
            }
            let linked = marked.contains(&rid);
            if !linked {
                if others == SURE_RULINGS || read == SURE_SCAN {
                    continue;
                }
                read += 1;
            }
            let Some(h) = self.heads_by_rid(&[rid])?.pop() else { continue };
            if kind.is_some_and(|k| k != h.kind) || scope.is_some_and(|s| s != h.scope) {
                continue;
            }
            let hay = format!("{}\n{}", h.title, h.body).to_lowercase();
            let matched = terms.iter().filter(|t| contains_word(&hay, t)).count();
            if matched >= need {
                others += usize::from(!linked);
                out.push((h, score, matched));
            }
        }
        Ok(out)
    }

    /// The keys of records linked to `key` by a ref of `kind` whose target is
    /// `key` (see [`rules::AMENDS`]), oldest link first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn linked_to(&self, kind: &str, key: &str) -> Result<Vec<String>> {
        let sql = "SELECT r.key FROM refs f JOIN records r ON r.rid = f.rid WHERE f.kind = ?1 AND f.target = ?2 ORDER BY r.rid";
        let rows = self.conn.prepare_cached(sql)?.query_map(params![kind, key], |r| r.get(0))?.collect::<crate::db::Result<_>>()?;
        Ok(rows)
    }

    /// The keys of records that carry a ref of `kind`, whatever its target.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn keys_with_ref(&self, kind: &str) -> Result<std::collections::HashSet<String>> {
        let sql = "SELECT DISTINCT r.key FROM refs f JOIN records r ON r.rid = f.rid WHERE f.kind = ?1";
        let rows = self.conn.prepare_cached(sql)?.query_map([kind], |r| r.get(0))?.collect::<crate::db::Result<_>>()?;
        Ok(rows)
    }

    /// Up to `n` of `terms` that occur in the most records' fewest: words in
    /// no record are dropped, the rest ordered by document frequency.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn rarest(&self, terms: &[String], n: usize) -> Result<Vec<String>> {
        let stamp: Vec<u8> = self.conn.query_row("SELECT block FROM records_fts_data WHERE id = 10", [], |r| r.get(0)).optional()?.unwrap_or_default();
        let mut cache = self.vocab.borrow_mut();
        if cache.as_ref().is_none_or(|(s, _)| *s != stamp) {
            // fts5vocab has no index on `term`: one pass into a map beats a
            // scan per word (measured 173 us per lookup on 12k terms).
            let mut st = self.conn.prepare_cached("SELECT term, doc FROM records_vocab")?;
            let map = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?.collect::<crate::db::Result<_>>()?;
            *cache = Some((stamp, map));
        }
        let map = &cache.as_ref().map(|(_, m)| m).ok_or_else(|| Error::Db("vocabulary".into()))?;
        let mut df: Vec<(i64, &String)> = Vec::with_capacity(terms.len());
        for t in terms {
            match map.get(t) {
                Some(d) => df.push((*d, t)),
                // The tokenizer folds diacritics, so the vocabulary holds `muller` for
                // Müller and a plain lookup misses. Its own MATCH folds the same way, so
                // ask it. A word nothing holds is still dropped: passing them all through
                // would let unknown words of a non-ASCII prompt take every place.
                None if !t.is_ascii() => {
                    let phrase = format!("\"{}\"", t.replace('"', ""));
                    let d: i64 = self.conn.prepare_cached("SELECT count(*) FROM records_fts WHERE records_fts MATCH ?1")?.query_row([phrase], |r| r.get(0))?;
                    if d > 0 {
                        df.push((d, t));
                    }
                }
                None => {}
            }
        }
        df.sort();
        Ok(df.into_iter().take(n).map(|(_, t)| t.clone()).collect())
    }

    /// The store's state as `data_version` and this connection's
    /// `total_changes`: any commit, from any connection, changes one of them.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn stamp(&self) -> Result<(i64, u64)> {
        let version: i64 = self.conn.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        Ok((version, self.conn.total_changes()))
    }

    /// The journal and handoff records of a lane, oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn lane(&self, lane: &str) -> Result<Vec<Head>> {
        let sql = format!("{HEAD_SQL} WHERE r.scope = ?1 AND r.kind IN ('journal', 'handoff') ORDER BY r.rid");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([lane], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// [`Self::lane`] with its sub-lanes (`lane/2`, `lane/3`, ...): what
    /// `recall lane=NAME` shows, so records filed under a sub-lane read
    /// under their parent: numbered ones only, with case as [`Self::lane`]
    /// has it. Oldest first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn lane_family(&self, lane: &str) -> Result<Vec<Head>> {
        // `0` follows `/`: the range is every scope that starts `lane/`.
        let sql = format!("{HEAD_SQL} WHERE (r.scope = ?1 OR (r.scope >= ?1 || '/' AND r.scope < ?1 || '0')) AND r.kind IN ('journal', 'handoff') ORDER BY r.rid");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([lane], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
        // A numbered sub-lane only: `lane/notes` is another lane.
        Ok(rows.into_iter().filter(|h| h.scope == lane || crate::lanes::parent_lane(&h.scope) == lane).collect())
    }

    /// Every lane with a journal or a handoff, newest activity first.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn lanes(&self) -> Result<Vec<LaneStatus>> {
        let sql = format!(
            "SELECT r.scope, COUNT(*), MAX(v.time),
                COALESCE((SELECT v2.title FROM records r2 JOIN versions v2 ON v2.vid = r2.head
                          WHERE r2.scope = r.scope AND r2.kind = 'journal' AND r2.sub = 'commit' ORDER BY r2.rid DESC LIMIT 1), ''),
                SUM({OPEN_QUESTION_SQL}),
                SUM(r.kind = 'handoff'),
                COALESCE(MAX(CASE WHEN {WORK_SQL} AND r.sub <> 'note' THEN v.time END), ''),
                COALESCE(MAX(CASE WHEN {WORK_SQL} AND r.sub = 'note' THEN v.time END), ''),
                SUM(r.kind = 'journal' AND r.sub = 'queued' AND r.status = 'active')
            FROM records r JOIN versions v ON v.vid = r.head
            WHERE r.kind IN ('journal', 'handoff') AND r.scope NOT IN ('', 'session:ideas')
            GROUP BY r.scope ORDER BY MAX(v.time) DESC"
        );
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st
            .query_map([], |r| {
                Ok(LaneStatus {
                    lane: r.get(0)?,
                    entries: r.get(1)?,
                    last: r.get(2)?,
                    last_commit: r.get(3)?,
                    open_questions: r.get(4)?,
                    handoffs: r.get(5)?,
                    last_work: {
                        let (work, notes, waiting): (String, String, i64) = (r.get(6)?, r.get(7)?, r.get(8)?);
                        if waiting > 0 { work } else { work.max(notes) }
                    },
                    queued: r.get(8)?,
                })
            })?
            .collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every active handoff as (lane, key, title, time), newest first, with
    /// no bodies (the resume card's handoff keys).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn handoff_keys(&self) -> Result<Vec<(String, String, String, String)>> {
        let sql = "SELECT r.scope, r.key, v.title, v.time FROM records r JOIN versions v ON v.vid = r.head
            WHERE r.kind = 'handoff' AND r.status = 'active' ORDER BY v.time DESC, r.rid DESC";
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The open questions ([`OPEN_QUESTION_SQL`]), as (lane, key, title),
    /// newest first, with no bodies.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn open_questions(&self) -> Result<Vec<(String, String, String)>> {
        let sql = format!("SELECT r.scope, r.key, v.title FROM records r JOIN versions v ON v.vid = r.head WHERE {OPEN_QUESTION_SQL} ORDER BY r.rid DESC");
        let mut st = self.conn.prepare_cached(&sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// The row ids placed in an export, in order.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn placement(&self, export: &str) -> Result<Vec<i64>> {
        let mut st = self.conn.prepare_cached("SELECT rid FROM placement WHERE export = ?1 ORDER BY ord")?;
        let rows = st.query_map([export], |r| r.get(0))?.collect::<crate::db::Result<Vec<i64>>>()?;
        Ok(rows)
    }

    /// The exports a record is placed in.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn exports_of(&self, key: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare_cached("SELECT DISTINCT p.export FROM placement p JOIN records r ON r.rid = p.rid WHERE r.key = ?1")?;
        let rows = st.query_map([key], |r| r.get(0))?.collect::<crate::db::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// Counts of records by kind.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn counts(&self) -> Result<Vec<(String, i64)>> {
        let mut st = self.conn.prepare_cached("SELECT kind, COUNT(*) FROM records GROUP BY kind ORDER BY kind")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// A value from the store's own key/value table.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.conn.prepare_cached("SELECT value FROM mem_meta WHERE key = ?1")?.query_row([key], |r| r.get(0)).optional()?)
    }

    /// Sets a value in the store's own key/value table, after the
    /// write-time version re-check ([`guarded`]).
    ///
    /// # Errors
    ///
    /// [`Error::StoreTooNew`] (nothing written), or [`Error::Db`].
    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        guarded(&self.conn, &self.path, || {
            self.conn.prepare_cached("INSERT INTO mem_meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?.execute([key, value])?;
            Ok(())
        })
    }

    /// Runs `f` inside one write transaction ([`guarded`]: `BEGIN
    /// IMMEDIATE` after the version re-check, or the caller's own), so a
    /// read of `mem_meta` and the write that depends on it are one step
    /// another process cannot split.
    ///
    /// # Errors
    ///
    /// What `f` returns, [`Error::StoreTooNew`] or [`Error::Db`].
    pub fn meta_update<T>(&self, f: impl FnOnce(&MemoryStore) -> Result<T>) -> Result<T> {
        guarded(&self.conn, &self.path, || f(self))
    }

    /// The next free key `<prefix><n>` (n zero-padded to `width`).
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn next_key(&self, prefix: &str, width: usize) -> Result<String> {
        next_key(&self.conn, prefix, width)
    }
}

fn next_key(conn: &Connection, prefix: &str, width: usize) -> Result<String> {
    let pattern = format!("{}%", prefix.replace('%', "\\%").replace('_', "\\_"));
    let mut st = conn.prepare_cached("SELECT key FROM records WHERE key LIKE ?1 ESCAPE '\\'")?;
    let keys = st.query_map([pattern], |r| r.get::<_, String>(0))?.collect::<crate::db::Result<Vec<_>>>()?;
    let max = keys.iter().filter_map(|k| k[prefix.len()..].parse::<u64>().ok()).max().unwrap_or(0);
    Ok(format!("{prefix}{:0width$}", max + 1))
}

/// Whether `hay` holds `word` with no letter or digit either side (both
/// already lowercase).
pub fn contains_word(hay: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let b = hay.as_bytes();
    let mut from = 0;
    while let Some(i) = hay[from..].find(word) {
        let s = from + i;
        let e = s + word.len();
        let before = s == 0 || !b[s - 1].is_ascii_alphanumeric();
        let after = e >= b.len() || !b[e].is_ascii_alphanumeric();
        if before && after {
            return true;
        }
        from = s + 1;
        while from < hay.len() && !hay.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// [`MemoryStore::active_entries_since_no_body`] on a connection, or inside
/// a write batch.
fn entries_since_on(conn: &Connection, sub: &str, since: &str) -> Result<Vec<Head>> {
    let sql = format!("{HEAD_SQL_NO_BODY} WHERE r.kind = 'journal' AND r.sub = ?1 AND r.status = 'active' AND v.time > ?2 ORDER BY r.rid");
    let mut st = conn.prepare_cached(&sql)?;
    let rows = st.query_map([sub, since], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
    Ok(rows)
}

/// [`MemoryStore::heads`] on a connection, or inside a write batch.
fn heads_on(conn: &Connection, kind: Option<&str>, scope: Option<&str>) -> Result<Vec<Head>> {
    let sql = format!("{HEAD_SQL} WHERE (?1 IS NULL OR r.kind = ?1) AND (?2 IS NULL OR r.scope = ?2) ORDER BY r.rid");
    let mut st = conn.prepare_cached(&sql)?;
    let rows = st.query_map(params![kind, scope], head_row)?.collect::<crate::db::Result<Vec<_>>>()?;
    Ok(rows)
}

/// One write batch. Dropped without [`Writer::commit`], nothing is written.
pub struct Writer<'a> {
    tx: crate::db::Transaction<'a>,
    log: String,
    jsonl: PathBuf,
    pid: i64,
    no_index: bool,
}

impl Writer<'_> {
    /// [`MemoryStore::heads`] as this batch sees them: under its write lock, so
    /// no other session can change them before it commits.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn heads(&self, kind: Option<&str>, scope: Option<&str>) -> Result<Vec<Head>> {
        heads_on(&self.tx, kind, scope)
    }

    fn insert_version(&mut self, rid: i64, seq: i64, prev_chain: &str, d: &Draft) -> Result<(i64, String)> {
        let sha = version_sha(&d.title, &d.meta, &d.body);
        let chain = chain_next(prev_chain, &sha);
        let time = d.time.clone().unwrap_or_else(now);
        let p = d.provenance.clone().unwrap_or_default();
        let has_p = d.provenance.is_some();
        self.tx
            .prepare_cached(
                "INSERT INTO versions(rid, seq, time, title, meta, body, sha, chain, reason, author, client, pid, src, src_path, src_line, src_sha)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?
            .execute(params![
                rid,
                seq,
                time,
                d.title,
                d.meta,
                d.body,
                sha,
                chain,
                d.reason,
                d.author,
                d.client,
                self.pid,
                has_p.then_some(&p.src),
                has_p.then_some(&p.path),
                has_p.then_some(p.line),
                has_p.then_some(&p.sha)
            ])?;
        let vid = self.tx.last_insert_rowid();
        if !self.no_index {
            self.tx.prepare_cached("DELETE FROM records_fts WHERE rowid = ?1")?.execute([rid])?;
            self.tx.prepare_cached("INSERT INTO records_fts(rowid, title, body) VALUES(?1, ?2, ?3)")?.execute(params![rid, d.title, d.body])?;
        }
        Ok((vid, sha))
    }

    fn rid_of(&self, key: &str) -> Result<Option<(i64, String, String)>> {
        Ok(self
            .tx
            .prepare_cached("SELECT r.rid, v.sha, v.chain FROM records r JOIN versions v ON v.vid = r.head WHERE r.key = ?1")?
            .query_row([key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?)
    }

    /// Creates a record with its first version.
    ///
    /// # Arguments
    ///
    /// * `key` - the new key; it must be unused.
    /// * `kind`, `sub`, `scope` - see [`Head`].
    /// * `draft` - the text.
    /// * `place` - an export and where in it, if the record is placed.
    ///
    /// # Errors
    ///
    /// [`Error::AlreadyExists`] for a used key; [`Error::NotFound`] when
    /// placing after a key not in the export; [`Error::Db`].
    pub fn create(&mut self, key: &str, kind: &str, sub: &str, scope: &str, draft: &Draft, place: Option<(&str, Place)>) -> Result<Written> {
        if self.rid_of(key)?.is_some() {
            return Err(Error::AlreadyExists(format!("record {key:?}")));
        }
        let time = now();
        // head is set once the version exists.
        self.tx
            .prepare_cached("INSERT INTO records(key, kind, sub, scope, status, head, created) VALUES(?1, ?2, ?3, ?4, 'active', 0, ?5)")?
            .execute(params![key, kind, sub, scope, time])?;
        let rid = self.tx.last_insert_rowid();
        let (vid, sha) = self.insert_version(rid, 1, "", draft)?;
        self.tx.prepare_cached("UPDATE records SET head = ?1 WHERE rid = ?2")?.execute([vid, rid])?;
        let mut placed = Value::Null;
        if let Some((export, at)) = place {
            let ord = self.place(export, rid, &at)?;
            placed = crate::json!({"export": export, "ord": ord});
        }
        self.journal_line("create", key, kind, sub, scope, 1, &sha, draft, placed, &[]);
        Ok(Written { key: key.to_string(), seq: 1, sha, changed: true })
    }

    /// This writer's versions stay out of the search index, so `recall query`
    /// and the hook's candidates never see them, and a commit of only these
    /// leaves the index, and so the vocabulary cache, as it was.
    pub fn unindexed(&mut self) {
        self.no_index = true;
    }

    /// Appends a version to an existing record.
    ///
    /// # Arguments
    ///
    /// * `key` - the record.
    /// * `expected_sha` - the head's sha the caller read; `None` skips the
    ///   check (imports only).
    /// * `draft` - the new text.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key; [`Error::InvalidArgument`] for
    /// an `expected_sha` shorter than [`MIN_SHA_PREFIX`] hex digits;
    /// [`Error::StaleRecord`] when the head moved; [`Error::Db`].
    pub fn revise(&mut self, key: &str, expected_sha: Option<&str>, draft: &Draft) -> Result<Written> {
        let (rid, sha, chain) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        if let Some(e) = expected_sha {
            // The ok line shows 16 hex digits: any prefix of at least 12
            // names the head (case aside), as the full 64 do.
            let e = e.trim().to_ascii_lowercase();
            if e.len() < MIN_SHA_PREFIX || e.len() > sha.len() || !e.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::InvalidArgument(format!("expected_sha {e:?}: give the head's sha, or at least its first {MIN_SHA_PREFIX} hex digits (the ok line and recall show 16)")));
            }
            if !sha.starts_with(&e) {
                return Err(Error::StaleRecord { key: key.to_string(), expected: e, actual: sha });
            }
        }
        let new_sha = version_sha(&draft.title, &draft.meta, &draft.body);
        let seq: i64 = self.tx.prepare_cached("SELECT MAX(seq) FROM versions WHERE rid = ?1")?.query_row([rid], |r| r.get(0))?;
        if new_sha == sha {
            return Ok(Written { key: key.to_string(), seq, sha, changed: false });
        }
        let (vid, new_sha) = self.insert_version(rid, seq + 1, &chain, draft)?;
        self.tx.prepare_cached("UPDATE records SET head = ?1 WHERE rid = ?2")?.execute([vid, rid])?;
        let (kind, sub, scope): (String, String, String) =
            self.tx.prepare_cached("SELECT kind, sub, scope FROM records WHERE rid = ?1")?.query_row([rid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        self.journal_line("version", key, &kind, &sub, &scope, seq + 1, &new_sha, draft, Value::Null, &[]);
        Ok(Written { key: key.to_string(), seq: seq + 1, sha: new_sha, changed: true })
    }

    /// Rewrites a journal entry's title and body as a new version under the
    /// same key. Its kind, entry, lane, status, refs and meta lines stay
    /// byte for byte (the draft's meta is ignored), except a queued launch's
    /// `brief_sha:`, which follows the new body; the history keeps every
    /// earlier version. The entry must be in `lane` with entry `entry`.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key, [`Error::InvalidArgument`]
    /// for a record that is no journal entry or is in another lane or
    /// entry, and as [`Writer::revise`] (the head must be `expected_sha`).
    pub fn amend_journal(&mut self, key: &str, expected_sha: &str, lane: &str, entry: &str, draft: &Draft) -> Result<Written> {
        let h = crate::db::OptionalExtension::optional(self.head(key))?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        if h.kind != "journal" {
            return Err(Error::InvalidArgument(format!("{key} is a {} record; amend rewrites journal entries only", h.kind)));
        }
        if h.scope != lane || h.sub != entry {
            return Err(Error::InvalidArgument(format!("{key} is lane {} entry {}, not lane {lane} entry {entry}", h.scope, h.sub)));
        }
        // A queued launch's `brief_sha` follows its brief, so the queue
        // still knows the amended launch when it comes again.
        let meta = match crate::queue::amended_meta(&h.meta, &draft.title, &draft.body) {
            Some(m) => m,
            None => h.meta,
        };
        let d = Draft { meta, ..draft.clone() };
        self.revise(key, Some(expected_sha), &d)
    }

    /// Creates a record that supersedes others; each old record is marked
    /// `superseded` and keeps every version.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown old key, [`Error::InvalidArgument`]
    /// for one already superseded, and as [`Writer::create`].
    #[allow(clippy::too_many_arguments)] // the shape of `create` plus the old keys; a pub signature stays
    pub fn supersede(&mut self, old: &[String], key: &str, kind: &str, sub: &str, scope: &str, draft: &Draft, place: Option<(&str, Place)>) -> Result<Written> {
        let mut olds = Vec::new();
        for o in old {
            let (rid, _, _) = self.rid_of(o)?.ok_or_else(|| Error::NotFound(format!("record {o:?}")))?;
            let status: String = self.tx.prepare_cached("SELECT status FROM records WHERE rid = ?1")?.query_row([rid], |r| r.get(0))?;
            if status != "active" {
                return Err(Error::InvalidArgument(format!("record {o:?} is already {status}")));
            }
            olds.push(rid);
        }
        let w = self.create(key, kind, sub, scope, draft, place)?;
        let (new_rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::Db("new record vanished".into()))?;
        let time = now();
        for rid in &olds {
            self.tx
                .prepare_cached("INSERT INTO supersedes(new_rid, old_rid, time, reason) VALUES(?1, ?2, ?3, ?4)")?
                .execute(params![new_rid, rid, time, draft.reason])?;
            self.tx.prepare_cached("UPDATE records SET status = 'superseded' WHERE rid = ?1")?.execute([rid])?;
        }
        let line = json::object(128, |w| {
            w.field("op", "supersede").field("key", key).field("old", &old.to_vec()).field("time", &time);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(w)
    }

    /// Marks an existing record superseded by another existing one, creating
    /// nothing: both records are already in the store (a sitting's answer, or
    /// `--supersedes` on an item that came in through a sync). Its log line is
    /// the one [`Writer::supersede`] writes plus the reason (no version holds
    /// it here), so replay reads both the same.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key, [`Error::InvalidArgument`] for
    /// a record marked over itself, an old record that is not active, or a
    /// successor already replaced by the old record; [`Error::Db`].
    pub fn mark_superseded(&mut self, old: &str, new: &str, reason: &str) -> Result<()> {
        if old == new {
            return Err(Error::InvalidArgument(format!("record {old:?} cannot supersede itself")));
        }
        let (old_rid, _, _) = self.rid_of(old)?.ok_or_else(|| Error::NotFound(format!("record {old:?}")))?;
        let (new_rid, _, _) = self.rid_of(new)?.ok_or_else(|| Error::NotFound(format!("record {new:?}")))?;
        let status: String = self.tx.prepare_cached("SELECT status FROM records WHERE rid = ?1")?.query_row([old_rid], |r| r.get(0))?;
        if status != "active" {
            return Err(Error::InvalidArgument(format!("record {old:?} is already {status}")));
        }
        // A successor that already leads back to the old record would leave
        // both superseded with no live ruling, gone from query recall.
        let mut at = new_rid;
        let sql = "SELECT s.new_rid FROM supersedes s JOIN records r ON r.rid = s.old_rid WHERE s.old_rid = ?1 AND r.status = 'superseded' ORDER BY s.time DESC, s.rowid DESC LIMIT 1";
        while let Some(next) = self.tx.prepare_cached(sql)?.query_row([at], |r| r.get::<_, i64>(0)).optional()? {
            if next == old_rid {
                return Err(Error::InvalidArgument(format!("record {new:?} is already replaced by {old:?}")));
            }
            at = next;
        }
        let time = now();
        // An answer changed and back again: the pair's row takes the new time.
        let sql = "INSERT INTO supersedes(new_rid, old_rid, time, reason) VALUES(?1, ?2, ?3, ?4) ON CONFLICT(new_rid, old_rid) DO UPDATE SET time = excluded.time, reason = excluded.reason";
        self.tx.prepare_cached(sql)?.execute(params![new_rid, old_rid, time, reason])?;
        self.tx.prepare_cached("UPDATE records SET status = 'superseded' WHERE rid = ?1")?.execute([old_rid])?;
        let line = json::object(128, |w| {
            w.field("op", "supersede").field("key", new).field("old", &vec![old.to_string()]).field("time", &time).field("reason", reason);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    /// Links a later record to the one it amends: both stay active and both
    /// keep every word (the partial case, which a status cannot express).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidArgument`] for a record linked to itself, and as
    /// [`Writer::add_refs`]. A link already there is left alone.
    pub fn link_amends(&mut self, old: &str, new: &str) -> Result<()> {
        if old == new {
            return Err(Error::InvalidArgument(format!("record {old:?} cannot amend itself")));
        }
        for (from, kind, to) in [(new, rules::AMENDS, old), (old, rules::AMENDED_BY, new)] {
            let (rid, _, _) = self.rid_of(from)?.ok_or_else(|| Error::NotFound(format!("record {from:?}")))?;
            let there = self.tx.prepare_cached("SELECT 1 FROM refs WHERE rid = ?1 AND kind = ?2 AND target = ?3")?.query_row(params![rid, kind, to], |_| Ok(())).optional()?.is_some();
            if !there {
                self.add_refs(from, &[(kind.to_string(), to.to_string())])?;
            }
        }
        Ok(())
    }

    /// Undoes [`Writer::mark_superseded`] when an answer changes: the record
    /// is active again, and the log keeps both steps.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key, [`Error::InvalidArgument`]
    /// for one that is not superseded; [`Error::Db`].
    pub fn unmark_superseded(&mut self, key: &str, reason: &str) -> Result<()> {
        self.set_status(key, "superseded", "active", reason)
    }

    /// Retires a record whose source item is gone: it keeps every version,
    /// leaves every export it was placed in, and stops being recalled by
    /// query (`recall {key}` still answers it).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key, [`Error::InvalidArgument`]
    /// for one that is not active; [`Error::Db`].
    pub fn retire(&mut self, key: &str, reason: &str) -> Result<()> {
        self.set_status(key, "active", "retired", reason)?;
        let (rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        self.tx.prepare_cached("DELETE FROM placement WHERE rid = ?1")?.execute([rid])?;
        self.tx.prepare_cached("INSERT INTO retirements(rid, time, reason) VALUES(?1, ?2, ?3)")?.execute(params![rid, now(), reason])?;
        Ok(())
    }

    /// Makes a retired record active again (its source item came back).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] for an unknown key, [`Error::InvalidArgument`]
    /// for one that is not retired; [`Error::Db`].
    pub fn reactivate(&mut self, key: &str, reason: &str) -> Result<()> {
        self.set_status(key, "retired", "active", reason)
    }

    fn set_status(&mut self, key: &str, from: &str, to: &str, reason: &str) -> Result<()> {
        let (rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        let status: String = self.tx.prepare_cached("SELECT status FROM records WHERE rid = ?1")?.query_row([rid], |r| r.get(0))?;
        if status != from {
            return Err(Error::InvalidArgument(format!("record {key:?} is {status}, not {from}")));
        }
        self.tx.prepare_cached("UPDATE records SET status = ?1 WHERE rid = ?2")?.execute(params![to, rid])?;
        let op = if to == "retired" { "retire" } else { "reactivate" };
        let time = now();
        let line = json::object(128, |w| {
            w.field("op", op).field("key", key).field("time", &time).field("reason", reason);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    /// Places an existing record in an export (a record already there is
    /// left where it is).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`]; [`Error::Db`].
    pub fn place_record(&mut self, export: &str, key: &str, at: Place) -> Result<()> {
        let (rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        let there: Option<i64> = self.tx.prepare_cached("SELECT ord FROM placement WHERE export = ?1 AND rid = ?2")?.query_row(params![export, rid], |r| r.get(0)).optional()?;
        if there.is_some() {
            return Ok(());
        }
        let ord = self.place(export, rid, &at)?;
        let line = json::object(96, |w| {
            w.field("op", "place").field("key", key).field("export", export).field("ord", &ord);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    /// Takes a record out of an export; the record itself is untouched.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`]; [`Error::Db`].
    pub fn unplace_record(&mut self, export: &str, key: &str) -> Result<()> {
        let (rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        self.tx.prepare_cached("DELETE FROM placement WHERE export = ?1 AND rid = ?2")?.execute(params![export, rid])?;
        let line = json::object(96, |w| {
            w.field("op", "unplace").field("key", key).field("export", export);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    /// Adds references from a record (`kind` such as `lane`, `commit`,
    /// `answers`, `prior`).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`], [`Error::Db`].
    pub fn add_refs(&mut self, key: &str, refs: &[(String, String)]) -> Result<()> {
        let (rid, _, _) = self.rid_of(key)?.ok_or_else(|| Error::NotFound(format!("record {key:?}")))?;
        for (k, t) in refs {
            self.tx.prepare_cached("INSERT INTO refs(rid, kind, target) VALUES(?1, ?2, ?3)")?.execute(params![rid, k, t])?;
        }
        if !refs.is_empty() {
            let pairs: Vec<Value> = refs.iter().map(|(k, t)| crate::json!([k, t])).collect();
            let line = json::object(128, |w| {
                w.field("op", "refs").field("key", key).field("refs", &Value::Array(pairs));
            });
            self.log.push_str(&line);
            self.log.push('\n');
        }
        Ok(())
    }

    fn place(&mut self, export: &str, rid: i64, at: &Place) -> Result<i64> {
        let ords: Vec<i64> = {
            let mut st = self.tx.prepare_cached("SELECT ord FROM placement WHERE export = ?1 ORDER BY ord")?;
            let v = st.query_map([export], |r| r.get(0))?.collect::<crate::db::Result<Vec<i64>>>()?;
            v
        };
        let ord = match at {
            Place::End => ords.last().map_or(ORD_STEP, |l| l + ORD_STEP),
            Place::Start => ords.first().map_or(ORD_STEP, |f| f - ORD_STEP),
            Place::After(k) => {
                let (after_rid, _, _) = self.rid_of(k)?.ok_or_else(|| Error::NotFound(format!("record {k:?}")))?;
                let a: i64 = self
                    .tx
                    .prepare_cached("SELECT ord FROM placement WHERE export = ?1 AND rid = ?2")?
                    .query_row(params![export, after_rid], |r| r.get(0))
                    .optional()?
                    .ok_or_else(|| Error::NotFound(format!("record {k:?} is not in export {export:?}")))?;
                let next = ords.iter().copied().find(|o| *o > a);
                match next {
                    None => a + ORD_STEP,
                    Some(n) if n - a >= 2 => a + (n - a) / 2,
                    Some(_) => {
                        // No gap left: respace the whole export, then retry.
                        self.respace(export)?;
                        return self.place(export, rid, at);
                    }
                }
            }
        };
        self.tx.prepare_cached("INSERT INTO placement(export, ord, rid) VALUES(?1, ?2, ?3)")?.execute(params![export, ord, rid])?;
        Ok(ord)
    }

    fn respace(&mut self, export: &str) -> Result<()> {
        let rows: Vec<(i64, i64)> = {
            let mut st = self.tx.prepare_cached("SELECT ord, rid FROM placement WHERE export = ?1 ORDER BY ord")?;
            let v = st.query_map([export], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<crate::db::Result<Vec<_>>>()?;
            v
        };
        self.tx.prepare_cached("DELETE FROM placement WHERE export = ?1")?.execute([export])?;
        for (i, (_, rid)) in rows.iter().enumerate() {
            self.tx.prepare_cached("INSERT INTO placement(export, ord, rid) VALUES(?1, ?2, ?3)")?.execute(params![export, (i as i64 + 1) * ORD_STEP, rid])?;
        }
        let line = json::object(64, |w| {
            w.field("op", "respace").field("export", export);
        });
        self.log.push_str(&line);
        self.log.push('\n');
        Ok(())
    }

    /// A record's head as this batch sees it.
    ///
    /// # Errors
    ///
    /// `QueryReturnedNoRows` for an unknown key.
    pub fn head(&self, key: &str) -> crate::db::Result<Head> {
        self.tx.prepare_cached(&format!("{HEAD_SQL} WHERE r.key = ?1"))?.query_row([key], head_row)
    }

    /// The exports a record is placed in, as this batch sees them.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn exports_of(&self, key: &str) -> Result<Vec<String>> {
        let mut st = self.tx.prepare_cached("SELECT DISTINCT p.export FROM placement p JOIN records r ON r.rid = p.rid WHERE r.key = ?1")?;
        let rows = st.query_map([key], |r| r.get(0))?.collect::<crate::db::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// The next free key `<prefix><n>` inside this batch.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn next_key(&self, prefix: &str, width: usize) -> Result<String> {
        next_key(&self.tx, prefix, width)
    }

    /// [`MemoryStore::active_entries_since_no_body`] as this batch sees
    /// them, under its write lock.
    ///
    /// # Errors
    ///
    /// [`Error::Db`].
    pub fn active_entries_since_no_body(&self, sub: &str, since: &str) -> Result<Vec<Head>> {
        entries_since_on(&self.tx, sub, since)
    }

    #[allow(clippy::too_many_arguments)]
    fn journal_line(&mut self, op: &str, key: &str, kind: &str, sub: &str, scope: &str, seq: i64, sha: &str, d: &Draft, placed: Value, _extra: &[()]) {
        let mut line = String::with_capacity(d.body.len() + 256);
        let mut w = json::ObjectWriter::new(&mut line);
        w.field("op", op)
            .field("key", key)
            .field("kind", kind)
            .field("sub", sub)
            .field("scope", scope)
            .field("seq", &seq)
            .field("sha", sha)
            .field("title", &d.title)
            .field("meta", &d.meta)
            .field("body", &d.body)
            .field("reason", &d.reason)
            .field("author", &d.author);
        if !placed.is_null() {
            w.field("place", &placed);
        }
        w.end();
        self.log.push_str(&line);
        self.log.push('\n');
    }

    /// Appends the batch's lines to the `.jsonl` copy and syncs it, then
    /// commits, all under the batch's write lock: the copy holds the lines
    /// in commit order, and a crash between the append and the commit
    /// leaves only lines past the recorded end, which the next batch cuts
    /// off (see [`MemoryStore::writer`]). A crash after the commit leaves
    /// nothing to repair.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] if the copy cannot be appended, or [`Error::Db`] if the
    /// commit fails; either way nothing is committed and the copy is cut
    /// back to where it was.
    pub fn commit(self) -> Result<()> {
        let Writer { tx, log, jsonl, .. } = self;
        if log.is_empty() || jsonl.as_os_str().is_empty() {
            tx.commit()?;
            return Ok(());
        }
        let mut f = OpenOptions::new().create(true).append(true).open(&jsonl)?;
        let before = f.metadata()?.len();
        let end = before + log.len() as u64;
        tx.prepare_cached("INSERT INTO mem_meta(key, value) VALUES('jsonl_end', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?.execute([end.to_string()])?;
        let cut_back = |f: &std::fs::File| {
            let _ = f.set_len(before);
        };
        if let Err(e) = f.write_all(log.as_bytes()).and_then(|()| f.sync_data()) {
            cut_back(&f);
            return Err(e.into());
        }
        if let Err(e) = tx.commit() {
            cut_back(&f);
            return Err(e.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod skew_tests {
    use super::*;

    /// A fresh folder under the temp dir.
    fn dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
        let d = std::env::temp_dir().join(format!("atlas-skew-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A store a newer atlas made: rollback journal (so a WAL switch would
    /// show), version SCHEMA_VERSION + 1, one table with one row, and none of
    /// the tables SCHEMA makes.
    fn newer(path: &Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch(&format!(
            "PRAGMA journal_mode=DELETE; CREATE TABLE future(x TEXT); INSERT INTO future VALUES('kept'); PRAGMA user_version = {};",
            SCHEMA_VERSION + 1
        ))
        .unwrap();
    }

    /// A side-table write (`mem_meta`) on a store a newer atlas upgraded
    /// since this one opened it is refused, and rolled back.
    #[test]
    fn a_side_table_write_checks_the_version_under_the_lock() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(&format!("CREATE TABLE mem_meta(key TEXT PRIMARY KEY, value TEXT); PRAGMA user_version = {};", SCHEMA_VERSION + 1)).unwrap();
        let write = || {
            c.execute("INSERT INTO mem_meta VALUES('k', 'v')", [])?;
            Ok(())
        };
        let e = guarded(&c, Path::new("m"), write).expect_err("refused");
        assert!(e.is_store_too_new(), "{e}");
        assert!(c.is_autocommit());
        c.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};")).unwrap();
        guarded(&c, Path::new("m"), write).unwrap();
        let n: i64 = c.query_row("SELECT COUNT(*) FROM mem_meta", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
    }

    /// `meta_set` (the sync no-op path, the check snapshot time) on a store a
    /// newer atlas upgraded since this one opened it is refused, and writes
    /// nothing; at the current version it writes.
    #[test]
    fn meta_set_checks_the_version_under_the_lock() {
        let store = MemoryStore::in_memory().unwrap();
        store.conn().execute_batch(&format!("PRAGMA user_version = {};", SCHEMA_VERSION + 1)).unwrap();
        let e = store.meta_set("k", "v").expect_err("refused");
        assert!(e.is_store_too_new(), "{e}");
        assert!(store.conn().is_autocommit());
        assert_eq!(store.meta_get("k").unwrap(), None);
        store.conn().execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};")).unwrap();
        store.meta_set("k", "v").unwrap();
        assert_eq!(store.meta_get("k").unwrap().as_deref(), Some("v"));
    }

    /// Everything a refused open must leave as it was.
    fn assert_untouched(path: &Path, bytes: &[u8]) {
        assert_eq!(std::fs::read(path).unwrap(), bytes, "the file is byte for byte the same");
        assert!(!jsonl_path(path).exists(), "no .jsonl copy is begun");
        let mut wal = path.as_os_str().to_owned();
        wal.push("-wal");
        assert!(!Path::new(&wal).exists(), "no WAL file");
        let c = Connection::open_with_flags(path, crate::db::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let v: i64 = c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, SCHEMA_VERSION + 1, "the version is not written back");
        let mode: String = c.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "delete", "the journal mode is not switched");
        let made: i64 = c.query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'records'", [], |r| r.get(0)).unwrap();
        assert_eq!(made, 0, "SCHEMA is not run");
        let rows: i64 = c.query_row("SELECT COUNT(*) FROM future", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1, "the data is not changed");
    }

    fn assert_refusal(e: &Error, path: &Path) {
        let want = Error::StoreTooNew {
            store: "memory store".into(),
            path: path.display().to_string(),
            found: (SCHEMA_VERSION + 1).to_string(),
            supported: SCHEMA_VERSION.to_string(),
        };
        assert_eq!(e, &want);
        let text = e.to_string();
        assert!(text.contains(&format!("schema {}", SCHEMA_VERSION + 1)) && text.contains(&format!("up to schema {SCHEMA_VERSION}")) && text.contains("Update atlas"), "{text}");
    }

    #[test]
    fn an_older_binary_never_opens_or_writes_a_newer_store() {
        let d = dir("newer");
        let path = d.join("memory.sqlite");
        newer(&path);
        let bytes = std::fs::read(&path).unwrap();
        let e = MemoryStore::open(&path).err().expect("a newer store is refused");
        assert_refusal(&e, &path);
        assert_untouched(&path, &bytes);
        // Doctor's read-only look names it, and writes nothing either.
        assert_eq!(store_skew(&path), Some(e));
        assert_untouched(&path, &bytes);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_check_under_the_write_lock_refuses_a_store_upgraded_since_the_first_read() {
        // The race: this binary read an older version, a newer binary then
        // upgraded the store, and this one takes the write lock. The step
        // under the lock reads the version again and refuses.
        let d = dir("race");
        let path = d.join("memory.sqlite");
        newer(&path);
        let bytes = std::fs::read(&path).unwrap();
        let conn = Connection::open(&path).unwrap();
        let e = make_schema(&conn, &path).unwrap_err();
        assert_refusal(&e, &path);
        assert!(conn.is_autocommit(), "the transaction is rolled back");
        drop(conn);
        assert_untouched(&path, &bytes);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_open_store_stops_writing_once_a_newer_binary_upgrades_it() {
        // A session opened the store; a newer atlas then upgraded it. The
        // session's next write transaction reads the version again and is
        // refused, with nothing written.
        let d = dir("running");
        let path = d.join("memory.sqlite");
        let mut store = MemoryStore::open(&path).unwrap();
        drop(store.writer().unwrap());
        Connection::open(&path).unwrap().execute_batch(&format!("PRAGMA user_version = {};", SCHEMA_VERSION + 1)).unwrap();
        let e = store.writer().err().expect("refused");
        assert_refusal(&e, &path);
        assert!(store.conn().is_autocommit(), "rolled back");
        drop(store);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fresh_current_and_older_stores_open() {
        let d = dir("ladder");
        let version = |p: &Path| -> i64 { Connection::open(p).unwrap().query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap() };
        let has_records = |p: &Path| -> bool {
            Connection::open(p).unwrap().query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'records'", [], |r| r.get::<_, i64>(0)).unwrap() == 1
        };
        // Fresh: the schema is made and the version set.
        let fresh = d.join("fresh.sqlite");
        drop(MemoryStore::open(&fresh).unwrap());
        assert_eq!(version(&fresh), SCHEMA_VERSION);
        assert!(has_records(&fresh));
        assert_eq!(store_skew(&fresh), None);
        // Current: opens as it is.
        drop(MemoryStore::open(&fresh).unwrap());
        assert_eq!(version(&fresh), SCHEMA_VERSION);
        // Older: migrated up, its rows kept.
        let older = d.join("older.sqlite");
        Connection::open(&older).unwrap().execute_batch("CREATE TABLE past(x TEXT); INSERT INTO past VALUES('kept'); PRAGMA user_version = 1;").unwrap();
        drop(MemoryStore::open(&older).unwrap());
        assert_eq!(version(&older), SCHEMA_VERSION);
        assert!(has_records(&older));
        let rows: i64 = Connection::open(&older).unwrap().query_row("SELECT COUNT(*) FROM past", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        // A missing file is not created by the read-only look.
        let missing = d.join("missing.sqlite");
        assert_eq!(store_skew(&missing), None);
        assert!(!missing.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// The upgrade from schema 2 to 3, against v2 fixtures built by the v2
/// schema text (pinned below) and the real write paths. Never a live store.
#[cfg(test)]
mod upgrade_tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The child test the kill test starts, and its inputs.
    const CHILD: &str = "memory::upgrade_tests::migration_killed_child";
    const CHILD_STORE: &str = "ATLAS_TEST_MIGRATE_STORE";
    const CHILD_STEP: &str = "ATLAS_TEST_MIGRATE_ABORT_AT";

    fn dir(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().subsec_nanos();
        let d = std::env::temp_dir().join(format!("atlas-upgrade-{tag}-{}-{n}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A store as an atlas at schema 2 leaves it: WAL, [`SCHEMA`] (the v2
    /// text, unchanged), the vectors table, version 2, and rows in every
    /// table, written through the store's own write paths where it has them.
    fn v2_fixture(path: &Path) {
        let conn = Connection::open(path).unwrap();
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(vectors::SCHEMA).unwrap();
        conn.execute_batch("PRAGMA user_version = 2;").unwrap();
        let jsonl = jsonl_path(path);
        record_jsonl_end(&conn, path, &jsonl).unwrap();
        let mut s = MemoryStore { conn, path: path.to_path_buf(), jsonl, vocab: Default::default(), migrated: None };
        let d = |t: &str| Draft {
            title: t.into(),
            meta: format!("type: {t}"),
            body: format!("{t} body text"),
            reason: "fixture".into(),
            author: "test".into(),
            client: "test".into(),
            ..Draft::default()
        };
        let mut w = s.writer().unwrap();
        w.create("alpha", "memory", "feedback", "", &d("alpha"), Some(("mem", Place::End))).unwrap();
        w.create("beta", "memory", "", "", &d("beta"), Some(("mem", Place::End))).unwrap();
        w.create("journal:L:0001", "journal", "decision", "L", &d("one"), None).unwrap();
        w.create("journal:L:0002", "journal", "question", "L", &d("two"), None).unwrap();
        w.revise("alpha", None, &d("alpha two")).unwrap();
        w.supersede(&["beta".to_string()], "gamma", "memory", "", "", &d("gamma"), None).unwrap();
        w.retire("journal:L:0001", "fixture").unwrap();
        w.add_refs("journal:L:0002", &[("answers".into(), "journal:L:0001".into())]).unwrap();
        w.commit().unwrap();
        s.meta_set("fixture", "v2").unwrap();
        s.conn.execute("INSERT INTO export_files VALUES('mem', 'alpha.md', 'abc', '2026-01-01T00:00:00.000Z')", []).unwrap();
        s.conn.execute("INSERT INTO rec_vec VALUES('model', 'abc', x'00010203')", []).unwrap();
        let empty: Vec<String> = digest(&s.conn).into_iter().filter(|(_, (n, _))| *n == 0).map(|(t, _)| t).collect();
        assert!(empty.is_empty(), "every table of the fixture holds rows: {empty:?} do not");
    }

    /// Every real table (virtual ones are read through their shadow tables):
    /// its row count and a SHA-256 over its rows, sorted.
    fn digest(c: &Connection) -> BTreeMap<String, (usize, String)> {
        let mut st =
            c.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND sql NOT LIKE 'CREATE VIRTUAL%' ORDER BY name").unwrap();
        let names: Vec<String> = st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        let mut out = BTreeMap::new();
        for t in names {
            let mut q = c.prepare(&format!("SELECT * FROM \"{t}\"")).unwrap();
            let n = q.column_count();
            let mut rows: Vec<String> = q
                .query_map([], |r| Ok((0..n).map(|i| format!("{:?}", r.get_ref(i).unwrap())).collect::<Vec<_>>().join("\u{1f}")))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows.sort();
            out.insert(t, (rows.len(), crate::sha256::hex(rows.join("\u{1e}").as_bytes())));
        }
        out
    }

    /// The schema objects, sorted.
    fn master(c: &Connection) -> Vec<(String, String, Option<String>)> {
        let mut st = c.prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name").unwrap();
        let v = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|r| r.unwrap()).collect();
        v
    }

    fn version(c: &Connection) -> i64 {
        c.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap()
    }

    /// The state a check compares: version, schema objects, table digests.
    type State = (i64, Vec<(String, String, Option<String>)>, BTreeMap<String, (usize, String)>);

    fn state(path: &Path) -> State {
        let c = Connection::open(path).unwrap();
        c.busy_timeout(BUSY_TIMEOUT).unwrap();
        (version(&c), master(&c), digest(&c))
    }

    /// The statements a migration from 2 runs ([`migrate`] numbers them from 1).
    fn statements() -> usize {
        let c = Connection::open_in_memory().unwrap();
        let mut n = 0;
        for p in schema_parts() {
            crate::db::execute_each(&c, p, || -> crate::Result<()> {
                n += 1;
                Ok(())
            })
            .unwrap();
        }
        n
    }

    /// After a v2 store took the upgrade: version 3, every v2 object and row
    /// exactly as before, and the ledger table there and empty.
    fn assert_upgraded(path: &Path, before: &State) {
        let (v, m, d) = state(path);
        assert_eq!(v, SCHEMA_VERSION);
        for o in &before.1 {
            assert!(m.contains(o), "{o:?} is kept as it was");
        }
        for (t, x) in &before.2 {
            assert_eq!(d.get(t), Some(x), "table {t}: row count and checksum");
        }
        assert_eq!(d.get("worktree_owners").map(|x| x.0), Some(0), "the ledger is made, empty");
        assert_eq!(d.len(), before.2.len() + 1, "one table is added and no other");
    }

    /// The v2 text the fixtures are built from is the text atlas shipped at
    /// schema 2 (origin/main 5789f958, line endings aside): a later schema
    /// change is a new schema part and a version bump, never an edit here.
    #[test]
    fn the_v2_schema_text_is_the_one_atlas_shipped() {
        assert_eq!(
            crate::sha256::hex(SCHEMA.replace('\r', "").as_bytes()),
            "b68c975c6062c3344aa89b15e311c8c70ee8b4a679c26abdf95df7843a21dd37"
        );
    }

    #[test]
    fn a_v2_store_takes_the_upgrade_with_every_row_kept_and_a_copy_beside_it() {
        let d = dir("v2");
        let path = d.join("memory.sqlite");
        v2_fixture(&path);
        let before = state(&path);
        assert_eq!(before.0, 2);
        let s = MemoryStore::open(&path).unwrap();
        let bak = d.join("memory.sqlite.v2.bak");
        assert_eq!(s.migrated(), Some(&Migrated { from: 2, backup: Some(bak.clone()) }));
        // The store still reads, and the ledger is there.
        assert_eq!(s.head("alpha").unwrap().unwrap().title, "alpha two");
        assert_eq!(crate::worktree_ledger::open_rows(s.conn()).unwrap(), []);
        drop(s);
        assert_upgraded(&path, &before);
        // The copy is the v2 store as it was.
        assert_eq!(state(&bak), before, "the copy is the store before the upgrade");
        assert!(!d.join("memory.sqlite.v2.bak.tmp").exists());
        // A binary built for schema 2 refuses the upgraded store, by design.
        assert!(state(&path).0 > 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn opening_a_v3_store_again_changes_nothing() {
        let d = dir("again");
        let path = d.join("memory.sqlite");
        v2_fixture(&path);
        drop(MemoryStore::open(&path).unwrap());
        let bak = backup_path(&path, 2);
        let bak_bytes = std::fs::read(&bak).unwrap();
        let first = state(&path);
        for _ in 0..3 {
            let s = MemoryStore::open(&path).unwrap();
            assert_eq!(s.migrated(), None);
            drop(s);
            assert_eq!(state(&path), first, "version, schema and every row unchanged");
        }
        assert_eq!(std::fs::read(&bak).unwrap(), bak_bytes, "no second copy is taken");
        assert_eq!(
            std::fs::read_dir(&d).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains(".bak")).count(),
            1
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_error_after_any_statement_leaves_a_v2_store_and_the_next_open_migrates() {
        let n = statements();
        assert!(n > 20, "{n} statements");
        // 0: after the copy; 1..=n: after each statement; n + 1: after the version write.
        for k in 0..=n + 1 {
            let d = dir("fail");
            let path = d.join("memory.sqlite");
            v2_fixture(&path);
            let before = state(&path);
            let conn = Connection::open(&path).unwrap();
            conn.busy_timeout(BUSY_TIMEOUT).unwrap();
            let e = make_schema_with(&conn, &path, &mut |s| {
                if s == k {
                    Err(Error::InvalidArgument(format!("injected at {s}")))
                } else {
                    Ok(())
                }
            })
            .expect_err("the failpoint fails it");
            assert_eq!(e, Error::InvalidArgument(format!("injected at {k}")));
            assert!(conn.is_autocommit(), "step {k}: rolled back");
            drop(conn);
            assert_eq!(state(&path), before, "step {k}: the store is the v2 store, every row and object as it was");
            let s = MemoryStore::open(&path).unwrap();
            assert_eq!(s.migrated().map(|m| m.from), Some(2), "step {k}: the next open retries");
            drop(s);
            assert_upgraded(&path, &before);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// The process the kill test starts: migrates the store it is given and
    /// aborts the process at the step it is given. Without its inputs (a
    /// normal test run) it does nothing.
    #[test]
    fn migration_killed_child() {
        let (Ok(p), Ok(k)) = (std::env::var(CHILD_STORE), std::env::var(CHILD_STEP)) else { return };
        let k: usize = k.parse().unwrap();
        let path = PathBuf::from(p);
        let conn = Connection::open(&path).unwrap();
        conn.busy_timeout(BUSY_TIMEOUT).unwrap();
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)).unwrap();
        let r = make_schema_with(&conn, &path, &mut |s| {
            if s == k {
                std::process::abort();
            }
            Ok(())
        });
        panic!("step {k} was never reached: {r:?}");
    }

    #[test]
    fn a_process_killed_at_any_step_leaves_a_v2_store_and_the_next_open_migrates() {
        let exe = std::env::current_exe().unwrap();
        let n = statements();
        for k in 0..=n + 1 {
            let d = dir("kill");
            let path = d.join("memory.sqlite");
            v2_fixture(&path);
            let before = state(&path);
            let out = std::process::Command::new(&exe)
                .args(["--exact", CHILD, "--nocapture", "--test-threads=1"])
                .env(CHILD_STORE, &path)
                .env(CHILD_STEP, k.to_string())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(!out.status.success(), "step {k}: the child is killed: {text}");
            assert!(
                !text.contains("never reached") && text.contains("running 1 test"),
                "step {k}: the child ran and was killed at its step: {text}"
            );
            assert_eq!(state(&path), before, "step {k}: the killed migration left the v2 store");
            let s = MemoryStore::open(&path).unwrap();
            assert_eq!(s.migrated().map(|m| m.from), Some(2), "step {k}: the next open retries");
            drop(s);
            assert_upgraded(&path, &before);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn opens_racing_on_a_v2_store_migrate_it_once() {
        for round in 0..6 {
            let d = dir("race");
            let path = d.join("memory.sqlite");
            v2_fixture(&path);
            let before = state(&path);
            let gate = std::sync::Arc::new(std::sync::Barrier::new(3));
            let hs: Vec<_> = (0..3)
                .map(|_| {
                    let (gate, path) = (gate.clone(), path.clone());
                    std::thread::spawn(move || {
                        gate.wait();
                        let s = MemoryStore::open(&path).unwrap();
                        assert_eq!(version(s.conn()), SCHEMA_VERSION, "each opener sees v3");
                        s.migrated().cloned()
                    })
                })
                .collect();
            let got: Vec<Option<Migrated>> = hs.into_iter().map(|h| h.join().unwrap()).collect();
            assert_eq!(got.iter().filter(|m| m.is_some()).count(), 1, "round {round}: exactly one migrates: {got:?}");
            assert_upgraded(&path, &before);
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn no_copy_means_no_migration() {
        let d = dir("nocopy");
        let path = d.join("memory.sqlite");
        v2_fixture(&path);
        let before = state(&path);
        // The copy cannot be put in place: a folder holds its name.
        let bak = backup_path(&path, 2);
        std::fs::create_dir_all(bak.join("in-the-way")).unwrap();
        assert!(MemoryStore::open(&path).is_err());
        assert_eq!(state(&path), before, "the v2 store is untouched");
        std::fs::remove_dir_all(&bak).unwrap();
        drop(MemoryStore::open(&path).unwrap());
        assert_upgraded(&path, &before);
        let _ = std::fs::remove_dir_all(&d);
    }
}
