//! `cargo xtask lane-cache-eval`: the lane cache experiment's offline eval
//! (journal:ATLAS-V03:0515-0518, 0521; docs/design/lane-cache.md).
//!
//! Questions are built from a lane's real journal history with known
//! answers, deterministically from a store copy:
//!
//! * `ruling`: a live decision's title; the answer cites its key.
//! * `trap`: a superseded entry's title; the answer cites the entry that
//!   holds now, and citing only the replaced one is a trap hit.
//! * `open`: a question's title, asked whether it is still open; the answer
//!   cites it and says open or settled as the store has it.
//! * `fact`: a commit, measurement or review's title; the answer cites it.
//!
//! Each arm gives the same local reader model its own lane material and the
//! question, and the answer's citations are checked against the store
//! ([`verify`]):
//!
//! * A, today: the Binding block plus the top query recall hits;
//! * C, the lane's whole raw history, the prefix a local cache would hold.
//!
//! Arm B (a lane block at the launch-prompt head) was measured on #459's
//! branch and dropped with its verdict; its answer files still score here.
//!
//! `--write` writes each lane's history and its prefill request body; `--arm`
//! asks one arm's questions of a llama-server at `--url`; `--score` scores
//! every answer file in `--out`; `--cost` prints the per-launch token model.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use atlas::memory::rules::Mode;
use atlas::memory::{Head, MemoryStore};

/// Hex characters of a cited hash as the material writes it.
const HASH_CHARS: usize = 12;

/// What a citation's check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    /// It exists, the hash is one of its versions, and the claim shares its words.
    Ok,
    /// No record has the key.
    Missing,
    /// No version of the record has the hash.
    BadHash,
    /// The record was replaced.
    Superseded,
    /// The sentence citing it shares too few words with the record.
    Unsupported,
}

/// One citation and its check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cited {
    /// The key.
    pub key: String,
    /// The check.
    pub check: Check,
}

fn key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.' | '/')
}

/// The `key@hash` citations in `text`, in order, each once: a key with a
/// `:` in it, `@`, and 6 to 64 hex characters.
pub fn citations(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, _) in text.match_indices('@') {
        let before = &text[..i];
        let start = before.char_indices().rev().take_while(|(_, c)| key_char(*c)).last().map_or(i, |(j, _)| j);
        let key = before[start..].trim_start_matches(|c: char| !c.is_ascii_alphanumeric()).trim_end_matches(['.', ':', '/']);
        let hash: String = text[i + 1..].chars().take_while(char::is_ascii_hexdigit).collect();
        if key.contains(':') && (6..=64).contains(&hash.len()) && !out.iter().any(|(k, h)| k == key && *h == hash) {
            out.push((key.to_string(), hash.to_lowercase()));
        }
    }
    out
}

/// Words of four letters or more, lowercased.
fn words(s: &str) -> std::collections::HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 4).map(str::to_lowercase).collect()
}

/// The sentence of `text` that holds `needle`: cut at `. `, `; ` or a line end.
fn sentence_of(text: &str, needle: &str) -> String {
    let Some(i) = text.find(needle) else { return String::new() };
    let start = text[..i].rfind([';', '\n']).map(|j| j + 1).max(text[..i].rfind(". ").map(|j| j + 2)).unwrap_or(0);
    let after = i + needle.len();
    let ends = [text[after..].find([';', '\n']), text[after..].find(". ")];
    let end = ends.iter().flatten().min().map_or(text.len(), |j| after + j);
    text[start..end].to_string()
}

/// Each citation in `answer`, checked against the store: the key exists,
/// the hash starts one of its versions' SHA-256, the record still holds,
/// and the sentence citing it shares at least two words of four letters or
/// more with the record's title and text.
pub fn verify(store: &MemoryStore, answer: &str) -> Vec<Cited> {
    let mut out = Vec::new();
    for (key, hash) in citations(answer) {
        let check = match store.head(&key) {
            Ok(Some(h)) => {
                let shas: Vec<String> = store.history(&key).map(|v| v.into_iter().map(|r| r.sha).collect()).unwrap_or_default();
                if !shas.iter().any(|s| s.starts_with(&hash)) {
                    Check::BadHash
                } else if h.status == "superseded" {
                    Check::Superseded
                } else {
                    // The hash is lowercased by `citations`; the answer may
                    // write it in capitals, so find the sentence in lower case.
                    let (lower, cite) = (answer.to_ascii_lowercase(), format!("{key}@{hash}").to_ascii_lowercase());
                    let claim = words(&sentence_of(&lower, &cite).replace(&cite, ""));
                    let record = words(&format!("{} {}", h.title, h.body));
                    if claim.intersection(&record).count() >= 2 {
                        Check::Ok
                    } else {
                        Check::Unsupported
                    }
                }
            }
            _ => Check::Missing,
        };
        out.push(Cited { key, check });
    }
    out
}

/// Whether an answer stands: at least one citation, every one `Ok`.
pub fn passes(cited: &[Cited]) -> bool {
    !cited.is_empty() && cited.iter().all(|c| c.check == Check::Ok)
}

/// The lane's raw history in row order: every entry with its `key@hash`,
/// time, kind, status and full text. Also its newest row id.
fn history(store: &MemoryStore, lane: &str) -> Result<(String, i64), String> {
    let mut text = String::new();
    let mut upto = 0;
    for h in store.lane_family(lane).map_err(|e| e.to_string())? {
        let status = if h.status == "active" { String::new() } else { format!(" [{}]", h.status) };
        let sub = if h.sub.is_empty() { String::new() } else { format!("/{}", h.sub) };
        let sha = h.sha.get(..HASH_CHARS).unwrap_or(&h.sha);
        let _ = write!(
            text,
            "== {}@{sha} {} {}{sub}{status}\n{}\n{}\n\n",
            h.key,
            h.time.get(..16).unwrap_or(&h.time),
            h.kind,
            h.title.trim(),
            h.body.trim()
        );
        upto = upto.max(h.rid);
    }
    Ok((text, upto))
}

/// The reader's instructions, the start of every prompt.
const SYSTEM: &str = "You answer questions about one project lane from the lane material below. Cite every fact as key@hash exactly as the material writes it. A later entry that replaces an earlier one holds; never cite a replaced entry as current. If the material does not hold the answer, say so. Answer in at most three sentences.";

/// The cached part of every question's prompt: the instructions and the
/// material, in the reader's chat template (ChatML, the Qwen family's).
fn history_prefix(material: &str) -> String {
    format!("<|im_start|>system\n{SYSTEM}<|im_end|>\n<|im_start|>user\nLane material:\n{material}")
}

