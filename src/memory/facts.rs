//! A lane's fact store (journal:ATLAS-V03:0528): one record per thing a
//! builder asks about, keyed `fact:<LANE>/<topic>`, whose text is the
//! current answer, in the entry's own words, with the `key@hash` it comes
//! from and the one it replaced. A later entry on the same topic writes a
//! new version of the same record, so a lookup never returns a replaced
//! answer and the history stays in the record's versions.
//!
//! ```text
//! fact:FIRE-LOOK/q-s v2
//! "use the measured Q-S, not the table"
//! ref: journal:FIRE-LOOK:0061@0c1d2e3f4a5b
//! replaces: journal:FIRE-LOOK:0044@9a1c0b2d3e4f
//! ```
//!
//! Written when a journal entry or handoff carries a `fact: TOPIC` meta
//! line ([`topic_of_meta`]); an agent reads one with
//! `recall key=fact:LANE/TOPIC`. Experimental: nothing reads the records
//! at a launch. Only the lane cache eval's arm E lists the topics
//! ([`key_list`]), and it scored below today's Binding
//! (docs/design/lane-cache.md, arm E), so the Binding does not carry them.

use crate::error::Result;
use crate::memory::{Draft, Head, MemoryStore, Writer};

/// The record kind.
pub const KIND: &str = "fact";
/// Hex characters of a ref's hash.
const SHA_CHARS: usize = 12;
/// The longest topic, in characters.
pub const TOPIC_CHARS: usize = 48;

/// The fact record's key for `topic` on `lane`.
pub fn key(lane: &str, topic: &str) -> String {
    format!("fact:{lane}/{topic}")
}

/// A topic as stored: lowercase, runs of anything but letters, digits,
/// `#`, `.` and `/` made one `-`, at most [`TOPIC_CHARS`]. `None` when
/// nothing is left.
pub fn topic(raw: &str) -> Option<String> {
    let mut t = String::new();
    for c in raw.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || matches!(c, '#' | '.' | '/') {
            t.push(c);
        } else if !t.is_empty() && !t.ends_with('-') {
            t.push('-');
        }
    }
    let t: String = t.trim_matches(['-', '/', '.']).chars().take(TOPIC_CHARS).collect();
    let t = t.trim_end_matches(['-', '/', '.']).to_string();
    (!t.is_empty()).then_some(t)
}

/// The topic a `fact: TOPIC` meta line names.
pub fn topic_of_meta(meta: &str) -> Option<String> {
    meta.lines().find_map(|l| l.trim().strip_prefix("fact:")).and_then(topic)
}

/// `key@sha12`.
pub fn reference(h: &Head) -> String {
    format!("{}@{}", h.key, h.sha.get(..SHA_CHARS).unwrap_or(&h.sha))
}

/// The answer an entry gives: the first quoted span of two words or more
/// (the owner's own words) when there is one, else its title; one line.
pub fn answer(h: &Head) -> String {
    let words = quoted(&h.body).unwrap_or_else(|| h.title.clone());
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quoted(body: &str) -> Option<String> {
    let mut rest = body;
    while let Some(open) = rest.find(['"', '\u{201c}']) {
        let after = &rest[open + rest[open..].chars().next().map_or(1, char::len_utf8)..];
        let close = after.find(['"', '\u{201d}'])?;
        let span = &after[..close];
        if span.split_whitespace().count() >= 2 {
            return Some(format!("\"{}\"", span.split_whitespace().collect::<Vec<_>>().join(" ")));
        }
        rest = &after[close + after[close..].chars().next().map_or(1, char::len_utf8)..];
    }
    None
}

/// The `ref:` line of a fact record's text.
pub fn ref_of(body: &str) -> Option<&str> {
    body.lines().find_map(|l| l.strip_prefix("ref: "))
}

/// Writes `entry` as the current answer on `topic` in `lane`: a new record,
/// or a new version of the topic's record naming the ref it replaces. The
/// same entry written twice changes nothing.
///
/// # Errors
///
/// A store error.
pub fn set(w: &mut Writer<'_>, lane: &str, topic: &str, entry: &Head, author: &str) -> Result<()> {
    let k = key(lane, topic);
    let now = reference(entry);
    let prior = w.head(&k).ok();
    let was = prior.as_ref().and_then(|p| ref_of(&p.body).map(str::to_string));
    if was.as_deref() == Some(now.as_str()) {
        return Ok(());
    }
    let mut body = format!("{}\nref: {now}\n", answer(entry));
    if let Some(was) = &was {
        body.push_str(&format!("replaces: {was}\n"));
    }
    let draft = Draft {
        title: topic.to_string(),
        body,
        reason: format!("fact from {}", entry.key),
        author: author.to_string(),
        ..Draft::default()
    };
    if prior.is_some() {
        w.revise(&k, None, &draft)?;
    } else {
        w.create(&k, KIND, "", lane, &draft, None)?;
    }
    Ok(())
}

/// The lane's topics, sorted.
///
/// # Errors
///
/// [`crate::Error::Db`].
pub fn topics(store: &MemoryStore, lane: &str) -> Result<Vec<String>> {
    let mut t: Vec<String> = store.heads(Some(KIND), Some(lane))?.into_iter().filter(|h| h.status == "active").map(|h| h.title).collect();
    t.sort();
    t.dedup();
    Ok(t)
}

/// One line naming the lane's topics within `max_chars`, the rest counted:
/// `facts (recall key=fact:L/TOPIC): a, b, c; +4 more: recall query=... scope=L kind=fact`.
/// `None` for a lane with none. Used by the lane cache eval's arm E only;
/// no launch carries it.
///
/// # Errors
///
/// [`crate::Error::Db`].
pub fn key_list(store: &MemoryStore, lane: &str, max_chars: usize) -> Result<Option<String>> {
    let all = topics(store, lane)?;
    if all.is_empty() {
        return Ok(None);
    }
    let mut line = format!("facts (recall key=fact:{lane}/TOPIC):");
    let mut shown = 0;
    for (i, t) in all.iter().enumerate() {
        let sep = if i == 0 { " " } else { ", " };
        if line.chars().count() + sep.len() + t.chars().count() > max_chars {
            break;
        }
        line.push_str(sep);
        line.push_str(t);
        shown += 1;
    }
    if shown < all.len() {
        line.push_str(&format!("; +{} more: recall kind=fact scope={lane} query=...", all.len() - shown));
    }
    line.push('\n');
    Ok(Some(line))
}
