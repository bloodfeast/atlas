//! The RICHER-BINDING arms of `cargo xtask lane-cache-eval`
//! (journal:ATLAS-V03:0526-0528): arm B's lane block rebuilt part by part
//! for the ablation, and arm D (recall alone).
//!
//! Arm B as measured on #459's branch (`src/lane_cache.rs::render`, since
//! dropped), rebuilt here from the store's public reads so that each part
//! can be left out: `rule` (the kind's standing rule), `handoff`, `rulings`
//! (every live ruling, newest first, up to 40), `tags` (the `replaces KEY`
//! tag on a ruling that took over a superseded one), `open` (open
//! questions, up to 12). `hits` is the recall hits every arm carries.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use atlas::memory::{Head, MemoryStore};

/// The parts of arm B's material an ablation can drop.
pub const PARTS: [&str; 6] = ["rule", "handoff", "rulings", "tags", "open", "hits"];

const SHA_CHARS: usize = 12;
const LINE_CHARS: usize = 160;
const BLOCK_DECISIONS: usize = 40;
const BLOCK_OPEN: usize = 12;
const HANDOFF_CHARS: usize = 1200;
const RULE_CHARS: usize = 2400;

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sha12(h: &Head) -> &str {
    h.sha.get(..SHA_CHARS).unwrap_or(&h.sha)
}

fn clip(s: &str, n: usize) -> String {
    let one = one_line(s);
    if one.chars().count() <= n {
        return one;
    }
    format!("{}...", one.chars().take(n).collect::<String>())
}

/// `<lead><key>@<sha12>: <text>[ [tag]...]`, the text cut to keep the line
/// within 160 characters, as the Binding writes its lines.
fn line(lead: &str, h: &Head, text: &str, tags: &[String]) -> String {
    let head = format!("{lead}{}@{}: ", h.key, sha12(h));
    let tail: String = tags.iter().map(|t| format!(" [{t}]")).collect();
    let room = LINE_CHARS.saturating_sub(head.chars().count() + tail.chars().count());
    let text = one_line(text);
    let text = if text.chars().count() <= room {
        text
    } else {
        format!("{}...", text.chars().take(room.saturating_sub(3)).collect::<String>().trim_end())
    };
    format!("{head}{text}{tail}\n")
}

/// The first span in straight or curly double quotes of two words or more.
fn first_quote(body: &str) -> Option<String> {
    let mut rest = body;
    while let Some(open) = rest.find(['"', '\u{201c}']) {
        let after = &rest[open + rest[open..].chars().next().map_or(1, char::len_utf8)..];
        let close = after.find(['"', '\u{201d}'])?;
        let span = one_line(&after[..close]);
        if span.split(' ').count() >= 2 {
            return Some(format!("\"{span}\""));
        }
        rest = &after[close + after[close..].chars().next().map_or(1, char::len_utf8)..];
    }
    None
}

/// A ruling's text as the Binding writes it.
fn ruling_text(h: &Head) -> String {
    if atlas::memory::rules::managed_kind(&h.kind) {
        return atlas::memory::rules::headline(h);
    }
    first_quote(&h.body).unwrap_or_else(|| atlas::hooks::pointer_title(h))
}

/// The lane's live rulings with their `replaces KEY` tags, newest first.
pub fn rulings(store: &MemoryStore, lane: &str, all: &[Head]) -> Result<Vec<(Head, Vec<String>)>, String> {
    let e = |e: atlas::Error| e.to_string();
    let mut found: Vec<Head> = all.iter().filter(|h| h.kind == "journal" && h.sub == "decision").cloned().collect();
    found.extend(store.heads(Some("rule"), Some(lane)).map_err(e)?);
    found.extend(store.heads(Some("decision"), Some(lane)).map_err(e)?);
    let mut live: BTreeMap<String, (Head, BTreeSet<String>)> = BTreeMap::new();
    for h in found {
        let (now, tag) = match h.status.as_str() {
            "active" => (h, None),
            "superseded" => match atlas::memory::rules::live_of(store, &h.key).map_err(e)? {
                Some(now) => (now, Some(format!("replaces {}", h.key))),
                None => continue,
            },
            _ => continue,
        };
        live.entry(now.key.clone()).or_insert_with(|| (now, BTreeSet::new())).1.extend(tag);
    }
    let mut out: Vec<(Head, Vec<String>)> = live.into_values().map(|(h, t)| (h, t.into_iter().collect())).collect();
    out.sort_by(|(a, _), (b, _)| b.time.cmp(&a.time).then_with(|| a.key.cmp(&b.key)));
    Ok(out)
}