/// A question's prompt: [`history_prefix`] and the question after it.
fn ask_prompt(material: &str, question: &str) -> String {
    format!("{}\nQuestion: {question}<|im_end|>\n<|im_start|>assistant\n", history_prefix(material))
}

/// One greedy `POST /completion` to a llama-server at `url`
/// (`http://host:port`), prompt cache on: the answer and the prompt tokens
/// it evaluated.
fn complete(url: &str, prompt: &str, n_predict: usize) -> Result<(String, u64), String> {
    let body = atlas::json!({"prompt": prompt, "n_predict": n_predict, "temperature": 0.0, "cache_prompt": true, "id_slot": 0}).to_string();
    let host = url.trim_start_matches("http://").trim_end_matches('/');
    let mut s = TcpStream::connect(host).map_err(|e| format!("{host}: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(600)));
    let req = format!("POST /completion HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw);
    let (head, rest) = text.split_once("\r\n\r\n").ok_or("no HTTP header")?;
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
        return Err(head.lines().next().unwrap_or("").to_string());
    }
    let v = atlas::json::parse(rest.trim()).map_err(|e| e.to_string())?;
    let n = v.pointer("/timings/prompt_n").and_then(atlas::json::Value::as_f64).unwrap_or(0.0);
    Ok((v.get("content").and_then(atlas::json::Value::as_str).unwrap_or("").trim().to_string(), n as u64))
}

/// Options.
#[derive(Debug, Default)]
pub struct Opts {
    /// The store copy.
    pub store: PathBuf,
    /// The lanes.
    pub lanes: Vec<String>,
    /// Where questions, histories and answers go.
    pub out: PathBuf,
    /// Write histories, prefill bodies and questions.
    pub write: bool,
    /// The arm to ask (`a` or `c`).
    pub arm: Option<String>,
    /// The llama-server.
    pub url: String,
    /// Score every answer file.
    pub score: bool,
    /// Print the cost model.
    pub cost: bool,
    /// At most this many questions a lane (0: all).
    pub limit: usize,
    /// A tag for the answer file (`c-gpu`, `c-cpu`).
    pub tag: String,
    /// An atlas config over the store copy, for arm D's recall.
    pub config: PathBuf,
    /// Arm E's backfill into `store` (a copy, never the live store).
    pub backfill: bool,
    /// `--backfill-live`: let `--backfill` write the configured (live)
    /// store; without it a backfill into that store is refused.
    pub backfill_live: bool,
    /// The `memory.rules` mode arms A, B and E build their hits in: `--rules`,
    /// else the `--config`'s, else `Today`.
    pub rules: Mode,
}

/// Questions a lane at most, per type.
const PER_TYPE: [(&str, usize); 4] = [("trap", 10), ("open", 8), ("ruling", 12), ("fact", 40)];
/// Questions a lane.
const PER_LANE: usize = 36;
/// Recall hits an arm A or B question carries.
const RECALL_HITS: usize = 5;
/// Rows a lane-scoped search ranks before it drops other lanes' rows.
const LANE_SEARCH_ROWS: usize = 3000;
/// Tokens an answer may take.
const ANSWER_TOKENS: usize = 160;

/// One question.
#[derive(Debug, Clone)]
pub struct Question {
    /// `LANE-NN`.
    pub id: String,
    /// Its type.
    pub kind: String,
    /// The question.
    pub text: String,
    /// The key the answer must cite.
    pub expect: String,
    /// A replaced key citing which alone is a trap hit.
    pub trap: String,
    /// For `open`: whether the question is still open.
    pub open: bool,
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The lane's questions, newest first within each type.
///
/// # Errors
///
/// A store error.
pub fn questions(store: &MemoryStore, lane: &str) -> Result<Vec<Question>, String> {
    let e = |e: atlas::Error| e.to_string();
    let all = store.lane_family(lane).map_err(e)?;
    let open = atlas::questions::open(store).map_err(e)?;
    let mut by: BTreeMap<&str, Vec<Question>> = BTreeMap::new();
    // Text-level replacements: a ruling whose body says it supersedes,
    // replaces, overrides or reverses an earlier decision of the lane,
    // named by key or by its four-digit number.
    let decisions: BTreeMap<String, &Head> = all
        .iter()
        .filter(|h| h.kind == "journal" && h.sub == "decision")
        .map(|h| (h.key.rsplit(':').next().unwrap_or("").to_string(), h))
        .collect();
    let mut replaced: BTreeMap<String, String> = BTreeMap::new();
    for h in all.iter().filter(|h| h.kind == "journal" && h.sub == "decision") {
        let body = h.body.to_lowercase();
        if !["supersede", "replaces", "replaced", "overrides", "reverses"].iter().any(|w| body.contains(w)) {
            continue;
        }
        for w in body.split(|c: char| !c.is_ascii_alphanumeric()) {
            if let Some(old) = decisions.get(w).filter(|o| w.len() == 4 && o.key != h.key && o.time < h.time) {
                replaced.entry(old.key.clone()).or_insert_with(|| h.key.clone());
            }
        }
    }
    let mut newest: Vec<&Head> = all.iter().filter(|h| h.kind == "journal" || h.kind == "handoff").collect();
    newest.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.key.cmp(&b.key)));
    for h in newest {
        let title = one_line(&h.title);
        if title.len() < 12 {
            continue;
        }
        let q = |kind: &str, text: String, expect: &str, trap: &str, open: bool| Question {
            id: String::new(),
            kind: kind.into(),
            text,
            expect: expect.into(),
            trap: trap.into(),
            open,
        };
        let (kind, item) = match (h.sub.as_str(), h.status.as_str()) {
            ("decision", "active") if replaced.contains_key(&h.key) => {
                ("trap", q("trap", format!("What holds now on this: {title}?"), &replaced[&h.key], &h.key, false))
            }
            ("decision", "active") => ("ruling", q("ruling", format!("What is the current ruling on this: {title}?"), &h.key, "", false)),
            (_, "superseded") => match atlas::memory::rules::live_of(store, &h.key).map_err(e)? {
                Some(now) if now.key != h.key => ("trap", q("trap", format!("What holds now on this: {title}?"), &now.key, &h.key, false)),
                _ => continue,
            },
            ("question", "active") => {
                let is_open = open.iter().any(|o| o.key == h.key);
                ("open", q("open", format!("Is this question still open or settled: {title}?"), &h.key, "", is_open))
            }
            ("commit" | "measurement" | "review", "active") => {
                ("fact", q("fact", format!("Which entry records this: {title}?"), &h.key, "", false))
            }
            _ => continue,
        };
        by.entry(kind).or_default().push(item);
    }
    let mut out = Vec::new();
    for (kind, cap) in PER_TYPE {
        let room = PER_LANE.saturating_sub(out.len());
        out.extend(by.remove(kind).unwrap_or_default().into_iter().take(cap.min(room)));
    }
    for (i, q) in out.iter_mut().enumerate() {
        q.id = format!("{lane}-{:02}", i + 1);
    }
    Ok(out)
}

/// How a superseded hit names what it replaces.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    /// `[replaces KEY]`, what `memory.rules` answers today.
    Key,
    /// `[replaces KEY: "TITLE"]`, the harness-only variant under test.
    Title,
}

/// The tag a successor carries for the record `old` it replaced.
fn replaces_tag(tag: Tag, old: &Head) -> String {
    match tag {
        Tag::Key => format!(" [replaces {}]", old.key),
        Tag::Title => format!(" [replaces {}: \"{}\"]", old.key, one_line(&old.title).chars().take(80).collect::<String>()),
    }
}

/// The `expected-only` arm's material: the expected record alone, in the hit-line
/// format, and for a trap carrying the replaced record's title tag as hLT
/// does. It is the expected record given to the reader, not a proof of a
/// ceiling: the reader still has to cite it.
fn expected_only_hits(store: &MemoryStore, q: &Question) -> Result<String, String> {
    let e = |e: atlas::Error| e.to_string();
    let mut out = String::from("recall hits:\n");
    if let Some(h) = store.head(&q.expect).map_err(e)? {
        let tag = match (q.trap.is_empty(), store.head(&q.trap).map_err(e)?) {
            (false, Some(old)) => replaces_tag(Tag::Title, &old),
            _ => String::new(),
        };
        out.push_str(&hit_line(&h, &tag));
    }
    Ok(out)
}

/// A hit line: key, hash, title, the tag, then the body's first 300 chars.
fn hit_line(h: &Head, tag: &str) -> String {
    let body: String = one_line(&h.body).chars().take(300).collect();
    format!("- {}@{}: {}{tag} -- {body}\n", h.key, &h.sha[..12], one_line(&h.title))
}

/// The top query recall hits for `text`, one line each, searched under
/// `mode`. In [`Mode::Live`] a superseded hit is answered by its live
/// successor, tagged per `tag`. `lane` keeps only that lane's records (and
/// its sub-lanes), so the lane's own records are all there is.
///
/// [`Mode::Live`] here follows supersession only: no amends
/// (`rules::live_view`), no `search_sure`, no sure-first ordering
/// (`rules::live_hits`), and a different line format from the live install's
/// pointers. "Live" arms are a supersession baseline, not live recall.
fn hits_in(store: &MemoryStore, text: &str, lane: Option<&str>, mode: Mode, tag: Tag) -> Result<String, String> {
    let terms: Vec<String> =
        text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_').filter(|w| w.len() > 3).map(str::to_lowercase).collect();
    // A lane scope drops other lanes' rows after the ranking, so it must rank
    // many rows (a limit of 0 means 8 rows, not all), or a top-N of other
    // lanes' rows leaves the lane fewer than RECALL_HITS.
    let limit = match (lane, mode) {
        (Some(_), _) => LANE_SEARCH_ROWS,
        (None, Mode::Live) => 12,
        (None, _) => RECALL_HITS,
    };
    let found = store.search_with(&terms, None, None, limit, mode).map_err(|e| e.to_string())?;
    let mut out = String::from("recall hits:\n");
    let mut seen = std::collections::HashSet::new();
    let mut n = 0;
    for (h, _, _) in found {
        if lane.is_some_and(|l| h.scope != l && !h.scope.starts_with(&format!("{l}/"))) {
            continue;
        }
        let (h, tags) = if h.status == "active" {
            (h, String::new())
        } else {
            let Some(now) = atlas::memory::rules::live_of(store, &h.key).map_err(|e| e.to_string())? else { continue };
            (now, replaces_tag(tag, &h))
        };
        if !seen.insert(h.key.clone()) {
            continue;
        }
        out.push_str(&hit_line(&h, &tags));
        n += 1;
        if n == RECALL_HITS {
            break;
        }
    }
    Ok(out)
}

/// The `product` arms' hits: what the default `recall {query}` finds for
/// `text` from `lane` ([`atlas::memory::rules::live_recall`], the function the
/// recall tool calls: the product's terms, amends, `search_sure`, sure-first
/// order, title-tagged successors and lane-first ranking), one harness-format
/// line each, [`RECALL_HITS`] of them. Only the line's format is the harness's
/// (its body is cut to 300 characters), not the answer's pointers.
fn product_hits(store: &MemoryStore, text: &str, lane: Option<&str>) -> Result<String, String> {
    let terms = atlas::memory::recall::terms(text);
    let need = atlas::memory::settings::DEFAULT_MIN_TERMS.min(terms.len().max(1));
    let (found, _) = atlas::memory::rules::live_recall(store, &terms, None, None, need, lane, RECALL_HITS).map_err(|e| e.to_string())?;
    let mut out = String::from("recall hits:\n");
    for x in found.iter().take(RECALL_HITS) {
        let tags: String = x.tags.iter().map(|t| format!(" [{t}]")).collect();
        out.push_str(&hit_line(&x.head, &tags));
    }
    Ok(out)
}

/// What arms A, B and E carry: the hits under the configured mode.
fn recall_hits(store: &MemoryStore, text: &str, mode: Mode) -> Result<String, String> {
    hits_in(store, text, None, mode, Tag::Key)
}