/// The lane's newest handoff (an active one before a superseded one).
pub fn newest_handoff(all: &[Head]) -> Option<&Head> {
    all.iter().filter(|h| h.kind == "handoff").max_by(|a, b| (a.status == "active", &a.time).cmp(&(b.status == "active", &b.time)))
}

/// The lane's open questions, newest first.
pub fn open_questions<'a>(store: &MemoryStore, lane: &str, all: &'a [Head]) -> Result<Vec<&'a Head>, String> {
    let open: HashSet<String> = store
        .open_questions()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|(l, _, _)| atlas::lanes::in_lane(l, lane))
        .map(|(_, k, _)| k)
        .collect();
    let mut qs: Vec<&Head> = all.iter().filter(|h| h.kind == "journal" && h.sub == "question" && open.contains(&h.key)).collect();
    qs.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.key.cmp(&b.key)));
    Ok(qs)
}

/// Arm B's lane block without the parts in `drop`.
///
/// # Errors
///
/// A store error.
pub fn b_block(store: &MemoryStore, lane: &str, drop: &[&str]) -> Result<String, String> {
    let e = |e: atlas::Error| e.to_string();
    let all = store.lane_family(lane).map_err(e)?;
    let keep = |p: &str| !drop.contains(&p);
    let mut t = format!("atlas lane block: lane {lane}, kind builder (byte-stable; rebuilt on lane events; recall KEY for full text)\n");
    if keep("rule") {
        if let Some(r) = store.head("agent-kind:builder").map_err(e)?.filter(|r| r.status == "active") {
            t.push_str(&format!("rule: {}@{}: {}\n", r.key, sha12(&r), clip(&r.body, RULE_CHARS)));
        }
    }
    if keep("handoff") {
        if let Some(h) = newest_handoff(&all).filter(|h| h.status == "active") {
            t.push_str(&format!("handoff: {}@{}: {}\n  {}\n", h.key, sha12(h), clip(&h.title, 160), clip(&h.body, HANDOFF_CHARS)));
        }
    }
    if keep("rulings") {
        let rs = rulings(store, lane, &all)?;
        if !rs.is_empty() {
            t.push_str("rulings (live, newest first):\n");
        }
        for (h, tags) in rs.iter().take(BLOCK_DECISIONS) {
            let tags: &[String] = if keep("tags") { tags } else { &[] };
            t.push_str(&line("- ", h, &ruling_text(h), tags));
        }
        if rs.len() > BLOCK_DECISIONS {
            t.push_str(&format!("+{} older rulings: recall lane={lane}\n", rs.len() - BLOCK_DECISIONS));
        }
    }
    if keep("open") {
        for h in open_questions(store, lane, &all)?.iter().take(BLOCK_OPEN) {
            t.push_str(&line("open: ", h, &atlas::hooks::pointer_title(h), &[]));
        }
    }
    Ok(t)
}

/// A tool server over the config's store and index, never rescanned, for
/// arm D's `recall` calls.
///
/// # Errors
///
/// A config or store error.
pub fn server(config: &std::path::Path) -> Result<atlas::tools::Server, String> {
    let c = atlas::config::Config::load(config).map_err(|e| format!("{}: {e}", config.display()))?;
    let db = c.db.clone().ok_or("the config names no db")?;
    let vaults: Vec<(String, std::path::PathBuf)> = c.vaults.iter().map(|v| (v.name.clone(), v.path.clone())).collect();
    let mut setup = atlas::store::AtlasSetup::from_config(&c).map_err(|e| e.to_string())?;
    setup.watch = false;
    let store =
        atlas::paths::Vaults::new(&vaults).and_then(|v| atlas::store::Store::open_with(&db, v, setup)).map_err(|e| e.to_string())?;
    let mut server = atlas::tools::Server::new(store);
    server.set_memory(atlas::memory::settings::Settings::from_config(Some(&c), &db).map_err(|e| e.to_string())?);
    Ok(server)
}