/// An arm's material for one question.
fn material(store: &MemoryStore, arm: &str, lane: &str, q: &Question, history: &str, mode: Mode) -> Result<String, String> {
    let binding = || -> Result<String, String> {
        Ok(atlas::binding::compile(store, &format!("Lane: {lane}\n"), lane).map_err(|e| e.to_string())?.map(|b| b.text).unwrap_or_default())
    };
    Ok(match arm {
        "a" => format!("{}\n{}", binding()?, recall_hits(store, &q.text, mode)?),
        "c" => history.to_string(),
        // Hits-only arms (journal:ATLAS-V03:0558): today's hits, then the live
        // mode with the key tag, the title tag, and the lane scope.
        "h0" => hits_in(store, &q.text, None, Mode::Today, Tag::Key)?,
        "hL" => hits_in(store, &q.text, None, Mode::Live, Tag::Key)?,
        "hLT" => hits_in(store, &q.text, None, Mode::Live, Tag::Title)?,
        "hSLT" => hits_in(store, &q.text, Some(lane), Mode::Live, Tag::Title)?,
        // The shipped Binding beside the hSLT hits.
        "bind-hSLT" => format!("{}\n{}", binding()?, hits_in(store, &q.text, Some(lane), Mode::Live, Tag::Title)?),
        // The product path: hits from the recall tool's own function, alone and
        // beside the Binding (the default recall, journal:ATLAS-V03:0594).
        "product" => product_hits(store, &q.text, Some(lane))?,
        // The same with no lane passed (what a main session asks, or an agent the hooks do not know).
        "product-nolane" => product_hits(store, &q.text, None)?,
        "bind-product-nolane" => format!("{}\n{}", binding()?, product_hits(store, &q.text, None)?),
        "bind-product" => format!("{}\n{}", binding()?, product_hits(store, &q.text, Some(lane))?),
        // The expected record alone (not a ceiling: the reader still has to cite it).
        "expected-only" => expected_only_hits(store, q)?,
        _ => match crate::lane_arms::b_drops(arm) {
            Some(drop) => {
                let b = crate::lane_arms::b_block(store, lane, &drop)?;
                if drop.contains(&"hits") {
                    b
                } else {
                    format!("{b}\n{}", recall_hits(store, &q.text, mode)?)
                }
            }
            None => {
                return Err(format!(
                    "--arm {arm}: a, c, h0, hL, hLT, hSLT, bind-hSLT, product, bind-product, product-nolane, bind-product-nolane, expected-only, b or b-PART[+PART] (parts {:?})",
                    crate::lane_arms::PARTS
                ))
            }
        },
    })
}

fn history_path(out: &Path, lane: &str) -> PathBuf {
    out.join(format!("lc-history-{lane}.txt"))
}

/// Writes each lane's history, its prefill body and its questions.
fn write(o: &Opts, store: &MemoryStore) -> Result<(), String> {
    for lane in &o.lanes {
        let (text, upto) = history(store, lane)?;
        std::fs::write(history_path(&o.out, lane), &text).map_err(|e| e.to_string())?;
        let body = atlas::json!({"prompt": history_prefix(&text), "n_predict": 0, "cache_prompt": true, "id_slot": 0});
        std::fs::write(o.out.join(format!("lc-prefill-{lane}.json")), body.to_string()).map_err(|e| e.to_string())?;
        let qs = questions(store, lane)?;
        let mut t = String::from("id\tkind\texpect\ttrap\topen\tquestion\n");
        for q in &qs {
            let _ = writeln!(
                t,
                "{}\t{}\t{}\t{}\t{}\t{}",
                q.id,
                q.kind,
                q.expect,
                if q.trap.is_empty() { "-" } else { &q.trap },
                q.open,
                q.text
            );
        }
        std::fs::write(o.out.join(format!("lc-questions-{lane}.tsv")), t).map_err(|e| e.to_string())?;
        let kinds = qs.iter().fold(BTreeMap::<&str, usize>::new(), |mut m, q| {
            *m.entry(q.kind.as_str()).or_default() += 1;
            m
        });
        println!("{lane}: history {} bytes (rows to {upto}), {} questions {kinds:?}", text.len(), qs.len());
    }
    Ok(())
}

/// Asks one arm's questions; one row per question.
fn ask(o: &Opts, store: &MemoryStore, arm: &str) -> Result<(), String> {
    let tag = if o.tag.is_empty() { arm.to_string() } else { o.tag.clone() };
    let mut server = if arm.starts_with('d') {
        if o.config.as_os_str().is_empty() {
            return Err("arm d needs --config (a config over the store copy)".into());
        }
        Some(crate::lane_arms::server(&o.config)?)
    } else {
        None
    };
    for lane in &o.lanes {
        let history =
            if arm == "c" { std::fs::read_to_string(history_path(&o.out, lane)).map_err(|e| e.to_string())? } else { String::new() };
        let mut qs = questions(store, lane)?;
        if o.limit > 0 {
            qs.truncate(o.limit);
        }
        let mut rows = String::from("id\tseconds\tprompt_tokens\tanswer\n");
        let mut sizes = String::from("id\tmaterial_bytes\tpicked\n");
        for q in &qs {
            let mut picked = String::new();
            let m = match (arm, server.as_mut()) {
                ("d" | "d-scope", Some(s)) => crate::lane_arms::recall_alone(s, lane, &q.text, arm == "d-scope")?,
                ("e", _) => {
                    // The launch's key list, within the Binding's own size;
                    // the reader picks topics, as a builder would look them up.
                    let room = atlas::binding::compile(store, &format!("Lane: {lane}\n"), lane)
                        .map_err(|e| e.to_string())?
                        .map_or(0, |b| b.text.len());
                    let list = atlas::memory::facts::key_list(store, lane, room).map_err(|e| e.to_string())?.unwrap_or_default();
                    let have = atlas::memory::facts::topics(store, lane).map_err(|e| e.to_string())?;
                    let ask = format!("Which topics in the facts line would answer this question: {} Reply with at most two topic names from the line, comma-separated, and nothing else.", q.text);
                    let (reply, _) = complete(&o.url, &ask_prompt(&list, &ask), 40).map_err(|e| format!("{}: {e}", q.id))?;
                    let topics = crate::lane_arms::picked(&reply, &have);
                    picked = topics.join(",");
                    format!("{list}\n{}\n{}", crate::lane_arms::lookup(store, lane, &topics)?, recall_hits(store, &q.text, o.rules)?)
                }
                _ => material(store, arm, lane, q, &history, o.rules)?,
            };
            let _ = writeln!(sizes, "{}\t{}\t{picked}", q.id, m.len());
            // `ATLAS_LC_DUMP=DIR`: write each question's material to DIR/TAG-ID.txt
            // and ask no reader (for a reader that is not the local server).
            if let Some(dir) = std::env::var_os("ATLAS_LC_DUMP").map(PathBuf::from) {
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                std::fs::write(dir.join(format!("{tag}-{}.txt", q.id)), &m).map_err(|e| e.to_string())?;
                continue;
            }
            let prompt = ask_prompt(&m, &q.text);
            let t = Instant::now();
            let (content, prompt_tokens) = complete(&o.url, &prompt, ANSWER_TOKENS).map_err(|e| format!("{}: {e}", q.id))?;
            let _ = writeln!(rows, "{}\t{:.2}\t{prompt_tokens}\t{}", q.id, t.elapsed().as_secs_f64(), one_line(&content));
        }
        if std::env::var_os("ATLAS_LC_DUMP").is_none() {
            std::fs::write(o.out.join(format!("lc-answers-{tag}-{lane}.tsv")), rows).map_err(|e| e.to_string())?;
        }
        std::fs::write(o.out.join(format!("lc-material-{tag}-{lane}.tsv")), sizes).map_err(|e| e.to_string())?;
        println!("{tag} {lane}: {} answers", qs.len());
    }
    Ok(())
}

/// Whether `answer` calls the question open (`Some(true)`), settled
/// (`Some(false)`), or neither.
fn says_open(answer: &str) -> Option<bool> {
    let a = answer.to_lowercase();
    let count = |ws: &[&str]| ws.iter().map(|w| a.matches(w).count()).sum::<usize>();
    let negated = ["not answered", "unanswered", "unresolved", "not resolved", "undecided", "not decided"];
    let (open, settled) = (
        count(&["still open", "is open", "remains open", "not yet"]) + count(&negated),
        count(&["settled", "answered", "resolved", "closed", "decided"]),
    );
    // A negated word also holds the settled word it negates.
    let settled = settled.saturating_sub(count(&negated));
    match open.cmp(&settled) {
        std::cmp::Ordering::Greater => Some(true),
        std::cmp::Ordering::Less => Some(false),
        std::cmp::Ordering::Equal => None,
    }
}

/// Whether `answer` names `key` as a whole key: not followed by another
/// key character (so `journal:L:0001` does not match `journal:L:00012`).
fn names_key(answer: &str, key: &str) -> bool {
    answer.match_indices(key).any(|(i, _)| answer[i + key.len()..].chars().next().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_')))
}

/// One arm's totals on one lane.
#[derive(Debug, Default)]
struct Tally {
    n: usize,
    correct: usize,
    traps: usize,
    trap_hits: usize,
    cites: usize,
    valid: usize,
    passed: usize,
    fallback_correct: usize,
    seconds: f64,
    by_kind: BTreeMap<String, (usize, usize)>,
}

/// One arm paired with the base arm, question by question: each question is
/// right (1) or wrong (0) in both, so the pairs sort into four cells.
#[derive(Debug, Default, PartialEq, Eq)]
struct Pairs {
    /// Questions both arms answered.
    n: usize,
    both: usize,
    /// Right in the arm, wrong in the base.
    only_arm: usize,
    /// Right in the base, wrong in the arm.
    only_base: usize,
    neither: usize,
}

/// Pairs `arm` with `base` over the question ids both hold.
fn pairs(base: &BTreeMap<String, bool>, arm: &BTreeMap<String, bool>) -> Pairs {
    let mut p = Pairs::default();
    for (id, &a) in arm {
        let Some(&b) = base.get(id) else { continue };
        p.n += 1;
        match (a, b) {
            (true, true) => p.both += 1,
            (true, false) => p.only_arm += 1,
            (false, true) => p.only_base += 1,
            (false, false) => p.neither += 1,
        }
    }
    p
}

/// The exact two-sided sign test (McNemar's exact test) on `x` and `y`
/// discordant pairs: twice the binomial(x + y, 1/2) tail at the smaller
/// count, capped at 1.
fn sign_p(x: usize, y: usize) -> f64 {
    let n = x + y;
    let k = x.min(y);
    // C(n, i) / 2^n, built term by term in f64 (n stays far below overflow).
    let mut term = 0.5f64.powi(i32::try_from(n).unwrap_or(i32::MAX));
    let mut tail = 0.0;
    for i in 0..=k {
        tail += term;
        term = term * (n - i) as f64 / (i + 1) as f64;
    }
    (2.0 * tail).min(1.0)
}

/// Scores every answer file in `--out`.
fn score(o: &Opts, store: &MemoryStore) -> Result<(), String> {
    let mut rights: BTreeMap<String, BTreeMap<String, bool>> = BTreeMap::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&o.out)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("lc-answers-")))
        .collect();
    files.sort();
    println!("arm\tlane\tn\tcorrect\ttrap_hits\tcites\tvalid\tpassed\tc_fallback_or_bare_correct\ts_per_answer\tby_kind(correct/n)");
    for f in files {
        let name = f.file_stem().and_then(|n| n.to_str()).unwrap_or_default().trim_start_matches("lc-answers-").to_string();
        let Some(lane) = o.lanes.iter().find(|l| name.ends_with(&format!("-{l}"))) else { continue };
        let tag = name.trim_end_matches(&format!("-{lane}")).to_string();
        let qs: BTreeMap<String, Question> = questions(store, lane)?.into_iter().map(|q| (q.id.clone(), q)).collect();
        let text = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
        let mut t = Tally::default();
        for line in text.lines().skip(1) {
            let c: Vec<&str> = line.splitn(4, '\t').collect();
            let (Some(q), Some(answer)) = (qs.get(c[0]), c.get(3)) else { continue };
            let cited = verify(store, answer);
            let has = |k: &str| cited.iter().any(|c| c.key == k);
            let mut right = has(&q.expect);
            if q.kind == "open" {
                right &= says_open(answer) == Some(q.open);
            }
            rights.entry(tag.clone()).or_default().insert(q.id.clone(), right);
            t.n += 1;
            t.seconds += c.get(1).and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
            t.correct += usize::from(right);
            if !q.trap.is_empty() {
                t.traps += 1;
                t.trap_hits += usize::from(has(&q.trap) && !has(&q.expect));
            }
            t.cites += cited.len();
            t.valid += cited.iter().filter(|c| c.check == Check::Ok).count();
            let passed = passes(&cited);
            t.passed += usize::from(passed);
            // Arm C falls back to recall when its answer fails the check.
            let fb = if tag.starts_with('c') {
                if passed {
                    right
                } else {
                    recall_hits(store, &q.text, o.rules)?.contains(&format!("- {}@", q.expect))
                }
            } else {
                // Other arms: the expected key named, with or without a hash
                // (recall's own output names keys bare).
                names_key(answer, &q.expect) && (q.kind != "open" || says_open(answer) == Some(q.open))
            };
            t.fallback_correct += usize::from(fb);
            let k = t.by_kind.entry(q.kind.clone()).or_default();
            k.0 += usize::from(right);
            k.1 += 1;
        }
        let kinds: Vec<String> = t.by_kind.iter().map(|(k, (r, n))| format!("{k} {r}/{n}")).collect();
        let fb = t.fallback_correct.to_string();
        println!(
            "{tag}\t{lane}\t{}\t{}\t{}/{}\t{}\t{}\t{}\t{fb}\t{:.1}\t{}",
            t.n,
            t.correct,
            t.trap_hits,
            t.traps,
            t.cites,
            t.valid,
            t.passed,
            t.seconds / t.n.max(1) as f64,
            kinds.join(", ")
        );
    }
    // Every arm against arm A over all lanes; `correct` is 0/1 a question.
    // and, where it exists, against the best arm, bind-hSLT.
    for base_tag in ["a", "bind-hSLT"] {
        let Some(base) = rights.get(base_tag) else { continue };
        println!("\npaired vs {base_tag}\tarm\tn\tboth\tonly_arm\tonly_{base_tag}\tneither\tnet\tsign_p_two_sided");
        for (tag, arm) in rights.iter().filter(|(t, _)| t.as_str() != base_tag) {
            let p = pairs(base, arm);
            let net = p.only_arm as i64 - p.only_base as i64;
            let sp = sign_p(p.only_arm, p.only_base);
            let sp = if sp >= 1e-4 { format!("{sp:.4}") } else { format!("{sp:.1e}") };
            println!("paired\t{tag}\t{}\t{}\t{}\t{}\t{}\t{net:+}\t{sp}", p.n, p.both, p.only_arm, p.only_base, p.neither);
        }
    }
    Ok(())
}