/// The `text` fields of a tool result, joined.
fn texts(v: &atlas::json::Value, out: &mut String) {
    match v {
        atlas::json::Value::Array(a) => a.iter().for_each(|x| texts(x, out)),
        atlas::json::Value::Object(m) => {
            for (k, x) in m {
                match x {
                    atlas::json::Value::String(s) if k == "text" => {
                        out.push_str(s);
                        out.push('\n');
                    }
                    _ => texts(x, out),
                }
            }
        }
        _ => {}
    }
}

/// Arm D's material: what `recall` returns for the question, with the
/// lane as its scope when `scoped`.
///
/// # Errors
///
/// A tool error.
pub fn recall_alone(server: &mut atlas::tools::Server, lane: &str, question: &str, scoped: bool) -> Result<String, String> {
    let args = if scoped { atlas::json!({"query": question, "scope": lane}) } else { atlas::json!({"query": question}) };
    let v = server.call("recall", &args).map_err(|e| format!("recall: {e}"))?;
    let mut t = String::new();
    texts(&v, &mut t);
    Ok(t)
}

/// Words a topic leaves out.
const STOP: &[&str] = &[
    "a", "an", "the", "of", "on", "in", "for", "and", "or", "to", "is", "are", "be", "as", "at", "by", "with", "it", "its", "this", "that",
    "from", "into", "not", "no", "we", "our", "us", "gets", "get", "now", "new",
];

/// A topic from a title: its first four words that are not stop words.
fn slug(title: &str) -> Option<String> {
    // A head naming who and when (`Alex 2026-11-29: ...`) is not the topic.
    let dated = |s: &str| s.split_whitespace().any(|w| w.len() >= 8 && w.starts_with("20") && w.chars().filter(|c| *c == '-').count() >= 2);
    let title = match title.split_once(':') {
        Some((who, rest)) if dated(who) && rest.split_whitespace().count() >= 2 => rest,
        _ => title,
    };
    let head = title.split(['(', ':']).next().filter(|h| h.split_whitespace().count() >= 2).unwrap_or(title);
    let words: Vec<String> = head
        .split(|c: char| !c.is_alphanumeric() && c != '#' && c != '-')
        .map(|w| w.trim_matches('-').to_lowercase())
        .filter(|w| !w.is_empty() && !STOP.contains(&w.as_str()))
        .take(4)
        .collect();
    atlas::memory::facts::topic(&words.join(" "))
}

/// The four-digit entry numbers of earlier decisions a ruling's text says it
/// supersedes, replaces, overrides or reverses.
fn replaced_numbers(body: &str) -> Vec<String> {
    let b = body.to_lowercase();
    if !["supersede", "replaces", "replaced", "overrides", "reverses"].iter().any(|w| b.contains(w)) {
        return Vec::new();
    }
    b.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() == 4 && w.bytes().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

/// Arm E's one-time backfill of `lane` into a store COPY, oldest first: a
/// handoff is topic `handoff`; a decision takes the topic of an earlier
/// decision it replaces (a supersede link, or its text naming the entry),
/// else its title's topic. Returns (entries read, facts written, topics).
///
/// # Errors
///
/// A store error.
pub fn backfill(store: &mut MemoryStore, lane: &str) -> Result<(usize, usize, usize), String> {
    let e = |e: atlas::Error| e.to_string();
    let mut all: Vec<Head> = store
        .lane_family(lane)
        .map_err(e)?
        .into_iter()
        .filter(|h| h.kind == "handoff" || (h.kind == "journal" && h.sub == "decision"))
        .collect();
    all.sort_by(|a, b| a.time.cmp(&b.time).then_with(|| a.key.cmp(&b.key)));
    // A superseded entry's live successor, inverted: successor -> replaced.
    let mut replaced_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for h in all.iter().filter(|h| h.status == "superseded") {
        if let Some(now) = atlas::memory::rules::live_of(store, &h.key).map_err(e)?.filter(|n| n.key != h.key) {
            replaced_by.entry(now.key).or_default().push(h.key.clone());
        }
    }
    let mut topic_of: BTreeMap<String, String> = BTreeMap::new();
    let mut by_number: BTreeMap<String, String> = BTreeMap::new();
    let (mut written, mut topics) = (0, BTreeSet::new());
    for h in &all {
        let t = if h.kind == "handoff" {
            Some("handoff".to_string())
        } else {
            let linked = replaced_by.get(&h.key).and_then(|olds| olds.iter().find_map(|old| topic_of.get(old).cloned()));
            linked
                .or_else(|| replaced_numbers(&h.body).iter().find_map(|n| by_number.get(n).and_then(|k| topic_of.get(k)).cloned()))
                .or_else(|| slug(&h.title))
        };
        let Some(t) = t else { continue };
        let mut w = store.writer().map_err(e)?;
        atlas::memory::facts::set(&mut w, lane, &t, h, "lane-facts-backfill").map_err(e)?;
        w.commit().map_err(e)?;
        written += 1;
        topics.insert(t.clone());
        if h.kind == "journal" {
            by_number.insert(h.key.rsplit(':').next().unwrap_or("").to_string(), h.key.clone());
        }
        topic_of.insert(h.key.clone(), t);
    }
    Ok((all.len(), written, topics.len()))
}

/// The backfill's check against the journal: every topic's record points
/// at an entry that exists and is the newest entry filed under that topic
/// by the same rule; returns the mismatches.
///
/// # Errors
///
/// A store error.
pub fn check_backfill(store: &MemoryStore, lane: &str) -> Result<Vec<String>, String> {
    let e = |e: atlas::Error| e.to_string();
    let mut bad = Vec::new();
    for h in store.heads(Some(atlas::memory::facts::KIND), Some(lane)).map_err(e)? {
        let Some(r) = atlas::memory::facts::ref_of(&h.body) else {
            bad.push(format!("{}: no ref", h.key));
            continue;
        };
        let (k, sha) = r.split_once('@').unwrap_or((r, ""));
        match store.head(k).map_err(e)? {
            Some(x) if x.sha.starts_with(sha) && x.status == "active" => {}
            Some(x) => bad.push(format!("{}: {r} is {} (sha {})", h.key, x.status, &x.sha[..12])),
            None => bad.push(format!("{}: {r} missing", h.key)),
        }
    }
    Ok(bad)
}

/// The value `recall key=fact:LANE/TOPIC` gives for each topic, as a block.
///
/// # Errors
///
/// A store error.
pub fn lookup(store: &MemoryStore, lane: &str, topics: &[String]) -> Result<String, String> {
    let mut t = String::new();
    for topic in topics {
        let k = atlas::memory::facts::key(lane, topic);
        match store.head(&k).map_err(|e| e.to_string())? {
            Some(h) => t.push_str(&format!("{k}:\n{}\n", h.body.trim_end())),
            None => t.push_str(&format!("{k}: no such fact\n")),
        }
    }
    Ok(t)
}

/// The topics a reader's reply names, those the lane has, at most two.
pub fn picked(reply: &str, have: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in reply.split([',', '\n', ';']) {
        let p = part.trim().trim_matches(['`', '"', '.', '*', '-', ' ']).trim_start_matches("fact:");
        let p = p.rsplit('/').next().unwrap_or(p);
        if let Some(t) = atlas::memory::facts::topic(p).filter(|t| have.contains(t)) {
            if !out.contains(&t) {
                out.push(t);
            }
        }
        if out.len() == 2 {
            break;
        }
    }
    out
}

/// The parts an arm name drops: `b` none, `b-rule` the rule, `b-rule+open`
/// both. `None` for a name that is not arm B's.
pub fn b_drops(arm: &str) -> Option<Vec<&str>> {
    let rest = arm.strip_prefix('b')?;
    if rest.is_empty() {
        return Some(Vec::new());
    }
    let parts: Vec<&str> = rest.strip_prefix('-')?.split('+').collect();
    parts.iter().all(|p| PARTS.contains(p)).then_some(parts)
}