/// Seconds since the epoch of a `YYYY-MM-DDTHH:MM:SS` time.
fn secs(t: &str) -> Option<i64> {
    let n = |a: usize, b: usize| t.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + d;
    Some(days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?)
}

/// Prints the per-launch token model: launches, the share that follow
/// another within 5 min and 1 h (a cached prefix's reuse), and the tokens of
/// the Binding, a question's recall hits and the whole history. Tokens are
/// bytes / 4.
fn cost(o: &Opts, store: &MemoryStore) -> Result<(), String> {
    let e = |e: atlas::Error| e.to_string();
    let tok = |b: usize| b.div_ceil(4);
    println!("lane\tlaunches\twithin_5m\twithin_1h\tbinding_tok\trecall_tok_avg\thistory_tok");
    for lane in &o.lanes {
        let all = store.lane_family(lane).map_err(e)?;
        let mut times: Vec<i64> = all.iter().filter(|h| h.kind == "journal" && h.sub == "launch").filter_map(|h| secs(&h.time)).collect();
        times.sort_unstable();
        let gaps: Vec<i64> = times.windows(2).map(|w| w[1] - w[0]).collect();
        let within = |s: i64| gaps.iter().filter(|&&g| g <= s).count();
        let (p5, p60) =
            if times.is_empty() { (0.0, 0.0) } else { (within(300) as f64 / times.len() as f64, within(3600) as f64 / times.len() as f64) };
        let binding = tok(atlas::binding::compile(store, &format!("Lane: {lane}\n"), lane).map_err(e)?.map(|b| b.text.len()).unwrap_or(0));
        let qs = questions(store, lane)?;
        let recall: usize =
            qs.iter().map(|q| recall_hits(store, &q.text, o.rules).map(|r| r.len()).unwrap_or(0)).sum::<usize>() / qs.len().max(1);
        let history = tok(history(store, lane)?.0.len());
        println!("{lane}\t{}\t{p5:.2}\t{p60:.2}\t{binding}\t{}\t{history}", times.len(), tok(recall));
    }
    Ok(())
}

/// The store the user's atlas config names (`ATLAS_CONFIG`, else the user
/// configuration), the one live sessions write; `None` when there is none.
fn live_store() -> Option<PathBuf> {
    let cfg = std::env::var_os("ATLAS_CONFIG")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| atlas::dirs::config_dir().map(|d| d.join("atlas.json")))?;
    let c = atlas::config::Config::load(&cfg).ok()?;
    let db = c.db.clone()?;
    Some(atlas::memory::settings::Settings::from_config(Some(&c), &db).ok()?.store)
}

/// Refuses `--backfill` into `live` (the configured store) unless `allow`
/// (`--backfill-live`): the backfill is meant for a store copy.
fn backfill_guard(store: &Path, live: Option<&Path>, allow: bool) -> Result<(), String> {
    let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    match live {
        Some(l) if !allow && same(store, l) => {
            Err(format!("--backfill: {} is the configured store; backfill a copy, or pass --backfill-live to write it", store.display()))
        }
        _ => Ok(()),
    }
}

/// Runs the eval.
///
/// # Errors
///
/// A store, file or server error.
pub fn run(o: &Opts) -> Result<(), String> {
    if o.backfill {
        backfill_guard(&o.store, live_store().as_deref(), o.backfill_live)?;
    }
    let mut store = MemoryStore::open(&o.store).map_err(|e| e.to_string())?;
    if o.backfill {
        // Arm E's one-time backfill: run it on a store COPY only.
        for lane in &o.lanes {
            let t = Instant::now();
            let (read, written, topics) = crate::lane_arms::backfill(&mut store, lane)?;
            let bad = crate::lane_arms::check_backfill(&store, lane)?;
            println!(
                "backfill {lane}: {read} entries, {written} facts written, {topics} topics, {:.1} s; check: {} mismatches",
                t.elapsed().as_secs_f64(),
                bad.len()
            );
            for b in bad {
                println!("  {b}");
            }
        }
    }
    if o.write {
        write(o, &store)?;
    }
    if let Some(arm) = &o.arm {
        ask(o, &store, arm)?;
    }
    if o.score {
        score(o, &store)?;
    }
    if o.cost {
        cost(o, &store)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backfill_refuses_the_live_store_unless_told() {
        let dir = std::env::temp_dir().join(format!("lane-backfill-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (live, copy) = (dir.join("memory.sqlite"), dir.join("copy.sqlite"));
        std::fs::write(&live, b"").unwrap();
        std::fs::write(&copy, b"").unwrap();
        // The same file by another spelling is still the live store.
        let other = dir.join(".").join("memory.sqlite");
        assert!(backfill_guard(&live, Some(&live), false).unwrap_err().contains("--backfill-live"));
        assert!(backfill_guard(&other, Some(&live), false).is_err());
        assert!(backfill_guard(&live, Some(&live), true).is_ok());
        assert!(backfill_guard(&copy, Some(&live), false).is_ok());
        assert!(backfill_guard(&copy, None, false).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn citations_are_parsed_once_each_with_a_colon_key_and_a_hex_hash() {
        let t = "Bounded (journal:L:0002@ABCDEF012345). Again journal:L:0002@abcdef012345; mail a@b.c; x@deadbeef; handoff:L:1@12.";
        assert_eq!(citations(t), vec![("journal:L:0002".to_string(), "abcdef012345".to_string())]);
    }

    #[test]
    fn the_sentence_of_a_citation_stops_at_its_neighbours() {
        let t = "First claim here. The cache is bounded k:1@abcdef; then more.";
        assert_eq!(sentence_of(t, "k:1@abcdef"), "The cache is bounded k:1@abcdef");
    }

    /// A store with journal records `(key, sub, title, body)` in lane `L`;
    /// each record's first SHA is returned beside its key.
    fn store_of(name: &str, recs: &[(&str, &str, &str, &str)]) -> (MemoryStore, PathBuf, Vec<String>) {
        let d = std::env::temp_dir().join(format!("lce-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = MemoryStore::open(&d.join("memory.sqlite")).unwrap();
        let mut shas = Vec::new();
        let mut w = s.writer().unwrap();
        for (key, sub, title, body) in recs {
            let draft = atlas::memory::Draft { title: (*title).into(), body: (*body).into(), ..Default::default() };
            shas.push(w.create(key, "journal", sub, "L", &draft, None).unwrap().sha);
        }
        w.commit().unwrap();
        (s, d, shas)
    }

    #[test]
    fn verify_checks_key_hash_and_claim_words() {
        let (s, d, shas) = store_of(
            "verify",
            &[("journal:L:0001", "decision", "Cache bounded by memory budget", "The lane cache stays bounded by a memory budget.")],
        );
        let h = &shas[0][..12];
        let check = |a: &str| verify(&s, a).into_iter().map(|c| c.check).collect::<Vec<_>>();
        assert_eq!(check(&format!("The cache is bounded by a memory budget (journal:L:0001@{h}).")), vec![Check::Ok]);
        assert_eq!(check(&format!("Unrelated sunshine rainbows (journal:L:0001@{h}).")), vec![Check::Unsupported]);
        assert_eq!(check("The cache is bounded by a memory budget (journal:L:0001@ffffffffffff)."), vec![Check::BadHash]);
        assert_eq!(check(&format!("The cache is bounded (journal:L:0099@{h}).")), vec![Check::Missing]);
        // An uppercase hash is scored like its lowercase form.
        assert_eq!(check(&format!("The cache is bounded by a memory budget (journal:L:0001@{}).", h.to_uppercase())), vec![Check::Ok]);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn verify_reports_a_replaced_record_as_superseded() {
        let (mut s, d, _) =
            store_of("super", &[("journal:L:0001", "decision", "Cache bounded by memory budget", "The lane cache stays bounded.")]);
        let mut w = s.writer().unwrap();
        let draft = atlas::memory::Draft {
            title: "Cache unbounded now".into(),
            body: "The lane cache grows without a bound.".into(),
            ..Default::default()
        };
        w.supersede(&["journal:L:0001".to_string()], "journal:L:0002", "journal", "decision", "L", &draft, None).unwrap();
        w.commit().unwrap();
        let sha = s.history("journal:L:0001").unwrap()[0].sha.clone();
        let c = verify(&s, &format!("The lane cache stays bounded (journal:L:0001@{}).", &sha[..12]));
        assert_eq!(c[0].check, Check::Superseded);
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn hits_follow_the_mode_the_tag_and_the_lane() {
        let (mut s, d, _) = store_of(
            "hits",
            &[
                ("journal:L:0001", "decision", "Cache bounded by memory budget", "The lane cache stays bounded."),
                ("journal:L:0003", "decision", "Cache elsewhere", "The lane cache here."),
            ],
        );
        let mut w = s.writer().unwrap();
        let draft = atlas::memory::Draft {
            title: "Cache unbounded now".into(),
            body: "The lane cache grows without a bound.".into(),
            ..Default::default()
        };
        w.supersede(&["journal:L:0001".to_string()], "journal:L:0002", "journal", "decision", "L", &draft, None).unwrap();
        w.commit().unwrap();
        let q = "lane cache bounded";
        let today = hits_in(&s, q, None, Mode::Today, Tag::Key).unwrap();
        assert!(!today.contains("replaces"), "{today}");
        let live = hits_in(&s, q, None, Mode::Live, Tag::Key).unwrap();
        assert!(live.contains("journal:L:0002@") && live.contains("[replaces journal:L:0001]"), "{live}");
        assert_eq!(live.matches("journal:L:0002@").count(), 1, "{live}");
        let titled = hits_in(&s, q, Some("L"), Mode::Live, Tag::Title).unwrap();
        assert!(titled.contains("[replaces journal:L:0001: \"Cache bounded by memory budget\"]"), "{titled}");
        let other = hits_in(&s, q, Some("M"), Mode::Live, Tag::Title).unwrap();
        assert_eq!(other, "recall hits:\n");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A lane's five hits survive more than 48 better-ranked records of other lanes.
    #[test]
    fn a_lane_scope_ranks_past_other_lanes_rows() {
        let filler = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau upsilon";
        let d = std::env::temp_dir().join(format!("lce-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let mut s = MemoryStore::open(&d.join("memory.sqlite")).unwrap();
        let mut w = s.writer().unwrap();
        let mk = |t: &str, b: String| atlas::memory::Draft { title: t.into(), body: b, ..Default::default() };
        for i in 0..60 {
            w.create(&format!("journal:M:{i:04}"), "journal", "decision", "M", &mk("cache budget cache", "cache budget".into()), None)
                .unwrap();
        }
        // The lane's own rows rank below every one of those 60; one is in a sub-lane.
        for i in 0..7 {
            let scope = if i == 6 { "L/sub" } else { "L" };
            w.create(
                &format!("journal:L:{i:04}"),
                "journal",
                "decision",
                scope,
                &mk("note", format!("{filler} {filler} cache budget {filler}")),
                None,
            )
            .unwrap();
        }
        w.commit().unwrap();
        let out = hits_in(&s, "cache budget", Some("L"), Mode::Live, Tag::Key).unwrap();
        assert_eq!(out.lines().filter(|l| l.starts_with("- journal:L:")).count(), RECALL_HITS, "{out}");
        assert!(!out.contains("journal:M:"), "{out}");
        // The lane cutoff: nothing past RECALL_HITS even with 7 in the lane.
        assert_eq!(out.lines().count(), RECALL_HITS + 1, "{out}");
        // Unscoped, the other lane's rows fill the hits.
        let all = hits_in(&s, "cache budget", None, Mode::Today, Tag::Key).unwrap();
        assert!(all.contains("journal:M:") && !all.contains("journal:L:"), "{all}");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `--rules off` drops the managed kinds (rule, memory) and keeps journals.
    #[test]
    fn rules_off_drops_managed_kinds_from_the_hits() {
        let (mut s, d, _) = store_of("off", &[("journal:L:0001", "decision", "Cache bounded", "The lane cache stays bounded.")]);
        let mut w = s.writer().unwrap();
        let draft = atlas::memory::Draft { title: "Cache rule".into(), body: "The lane cache rule.".into(), ..Default::default() };
        w.create("memory:L:cache", "memory", "", "L", &draft, None).unwrap();
        w.commit().unwrap();
        let q = "lane cache";
        let today = hits_in(&s, q, None, Mode::Today, Tag::Key).unwrap();
        assert!(today.contains("memory:L:cache@") && today.contains("journal:L:0001@"), "{today}");
        let off = hits_in(&s, q, None, Mode::Off, Tag::Key).unwrap();
        assert!(!off.contains("memory:L:cache@") && off.contains("journal:L:0001@"), "{off}");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The expected-only material is the expected record alone, citable by key@hash,
    /// and a trap's carries the replaced record's title tag.
    #[test]
    fn expected_only_holds_the_expected_record_and_a_trap_names_what_it_replaced() {
        let (mut s, d, shas) = store_of(
            "expected-only",
            &[
                ("journal:L:0001", "decision", "Cache bounded by memory budget", "The lane cache stays bounded."),
                ("journal:L:0003", "decision", "Other ruling", "Something else."),
            ],
        );
        let mut w = s.writer().unwrap();
        let draft =
            atlas::memory::Draft { title: "Cache unbounded now".into(), body: "The lane cache grows.".into(), ..Default::default() };
        w.supersede(&["journal:L:0001".to_string()], "journal:L:0002", "journal", "decision", "L", &draft, None).unwrap();
        w.commit().unwrap();
        let q = |kind: &str, expect: &str, trap: &str| Question {
            id: "L-01".into(),
            kind: kind.into(),
            text: "What holds now?".into(),
            expect: expect.into(),
            trap: trap.into(),
            open: false,
        };
        let ruling = expected_only_hits(&s, &q("ruling", "journal:L:0003", "")).unwrap();
        assert!(ruling.contains(&format!("- journal:L:0003@{}: Other ruling", &shas[1][..12])), "{ruling}");
        assert!(!ruling.contains("replaces") && ruling.lines().count() == 2, "{ruling}");
        let trap = expected_only_hits(&s, &q("trap", "journal:L:0002", "journal:L:0001")).unwrap();
        assert!(
            trap.contains("journal:L:0002@") && trap.contains("[replaces journal:L:0001: \"Cache bounded by memory budget\"]"),
            "{trap}"
        );
        assert!(!trap.contains("journal:L:0003"), "{trap}");
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn questions_are_built_by_kind_from_the_lane_history() {
        let (mut s, d, _) = store_of(
            "questions",
            &[
                ("journal:L:0001", "decision", "Cache stays bounded by memory budget", "bounded"),
                ("journal:L:0002", "question", "Should the cache spill to disk at all", "open"),
                ("journal:L:0003", "commit", "Commit that adds the cache budget", "abc"),
                ("journal:L:0004", "decision", "Short", "too short a title"),
            ],
        );
        let mut w = s.writer().unwrap();
        let draft = atlas::memory::Draft { title: "Cache is unbounded for now".into(), body: "later".into(), ..Default::default() };
        w.supersede(&["journal:L:0001".to_string()], "journal:L:0005", "journal", "decision", "L", &draft, None).unwrap();
        w.commit().unwrap();
        let qs = questions(&s, "L").unwrap();
        let by = |k: &str| qs.iter().filter(|q| q.kind == k).collect::<Vec<_>>();
        let trap = by("trap");
        assert_eq!((trap.len(), trap[0].expect.as_str(), trap[0].trap.as_str()), (1, "journal:L:0005", "journal:L:0001"));
        let open = by("open");
        assert_eq!((open.len(), open[0].expect.as_str(), open[0].open), (1, "journal:L:0002", true));
        assert_eq!(by("fact")[0].expect, "journal:L:0003");
        assert!(qs.iter().all(|q| q.expect != "journal:L:0004"), "a short title asks nothing");
        assert_eq!(qs.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), (1..=qs.len()).map(|i| format!("L-{i:02}")).collect::<Vec<_>>());
        drop(s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn says_open_reads_unresolved_and_undecided_as_open() {
        assert_eq!(says_open("It is still open."), Some(true));
        assert_eq!(says_open("This was settled and closed."), Some(false));
        assert_eq!(says_open("It is unresolved."), Some(true));
        assert_eq!(says_open("It is not resolved."), Some(true));
        assert_eq!(says_open("The question is undecided."), Some(true));
        assert_eq!(says_open("Still unanswered."), Some(true));
        assert_eq!(says_open("It is resolved."), Some(false));
        assert_eq!(says_open("Nothing to say."), None);
    }

    #[test]
    fn pairs_sort_shared_questions_into_four_cells_and_the_sign_test_is_exact() {
        let m = |v: &[(&str, bool)]| v.iter().map(|(k, r)| ((*k).to_string(), *r)).collect::<BTreeMap<_, _>>();
        let base = m(&[("q1", true), ("q2", true), ("q3", false), ("q4", false), ("q5", true)]);
        let arm = m(&[("q1", true), ("q2", false), ("q3", true), ("q4", false), ("q6", true)]);
        assert_eq!(pairs(&base, &arm), Pairs { n: 4, both: 1, only_arm: 1, only_base: 1, neither: 1 });
        // 0 against 5: 2 * (1/2)^5.
        assert!((sign_p(0, 5) - 0.0625).abs() < 1e-12);
        assert!((sign_p(3, 3) - 1.0).abs() < 1e-12);
        assert!((sign_p(0, 0) - 1.0).abs() < 1e-12);
        // 20 against 9: 2 * sum C(29, 0..=9) / 2^29 = 32979092 / 536870912.
        let want = 32_979_092.0 / 536_870_912.0;
        assert!((sign_p(20, 9) - want).abs() < 1e-12);
        assert!((sign_p(9, 20) - want).abs() < 1e-12);
    }

    #[test]
    fn secs_parses_a_timestamp_and_rejects_junk() {
        assert_eq!(secs("2026-12-02T11:39:05").unwrap() - secs("2026-12-02T11:39:00").unwrap(), 5);
        assert_eq!(secs("2026-12-03T00:00:00").unwrap() - secs("2026-12-02T00:00:00").unwrap(), 86_400);
        assert_eq!(secs("2026-03-01T00:00:00").unwrap() - secs("2026-02-28T00:00:00").unwrap(), 86_400);
        assert_eq!(secs("junk"), None);
        assert_eq!(secs("2026-12-02"), None);
    }

    #[test]
    fn an_answer_with_no_citation_does_not_pass() {
        assert!(!passes(&[]));
        assert!(!passes(&[Cited { key: "k:1".into(), check: Check::Ok }, Cited { key: "k:2".into(), check: Check::BadHash }]));
        assert!(passes(&[Cited { key: "k:1".into(), check: Check::Ok }]));
    }
}
