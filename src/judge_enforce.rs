//! The enforced dogfood mode of the task judge (`orchestrate.judge.mode:
//! "enforced"`, #412). At an admitted builder launch the hook scores the
//! brief with the classifier ([`crate::taskjudge::classify_with`], the
//! scoring `note op=judge` does), denies a launch whose `model` or `effort`
//! is off the pick, owns the explore counter (one explore launch every
//! `orchestrate.judge.explore_every` routed launches, default 5, at least
//! 2) and appends one row per admitted launch to the dogfood log
//! (`orchestrate.judge.log`).
//!
//! The explore is spread over task kinds ([`task_kind`]: fix, build,
//! continuation, research, ship, from the brief's name, the lane and the
//! `Judge:` line): a due explore falls only on a launch of a kind explored
//! at or below the overall rate ([`spread_allows`]), or on any kind once a
//! whole extra cadence is overdue. A fix round routes at or below its parent
//! launch's launched cell ([`fix_cell`]) unless brandon-named; the parent is
//! its PR's base launch, found by PR number, brief stem, then lane
//! ([`fix_parent`]). Each row records `task_kind`, `parent_pair`,
//! `parent_run`, `parent_match` and, when lowered, `classifier_pick`
//! (journal:TASK-JUDGE:0386, 0387, 0395). A brief writer is its own kind,
//! pinned to haiku/high ([`decide_brief_writer`], journal:TASK-JUDGE:0389).
//!
//! Exceptions, each a prompt line:
//! - `Judge: brandon-named <model>/<effort>`: Brandon named the model; the
//!   launch is allowed at that pair, logged with `brandon_named` true and
//!   never counted. The only way to launch at fable/max or any xhigh/max
//!   effort ([`brandon_tier`]).
//! - `Judge: explore`: allowed only when the explore launch is due, and
//!   only at exactly one rung below the pick ([`rungs`]).
//! - `Judge: explore <model>/<effort>`: allowed only when the explore
//!   launch is due, at any valid pair, on the map or off it, up, down or
//!   sideways (never the pick itself, never a [`brandon_tier`] pair).
//! - `Judge: climb <model>/<effort> [after <run>]`: a fix-round climb after
//!   a failed run, the lane's last dogfood row ([`last_row`]; an optional
//!   `after` naming another run by agent id or tool use id is denied).
//!   Allowed only at
//!   exactly the [`LADDER`] rung above that row's launched pair
//!   ([`next_rung`]), or, when that row was an explore below its pick, back
//!   at the pick (at most [`ladder_cap`] of it, fable/high under fable/max).
//!   A brandon-named row is a climb base like any row; a continue row is a
//!   base at its own launched pair but keeps the explore lineage of the last
//!   non-continue row before it, so a continuation below the pick of an
//!   explore below the pick climbs back to the pick, not one rung.
//!   fable/high is the top: a climb past it is denied, since
//!   fable/max is Brandon's call. Logged with `climb` true, counted neither
//!   as a routed launch nor as the explore, so a due explore stays due. A
//!   climb with no row for the lane (or no `Lane:` line) is denied.
//! - `Judge: continue [after <run>]`: a continuation after a context-cap or
//!   infra stop (not a failure). It needs a prior row for the lane, then is
//!   scored on its own brief (the leftover work) like a routed launch and
//!   admitted at the classifier's pick, below, at or above the continued
//!   run's pair (journal:TASK-JUDGE:0319/0320); a user-tier pick runs at the
//!   top ladder rung under it unless brandon-named. Never an explore, whether
//!   or not one is due: logged with `continue` true, `continued_pair` and
//!   `continued_run`, and never counted. A failed continuation climbs from
//!   its own row's pair (or back to the pick, the explore lineage above).
//!   With the classifier unavailable (no pick) it is admitted only at the
//!   continued run's pair. The word `after` matches in any case.
//!
//! A pick that is [`brandon_tier`] is suggested (`note op=judge` says to
//! ask Brandon) but a launch at it without `Judge: brandon-named` is
//! denied; the launch may run at the top ladder rung under it
//! ([`ladder_cap`], fable/high for fable/max).
//!
//! An explore or climb line whose pair does not parse is denied with the
//! expected form, never taken as the bare marker.
//!
//! A speculative brief (`Acceptance: none named`, with
//! `orchestrate.judge.speculative` set) is admitted only at the speculative
//! pair, logged with `speculative` true and never counted; an explore or
//! climb line on it is denied. With no pick (classifier unavailable) every
//! launch but a brandon-named or speculative one is denied, climbs included.
//!
//! While the explore launch is due, a launch at the pick is denied: the
//! denial names the explore rung, so a due explore is never skipped.
//!
//! Every other agent kind (reviewer, research, other; [`kind_of`]) is judged
//! and logged too, by [`decide_other`] (its doc is the per-kind rule): each
//! row carries a `kind` field (a row without one is a builder's), the explore
//! cadence and the counter stay builders', and only builder rows serve
//! [`seed`], [`last_row`], a climb or a continue.
//!
//! The `outcome` of a row, filled when it is known (null is owed, on the
//! compaction card): a builder's is its gates (an object); a reviewer's is
//! `{"verdict": "held" | "contradicted", "findings": N, "confirmed": M}`
//! (held up, or contradicted by a later review or the merge; findings
//! confirmed of those raised); a research agent's is
//! `{"answer": "used" | "redone"}`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::json::{self, Value};
use crate::taskjudge::{ClassPick, RulesMap, EFFORTS, MODELS};

/// The kind a dogfood row has when it names none: every row written before
/// the hook logged all agent kinds is a builder's.
pub const BUILDER: &str = "builder";

/// The default explore cadence: every this-many routed builder launches,
/// one is the explore launch (`orchestrate.judge.explore_every`).
pub const EXPLORE_EVERY: usize = 5;

/// What a launch prompt's `Judge:` lines ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// No exception.
    Plain,
    /// `Judge: brandon-named <model>/<effort>`.
    BrandonNamed(String, String),
    /// `Judge: explore`.
    Explore,
    /// `Judge: explore <model>/<effort>`.
    ExploreAt(String, String),
    /// `Judge: climb <model>/<effort>`, with the run it follows when the
    /// line names one (`... after <agent id or tool use id>`).
    Climb(String, String, Option<String>),
    /// `Judge: continue`: a continuation after a context-cap or infra stop,
    /// re-judged on its own brief, with the run it follows when the line
    /// names one (`... after <agent id or tool use id>`).
    Continue(Option<String>),
    /// An explore or climb line whose pair does not parse: the marker
    /// (`explore` or `climb`) and the text after it.
    Malformed(&'static str, String),
}

impl Ask {
    /// The explore the line asks for, for the pick log: the named rung, or
    /// `rung-below` for the bare marker.
    pub fn explore(&self) -> Option<String> {
        match self {
            Ask::Explore => Some("rung-below".into()),
            Ask::ExploreAt(m, e) => Some(format!("{m}/{e}")),
            _ => None,
        }
    }

    /// The climb the line asks for, for the pick log.
    pub fn climb(&self) -> Option<String> {
        match self {
            Ask::Climb(m, e, _) => Some(format!("{m}/{e}")),
            _ => None,
        }
    }
}

/// The text after a `Judge:` line's `marker` word, when the line is that
/// marker (`explore`, not `explorer` or `explore-x`; `continue,` and `continue:` are the
/// marker), with leading punctuation trimmed.
fn after<'a>(rest: &'a str, marker: &str) -> Option<&'a str> {
    rest.strip_prefix(marker).filter(|p| !p.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_'))).map(|p| p.trim_start_matches([',', ':', ';']))
}

/// The exception a prompt's `Judge:` lines state. A brandon-named line
/// whose pair does not parse is plain (the launch is judged as usual); an
/// explore or climb line whose pair does not parse is [`Ask::Malformed`]
/// (the bare `Judge: explore` is the rung-below explore).
pub fn ask(prompt: &str) -> Ask {
    for l in prompt.lines().map(str::trim) {
        let Some(rest) = l.strip_prefix("Judge:").map(str::trim) else { continue };
        if let Some(p) = after(rest, "continue") {
            let mut words = p.split_whitespace();
            let run = words.next().is_some_and(|w| w.eq_ignore_ascii_case("after")).then(|| words.next()).flatten().map(|r| r.trim_end_matches(['.', ',', ';']).to_string());
            return Ask::Continue(run);
        }
        if let Some(p) = rest.strip_prefix("brandon-named") {
            let w = p.split_whitespace().next().unwrap_or("").trim_end_matches('.');
            if let Some((m, e)) = crate::taskjudge::parse_pick(&w.to_ascii_lowercase()) {
                return Ask::BrandonNamed(m, e);
            }
        } else if let Some((marker, p)) =
            after(rest, "explore").map(|p| ("explore", p)).or_else(|| after(rest, "climb").map(|p| ("climb", p)))
        {
            let text = p.trim().trim_end_matches('.').trim();
            let mut words = text.split_whitespace();
            let w = words.next().unwrap_or("");
            let run =
                words.next().is_some_and(|w| w.eq_ignore_ascii_case("after")).then(|| words.next()).flatten().map(|r| r.trim_end_matches(['.', ',', ';']).to_string());
            return match (crate::taskjudge::parse_pick(&w.to_ascii_lowercase()), marker) {
                (Some((m, e)), "explore") => Ask::ExploreAt(m, e),
                (Some((m, e)), _) => Ask::Climb(m, e, run),
                (None, "explore") if text.is_empty() => Ask::Explore,
                (None, _) => Ask::Malformed(marker, text.to_string()),
            };
        }
    }
    Ask::Plain
}

/// A launch's `model` and `effort` as `model/effort` tiers: the model by
/// the tier its name contains (`claude-opus-5-5` is opus), the effort as
/// written. `None` for either when missing or not a tier.
pub fn launched(model: &str, effort: &str) -> (Option<&'static str>, Option<&'static str>) {
    let m = model.to_ascii_lowercase();
    let e = effort.trim().to_ascii_lowercase();
    (MODELS.iter().copied().find(|t| m.contains(t)), EFFORTS.iter().copied().find(|t| *t == e))
}

// The unwrap_or(0) arms are unreachable for parsed pairs: every pair here
// comes from parse_pick or the tier constants.
fn rank(p: &(String, String)) -> (usize, usize) {
    (MODELS.iter().position(|m| *m == p.0).unwrap_or(0), EFFORTS.iter().position(|e| *e == p.1).unwrap_or(0))
}

/// The rungs the map can pick, cheapest first: its base entries and its
/// enabled overrides, by model tier then effort (the live map's
/// sonnet/medium < opus/medium < opus/high).
pub fn rungs(map: &RulesMap) -> Vec<(String, String)> {
    let mut r: Vec<(String, String)> = map.base.clone();
    r.extend([map.research.as_ref(), map.builder.as_ref()].into_iter().flatten().filter(|o| o.enabled).map(|o| o.pick.clone()));
    r.sort_by_key(rank);
    r.dedup();
    r
}

/// The climb ladder, cheapest first (Brandon 11-25, TASK-JUDGE 0305): a
/// `Judge: climb` runs at the rung one above the lane's failed run.
/// fable/high is the top rung; fable/max and every xhigh or max effort are
/// Brandon's call alone ([`brandon_tier`]), never reached by a climb or an
/// explore.
pub const LADDER: [(&str, &str); 7] = [
    ("haiku", "medium"),
    ("sonnet", "medium"),
    ("sonnet", "high"),
    ("opus", "medium"),
    ("opus", "high"),
    ("fable", "medium"),
    ("fable", "high"),
];

fn owned(r: &(&str, &str)) -> (String, String) {
    (r.0.to_string(), r.1.to_string())
}

/// The rung a climb from `p` runs at: the next ladder rung, or for a pair
/// off the ladder the lowest ladder rung above it (model, then effort).
/// `None` at or above the top rung.
pub fn next_rung(p: &(String, String)) -> Option<(String, String)> {
    match LADDER.iter().position(|r| r.0 == p.0 && r.1 == p.1) {
        Some(i) => LADDER.get(i + 1).map(owned),
        None => LADDER.iter().map(owned).find(|r| rank(r) > rank(p)),
    }
}

/// Whether a pair is Brandon's call alone (TASK-JUDGE 0306): an xhigh or
/// max effort, fable/max among them. The judge may suggest it; only a
/// `Judge: brandon-named` launch runs at it.
pub fn brandon_tier(p: &(String, String)) -> bool {
    matches!(p.1.as_str(), "xhigh" | "max")
}

/// The highest ladder rung at or below `p`: where a launch whose pick is
/// Brandon's call may run without his choice (fable/max: fable/high).
pub fn ladder_cap(p: &(String, String)) -> (String, String) {
    LADDER.iter().map(owned).rev().find(|r| rank(r) <= rank(p)).unwrap_or_else(|| owned(&LADDER[0]))
}

/// The suffix for a suggested pair that is Brandon's call, for the judge
/// line (`note op=judge`); `None` for any other pair.
pub fn suggest_suffix(p: &(String, String)) -> Option<String> {
    brandon_tier(p).then(|| format!(" {} needs Brandon's choice: ask him, then launch with Judge: brandon-named {}.", pair(p), pair(p)))
}

/// The denial clause for a launch at a pair that is Brandon's call.
fn brandon_call(p: &(String, String)) -> String {
    format!("{} is Brandon's call: ask Brandon, then launch with `Judge: brandon-named {}`", pair(p), pair(p))
}

/// The ladder as `a < b < c`.
fn ladder_list() -> String {
    LADDER.iter().map(|r| format!("{}/{}", r.0, r.1)).collect::<Vec<_>>().join(" < ")
}

/// The lane's last dogfood row: the run a climb follows and a continue
/// continues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRow {
    /// Its 1-based row number in the log.
    pub row: usize,
    /// The pair it launched at ([`row_pair`]).
    pub pair: Option<(String, String)>,
    /// Its agent id, when filled.
    pub agent_id: Option<String>,
    /// Its launch's tool use id.
    pub tool_use_id: Option<String>,
    /// Its pick, when it was an explore below that pick: a climb after it
    /// returns to the pick (TASK-JUDGE 0304), not one rung up.
    pub back_to: Option<(String, String)>,
    /// For a fix round's parent ([`fix_parent`]), how it was found: `pr`,
    /// `stem` or `lane`; `None` for a climb's or a continue's last row.
    pub parent_match: Option<&'static str>,
}

/// The pair a log row launched at: `launched` when it is a pair, else the
/// pair its `explore` or `climb` string names (the legacy hand-written
/// rows), else its pick.
pub fn row_pair(v: &Value) -> Option<(String, String)> {
    let find = |s: &str| {
        s.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | ';'))
            .find_map(|w| crate::taskjudge::parse_pick(&w.trim_end_matches(['.', ':']).to_ascii_lowercase()))
    };
    ["launched", "explore", "climb", "pick"].iter().find_map(|k| v[*k].as_str().and_then(find))
}

/// The last row of `lane` in the dogfood log text, if any. A brandon-named
/// row is a climb base like any row (0304: one rung above the failed run's
/// pair). A continue row keeps the explore lineage of the row it continues:
/// `back_to` is read from the last row before it that is not a continue.
pub fn last_row(log: &str, lane: &str) -> Option<LastRow> {
    let rows: Vec<(usize, Value)> = log
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .filter_map(|(i, l)| json::parse(l).ok().map(|v| (i, v)))
        .filter(|(_, v)| v["lane"].as_str() == Some(lane) && row_kind(v) == BUILDER)
        .collect();
    let (i, v) = rows.last()?;
    let base = rows.iter().rev().map(|(_, v)| v).find(|v| v["continue"].as_bool() != Some(true)).unwrap_or(v);
    let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let pair = row_pair(v);
    let explore = base["explore"].as_bool() == Some(true) || base["explore"].as_str().is_some_and(|s| !s.trim().is_empty());
    let pick = base["pick"].as_str().and_then(crate::taskjudge::parse_pick);
    let back_to = pick.filter(|p| explore && pair.as_ref().is_some_and(|x| rank(x) < rank(p)));
    Some(LastRow { row: i + 1, pair, agent_id: s("agent_id"), tool_use_id: s("tool_use_id"), back_to, parent_match: None })
}

/// The PR numbers a fix brief names: its file name's all-digit words
/// (`BRIEF_479_FIX2` -> 479) and each `#N` of its `Acceptance:` line.
///
/// A date in the name is never a PR number: an 8-digit word that reads as
/// YYYYMMDD (year 2000-2099, month 01-12, day 01-31) is dropped, and so is a
/// year word 2000-2099 together with the one or two words after it when they
/// read as month 01-12, then day 01-31 (`2026-12-03` is three words). A
/// year with no month after it stays. A `#N` is never filtered.
fn pr_numbers(brief: &str, acceptance: &str) -> Vec<String> {
    let num = |w: &str, lo: u32, hi: u32| w.parse::<u32>().is_ok_and(|n| (lo..=hi).contains(&n));
    let year = |w: &str| w.len() == 4 && num(w, 2000, 2099);
    let month = |w: &str| w.len() == 2 && num(w, 1, 12);
    let day = |w: &str| w.len() == 2 && num(w, 1, 31);
    let words = name_words(brief);
    let mut ns = Vec::new();
    let mut i = 0;
    while i < words.len() {
        let w = words[i].as_str();
        if !w.chars().all(|c| c.is_ascii_digit()) || (w.len() == 8 && year(&w[..4]) && month(&w[4..6]) && day(&w[6..])) {
            i += 1;
        } else if year(w) && words.get(i + 1).is_some_and(|m| month(m)) {
            i += if words.get(i + 2).is_some_and(|d| day(d)) { 3 } else { 2 };
        } else {
            ns.push(words[i].clone());
            i += 1;
        }
    }
    for part in acceptance.split('#').skip(1) {
        let n: String = part.chars().take_while(char::is_ascii_digit).collect();
        if !n.is_empty() {
            ns.push(n);
        }
    }
    ns
}

/// A brief's name without its round words (`FIX<n>`, `FIXES`, `FOLLOWUP`,
/// `FOLLOWUPS`, `CONT<n>`, `FINISH`, `FINAL`) or its `.md`.
fn brief_stem(brief: &str) -> String {
    let words = name_words(brief.strip_suffix(".md").or_else(|| brief.strip_suffix(".MD")).unwrap_or(brief));
    let round = |w: &str| numbered(w, "FIX") || numbered(w, "CONT") || matches!(w, "FIXES" | "FOLLOWUP" | "FOLLOWUPS" | "FINISH" | "FINAL");
    words.into_iter().filter(|w| !round(w)).collect::<Vec<_>>().join("_")
}

/// A fix round's parent launch in the dogfood log text: of `lane`'s builder
/// rows that are base launches (not an explore and not a fix round, so a
/// second round is capped from the PR's base launch, never from the first
/// round's lowered or explored row), the latest that (1) has the PR number
/// the fix brief names ([`pr_numbers`]) as its `pr` (`...#N`) or as a word of
/// its brief's name, else (2) whose brief stem ([`brief_stem`]) is the fix
/// brief's, else (3) the lane's last base row. Its `parent_match` says which
/// (journal:TASK-JUDGE:0395: two PRs can share a lane).
pub fn fix_parent(log: &str, lane: &str, brief: &str, acceptance: &str) -> Option<LastRow> {
    let explore = |v: &Value| v["explore"].as_bool() == Some(true) || v["explore"].as_str().is_some_and(|s| !s.trim().is_empty());
    let base: Vec<(usize, Value)> = log
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .filter_map(|(i, l)| json::parse(l).ok().map(|v| (i, v)))
        .filter(|(_, v)| v["lane"].as_str() == Some(lane) && row_kind(v) == BUILDER && !explore(v) && row_task(v) != FIX)
        .collect();
    let ns = pr_numbers(brief, acceptance);
    let by_pr = |v: &Value| {
        let pr = v["pr"].as_str().unwrap_or("");
        let words = name_words(v["brief"].as_str().unwrap_or(""));
        ns.iter().any(|n| pr.ends_with(&format!("#{n}")) || words.contains(n))
    };
    let stem = brief_stem(brief);
    let by_stem = |v: &Value| brief_stem(v["brief"].as_str().unwrap_or("")) == stem;
    let latest = |f: &dyn Fn(&Value) -> bool| base.iter().rev().find(|(_, v)| f(v));
    let (how, (i, v)) =
        latest(&by_pr).map(|r| ("pr", r)).or_else(|| latest(&by_stem).map(|r| ("stem", r))).or_else(|| base.last().map(|r| ("lane", r)))?;
    let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    Some(LastRow {
        row: i + 1,
        pair: row_pair(v),
        agent_id: s("agent_id"),
        tool_use_id: s("tool_use_id"),
        back_to: None,
        parent_match: Some(how),
    })
}

/// [`fix_parent`] for a launch, or why it cannot be had (as [`last_for`]).
pub fn fix_parent_for(lane: Option<&str>, log: Option<&Path>, brief: &str, acceptance: &str) -> Result<LastRow, String> {
    let lane = lane.ok_or("the launch has no `Lane:` line, so its parent launch cannot be found")?;
    let log = log.ok_or("there is no dogfood log (orchestrate.judge.log) to find the parent launch in")?;
    let text = std::fs::read_to_string(log).unwrap_or_default();
    fix_parent(&text, lane, brief, acceptance).ok_or_else(|| format!("there is no base launch for lane {lane} in the dogfood log"))
}

/// The lane's last row for a launch, or why it cannot be had (the denial
/// clause): no `Lane:` line, no dogfood log, or no row for the lane
/// ([`last_row`]).
pub fn last_for(lane: Option<&str>, log: Option<&Path>) -> Result<LastRow, String> {
    let lane = lane.ok_or("the launch has no `Lane:` line, so the lane's last dogfood row cannot be found")?;
    let log = log.ok_or("there is no dogfood log (orchestrate.judge.log) to find the lane's last row in")?;
    let text = std::fs::read_to_string(log).unwrap_or_default();
    last_row(&text, lane).ok_or_else(|| format!("there is no prior row for lane {lane} in the dogfood log"))
}

/// The rung one below `pick`, if the map has one.
pub fn rung_below(map: &RulesMap, pick: &(String, String)) -> Option<(String, String)> {
    rungs(map).into_iter().rev().find(|r| rank(r) < rank(pick))
}

/// Whether the explore launch is due after `since` routed launches since
/// the last explore, with one explore every `every` routed launches.
pub fn due(since: usize, every: usize) -> bool {
    since + 1 >= every
}

/// The counter's state from a dogfood log: routed launches since the last
/// explore launch (brandon-named, speculative and climb rows are not
/// counted, nor is a hand-written row whose `explore` string starts with the
/// word `climb`, the legacy form of a climb row). An explore is `explore`
/// true or any other non-blank string: the legacy `"axis"` and
/// `"up: opus/high"` rows count as explores, since they ran at a pair off
/// the pick in place of the explore. A missed explore stays due, so the
/// next routed launch is the explore launch.
pub fn seed(log: &str) -> usize {
    let mut since = 0;
    for v in log.lines().filter_map(|l| json::parse(l).ok()).filter(|v| row_kind(v) == BUILDER) {
        if let Some(explore) = counted(&v) {
            since = if explore { 0 } else { since + 1 };
        }
    }
    since
}

/// Whether a builder row was a counted routed launch, and if so whether it was an explore.
fn counted(v: &Value) -> Option<bool> {
    let legacy_climb = v["explore"].as_str().is_some_and(|s| {
        let s = s.trim_start().to_ascii_lowercase();
        s.strip_prefix("climb").is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric()))
    });
    if legacy_climb || ["brandon_named", "speculative", "climb", "continue"].iter().any(|k| v[*k].as_bool() == Some(true)) {
        return None;
    }
    Some(v["explore"].as_bool() == Some(true) || v["explore"].as_str().is_some_and(|s| !s.trim().is_empty()))
}

/// The per-task-kind counts of a dogfood log: each counted builder row
/// ([`seed`]'s rows) under its [`row_task`].
pub fn seed_kinds(log: &str) -> BTreeMap<String, KindCount> {
    let mut kinds: BTreeMap<String, KindCount> = BTreeMap::new();
    for v in log.lines().filter_map(|l| json::parse(l).ok()).filter(|v| row_kind(v) == BUILDER) {
        if let Some(explore) = counted(&v) {
            let k = kinds.entry(row_task(&v).to_string()).or_default();
            k.routed += 1;
            k.explored += usize::from(explore);
        }
    }
    kinds
}

/// One score's counters under `orchestrate.judge.explore_every_by_score`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScoreCount {
    /// Routed launches at the score since its last explore launch.
    pub since: usize,
    /// Routed launches at the score the cadence has counted (explore launches included).
    pub routed: usize,
}

/// The explore counter, persisted beside the memory store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Counter {
    path: PathBuf,
    /// Routed builder launches since the last explore launch (a launch
    /// under a score cadence moves its score's counters instead).
    pub since: usize,
    /// Per-score counters, for the scores that have run under a cadence.
    pub scores: BTreeMap<usize, ScoreCount>,
    /// Per task kind, the counted launches and explores (`by_kind` in the
    /// file; a file without it is seeded from the log, [`seed_kinds`]).
    pub kinds: BTreeMap<String, KindCount>,
}

impl Counter {
    /// The counter file beside `store`, read; a missing file is seeded
    /// from the dogfood `log` (none or unreadable: zero). Score counters
    /// are only in the file: absent, they start at zero.
    pub fn open(store: &Path, log: Option<&Path>) -> Counter {
        let path = store.parent().map_or_else(|| PathBuf::from("judge-explore.json"), |d| d.join("judge-explore.json"));
        let file = std::fs::read_to_string(&path).ok().and_then(|t| json::parse(&t).ok());
        let read = file.as_ref().and_then(|v| v["since_explore"].as_u64());
        let since = match read {
            Some(n) => n as usize,
            None => log.and_then(|l| std::fs::read_to_string(l).ok()).map_or(0, |t| seed(&t)),
        };
        let mut scores = BTreeMap::new();
        if let Some(m) = file.as_ref().and_then(|v| v["by_score"].as_object()) {
            for (k, v) in m.iter() {
                if let Ok(s) = k.parse::<usize>() {
                    scores.insert(s, ScoreCount { since: v["since"].as_u64().unwrap_or(0) as usize, routed: v["routed"].as_u64().unwrap_or(0) as usize });
                }
            }
        }
        let kinds = match file.as_ref().and_then(|v| v["by_kind"].as_object()) {
            Some(m) => m
                .iter()
                .map(|(k, v)| {
                    let n = |f: &str| v[f].as_u64().unwrap_or(0) as usize;
                    (k.to_string(), KindCount { routed: n("routed"), explored: n("explored") })
                })
                .collect(),
            None => log.and_then(|l| std::fs::read_to_string(l).ok()).map_or_else(BTreeMap::new, |t| seed_kinds(&t)),
        };
        Counter { path, since, scores, kinds }
    }

    /// Counts one admitted launch and writes the file.
    pub fn count(&mut self, a: &Admit) {
        if a.brandon_named || a.speculative || a.climb || a.continued.is_some() {
            return;
        }
        match a.score_cadence {
            Some(score) => {
                let c = self.scores.entry(score).or_default();
                c.since = if a.explore { 0 } else { c.since + 1 };
                c.routed += 1;
            }
            None => self.since = if a.explore { 0 } else { self.since + 1 },
        }
        if !a.task.kind.is_empty() {
            let k = self.kinds.entry(a.task.kind.to_string()).or_default();
            k.routed += 1;
            k.explored += usize::from(a.explore);
        }
        let by_kind: BTreeMap<&str, BTreeMap<&str, usize>> =
            self.kinds.iter().map(|(s, c)| (s.as_str(), BTreeMap::from([("routed", c.routed), ("explored", c.explored)]))).collect();
        let by_score: BTreeMap<String, BTreeMap<&str, usize>> =
            self.scores.iter().map(|(s, c)| (s.to_string(), BTreeMap::from([("since", c.since), ("routed", c.routed)]))).collect();
        let body = json::object(64, |w| {
            w.field("since_explore", &self.since);
            if !by_score.is_empty() {
                w.field("by_score", &by_score);
            }
            if !by_kind.is_empty() {
                w.field("by_kind", &by_kind);
            }
        });
        if let Err(e) = std::fs::write(&self.path, body) {
            eprintln!("atlas judge explore counter {}: {e}", self.path.display());
        }
    }
}

/// An admitted launch's facts for its log row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admit {
    /// The classifier's pick, when it scored.
    pub pick: Option<ClassPick>,
    /// `model/effort` as launched.
    pub launched: String,
    /// The explore launch.
    pub explore: bool,
    /// Brandon named the model.
    pub brandon_named: bool,
    /// A speculative brief admitted at the speculative pair.
    pub speculative: bool,
    /// A `Judge: climb` launch (not counted).
    pub climb: bool,
    /// A `Judge: continue` launch (re-judged on its own brief, not counted):
    /// the run it continues.
    pub continued: Option<Continued>,
    /// Why the classifier could not score, when it could not.
    pub unavailable: Option<String>,
    /// The score whose `explore_every_by_score` cadence this launch ran under (counted
    /// in that score's counters, not the default one).
    pub score_cadence: Option<usize>,
    /// The launch's task kind and, for a fix round, its parent ([`Task`]).
    pub task: Task,
    /// The context line for the launch.
    pub line: String,
}

/// The task kind of a fix round (a `FIX` or follow-up brief, or a `Judge: climb`).
pub const FIX: &str = "fix";
/// A brief writer's launch kind and task kind: not a builder kind, so never
/// in [`TASK_KINDS`] and never counted (journal:TASK-JUDGE:0389).
pub const BRIEF_WRITER: &str = "brief-writer";
/// The pair every brief writer runs at (Brandon 2026-12-03, journal:TASK-JUDGE:0389).
pub const BRIEF_WRITER_PAIR: (&str, &str) = ("haiku", "high");
/// A pick's `source` when a rule pins it rather than the classifier scoring it.
pub const PINNED: &str = "pinned";
/// The task kinds the explore cadence spreads over (`task_kind`).
pub const TASK_KINDS: [&str; 5] = [FIX, "build", "continuation", "research", "ship"];

/// What a log row records of the launch's task: the kind the explore cadence
/// is stratified by, and for a fix round its parent launch and the pick the
/// classifier made before the fix-round class lowered it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Task {
    /// One of [`TASK_KINDS`] (empty on a launch no kind was derived for).
    pub kind: &'static str,
    /// A fix round's parent: its PR's base launch's pair and run ([`fix_parent`]).
    pub parent: Option<Continued>,
    /// How the parent was found: `pr`, `stem` or `lane`.
    pub parent_match: Option<&'static str>,
    /// The classifier's pick, when the fix-round class lowered it.
    pub lowered_from: Option<String>,
}

/// The cell a fix round routes at or below, from its parent's launched pair:
/// one class under an opus or fable parent (opus -> sonnet/medium, fable ->
/// opus/medium), otherwise the parent's own pair, capped at sonnet/medium
/// (journal:TASK-JUDGE:0386: a lower class is fine for a round of fixes).
pub fn fix_cell(parent: &(String, String)) -> (String, String) {
    let own = |m: &str, e: &str| (m.to_string(), e.to_string());
    match parent.0.as_str() {
        "fable" => own("opus", "medium"),
        "opus" => own("sonnet", "medium"),
        _ if rank(parent) > rank(&own("sonnet", "medium")) => own("sonnet", "medium"),
        _ => parent.clone(),
    }
}

/// The task kind of a launch, from its brief's file name, its lane and its
/// `Judge:` line. In order: a release lane or brief (`RELEASE`, `SHIP`) is a
/// `ship`; a `Judge: climb` or a `FIX`/`FOLLOWUP` brief word is a `fix`; a
/// `Judge: continue` or a `CONT<n>` word is a `continuation`; a `RESEARCH`,
/// `AUDIT`, `SURVEY` or `INVESTIGATE` word is `research`; anything else is
/// a `build`. A release continuation is a ship, a fix continuation a fix.
/// A `FINISH` word (or one fused after a letter-digit prefix, `P3FINISH`)
/// completes a PR begun earlier, a continuation as `CONT<n>` is. `RESUME`
/// alone names a feature (a build), and `_FINAL` marks a brief's reviewed
/// copy, so the rest of the name decides (journal:TASK-JUDGE:0395).
pub fn task_kind(brief: &str, lane: &str, ask: &Ask) -> &'static str {
    task_kind_of(brief, lane, matches!(ask, Ask::Climb(..)), matches!(ask, Ask::Continue(_)))
}

/// The upper-cased words of a brief's file name.
fn name_words(brief: &str) -> Vec<String> {
    let stem = brief.rsplit(['/', '\\']).next().unwrap_or(brief).to_ascii_uppercase();
    stem.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// `w` is `p` followed by digits only (none at all included).
fn numbered(w: &str, p: &str) -> bool {
    w.strip_prefix(p).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit()))
}

/// `FINISH`, or `FINISH` after a letters-then-digits prefix (`P3FINISH`).
fn finish(w: &str) -> bool {
    w.strip_suffix("FINISH").is_some_and(|p| {
        let digits = p.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        p.is_empty() || (digits.len() < p.len() && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
    })
}

fn task_kind_of(brief: &str, lane: &str, climb: bool, cont: bool) -> &'static str {
    let words = name_words(brief);
    let has = |f: &dyn Fn(&str) -> bool| words.iter().any(|w| f(w.as_str()));
    if lane.to_ascii_uppercase().contains("RELEASE") || has(&|w| matches!(w, "RELEASE" | "SHIP")) {
        "ship"
    } else if climb || has(&|w| numbered(w, "FIX") || matches!(w, "FIXES" | "FOLLOWUP" | "FOLLOWUPS")) {
        FIX
    } else if cont || has(&|w| numbered(w, "CONT") || finish(w)) {
        "continuation"
    } else if has(&|w| matches!(w, "RESEARCH" | "AUDIT" | "SURVEY" | "INVESTIGATE")) {
        "research"
    } else {
        "build"
    }
}

/// The task kind of a dogfood row: its `task_kind` field, else derived from
/// its brief, lane and `climb`/`continue` flags as [`task_kind`] does.
pub fn row_task(v: &Value) -> &'static str {
    if row_kind(v) == BRIEF_WRITER {
        return BRIEF_WRITER;
    }
    if let Some(k) = v["task_kind"].as_str().and_then(|k| TASK_KINDS.iter().find(|t| **t == k)) {
        return k;
    }
    task_kind_of(
        v["brief"].as_str().unwrap_or(""),
        v["lane"].as_str().unwrap_or(""),
        v["climb"].as_bool() == Some(true),
        v["continue"].as_bool() == Some(true),
    )
}

/// Launches of one task kind the explore counter has counted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KindCount {
    /// Counted routed launches of the kind (explore launches included).
    pub routed: usize,
    /// Of them, explore launches.
    pub explored: usize,
}

/// Whether a due explore may fall on a launch of task kind `task`: only a kind
/// whose explored share of its own launches is at or below the overall share
/// (`explored_k * routed_all <= explored_all * routed_k`), or a kind with no
/// launches yet, so each kind is explored at about the same rate
/// (journal:TASK-JUDGE:0386, 0395). Rates, not counts: equal counts would
/// leave a common kind exploring mostly through the overdue escape.
/// `overdue` (a whole extra cadence has passed since the last explore)
/// allows any kind, so a rare kind cannot hold the explores off for good.
pub fn spread_allows(task: &str, kinds: &BTreeMap<String, KindCount>, overdue: bool) -> bool {
    let mine = kinds.get(task).copied().unwrap_or_default();
    let (routed, explored) = kinds.values().fold((0, 0), |(r, x), k| (r + k.routed, x + k.explored));
    overdue || mine.routed == 0 || mine.explored * routed <= explored * mine.routed
}

/// The run a `Judge: continue` launch continues: the lane's last row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Continued {
    /// The pair that run launched at (`model/effort`).
    pub pair: Option<String>,
    /// Its agent id, else its tool use id.
    pub run: Option<String>,
}

fn pair(p: &(String, String)) -> String {
    format!("{}/{}", p.0, p.1)
}

/// When the explore launch is next, for the advisory and denial text.
pub fn explore_text(map: &RulesMap, pick: &(String, String), since: usize, every: usize) -> String {
    match rung_below(map, pick) {
        _ if !due(since, every) => {
            let n = every - 1 - since;
            format!("explore launch not due ({n} routed launch{} until it)", if n == 1 { "" } else { "es" })
        }
        Some(r) => format!(
            "explore launch DUE: launch at {} with a `Judge: explore` line (or at another pair with `Judge: explore <model>/<effort>`)",
            pair(&r)
        ),
        None => format!(
            "explore launch due, but {} is the map's lowest rung: name another pair with `Judge: explore <model>/<effort>` (the map's rungs: {})",
            pair(pick),
            rung_list(map)
        ),
    }
}

/// The map's rungs as `a, b, c`.
fn rung_list(map: &RulesMap) -> String {
    rungs(map).iter().map(pair).collect::<Vec<_>>().join(", ")
}

/// The launch's standing beside its brief: the explore counter, the
/// cadence, the lane's last row and the speculative rule.
#[derive(Debug, Clone)]
pub struct Ctx<'a> {
    /// Routed launches since the last explore ([`Counter`]).
    pub since: usize,
    /// `orchestrate.judge.explore_every`.
    pub every: usize,
    /// The per-score cadences with their counters, for the configured scores
    /// (`orchestrate.judge.explore_every_by_score`).
    pub by_score: BTreeMap<usize, (crate::taskjudge::ScoreCadence, ScoreCount)>,
    /// The lane's last dogfood row, or why it cannot be had ([`last_for`]);
    /// read for a climb or a continue only; for a fix round, its parent
    /// launch ([`fix_parent_for`]).
    pub last: Result<LastRow, String>,
    /// The speculative rule's pair, when the rule is on and the brief says
    /// `Acceptance: none named`.
    pub speculative: Option<&'a (String, String)>,
    /// The launch's task kind ([`task_kind`]); a [`FIX`] launch also needs
    /// `last` (its parent, [`fix_parent`]).
    pub task: &'static str,
    /// Per task kind, the launches and explores the counter has seen.
    pub kinds: BTreeMap<String, KindCount>,
}

/// The verdict on a builder launch: `Ok` with its row facts, or `Err` with
/// the denial text (which names the pick and the explore state).
/// `scored` is the classifier's pick or why it has none.
///
/// A fix round (`ctx.task`, [`FIX`]) with no Brandon-named, speculative,
/// climb or continue line is routed at or below its parent launch's launched
/// cell ([`fix_cell`]; the parent is its PR's base launch, [`fix_parent`]) before the
/// cadence runs, so its explore is a rung below that. The classifier's own
/// pick, the parent and the task kind go to the row ([`Task`]).
pub fn decide(scored: Result<ClassPick, String>, map: &RulesMap, ask: &Ask, model: &str, effort: &str, ctx: &Ctx) -> Result<Admit, String> {
    let mut task = Task { kind: ctx.task, ..Task::default() };
    let mut scored = scored;
    if ctx.task == FIX && ctx.speculative.is_none() && matches!(ask, Ask::Plain | Ask::Explore | Ask::ExploreAt(..)) {
        if let (Ok(p), Ok(last)) = (&mut scored, &ctx.last) {
            if let Some(lp) = &last.pair {
                task.parent = Some(Continued { pair: Some(pair(lp)), run: last.agent_id.clone().or_else(|| last.tool_use_id.clone()) });
                task.parent_match = last.parent_match;
                let cap = fix_cell(lp);
                let cur = (p.model.clone(), p.effort.clone());
                if rank(&cur) > rank(&cap) {
                    task.lowered_from = Some(pair(&cur));
                    (p.model, p.effort) = cap;
                }
            }
        }
    }
    decide_inner(scored, map, ask, model, effort, ctx).map(|mut a| {
        a.task = task;
        a
    })
}

fn decide_inner(scored: Result<ClassPick, String>, map: &RulesMap, ask: &Ask, model: &str, effort: &str, ctx: &Ctx) -> Result<Admit, String> {
    let (m, e) = launched(model, effort);
    let shown = format!(
        "{}/{}",
        m.unwrap_or(if model.is_empty() { "(none)" } else { model }),
        e.unwrap_or(if effort.is_empty() { "(none)" } else { effort })
    );
    let missing = if e.is_none() { " (a launch must pass effort)" } else { "" };
    let ok = |launch: &(String, String)| m == Some(launch.0.as_str()) && e == Some(launch.1.as_str());
    let (pick, unavailable) = match scored {
        Ok(p) => (Some(p), None),
        Err(why) => (None, Some(why)),
    };
    let why = unavailable.as_deref().map(|w| format!(" (classifier unavailable: {w})")).unwrap_or_default();
    if let Ask::BrandonNamed(bm, be) = ask {
        if m != Some(bm.as_str()) || e != Some(be.as_str()) {
            return Err(format!("atlas judge (enforced): the Judge line names {bm}/{be} (brandon-named) but the launch asks {shown}; pass model {bm:?} and effort {be:?}."));
        }
        let line = format!("atlas judge (enforced): brandon-named {bm}/{be}; logged, not counted{why}.");
        return Ok(Admit {
            pick,
            launched: shown,
            explore: false,
            brandon_named: true,
            speculative: false,
            climb: false,
            continued: None,
            unavailable,
            line,
            score_cadence: None,
            task: Task::default(),
        });
    }
    if let Ask::Malformed(marker, text) = ask {
        let written = if text.is_empty() { (*marker).to_string() } else { format!("{marker} {text}") };
        return Err(format!(
            "atlas judge (enforced): `Judge: {written}` names no model/effort pair; write it as `Judge: {marker} <model>/<effort>` (models {}, efforts {}){}.",
            MODELS.join(", "),
            EFFORTS.join(", "),
            if *marker == "explore" { ", or a bare `Judge: explore` for the rung below the pick" } else { "" }
        ));
    }
    // A continuation follows a prior run of the lane (its row names the run),
    // and is then judged on its own brief like a routed launch.
    let cont = match ask {
        Ask::Continue(run) => {
            let deny = |what: String| Err(format!("atlas judge (enforced): `Judge: continue` continues the lane's last run, {what}."));
            let last = match &ctx.last {
                Ok(l) => l,
                Err(why) => return deny(format!("but {why}")),
            };
            if let Some(r) = run.as_deref().filter(|r| last.agent_id.as_deref() != Some(*r) && last.tool_use_id.as_deref() != Some(*r)) {
                return deny(format!(
                    "but names run {r}, which is not the lane's last row (dogfood row {}, agent {})",
                    last.row,
                    last.agent_id.as_deref().unwrap_or("not yet filled")
                ));
            }
            Some(Continued { pair: last.pair.as_ref().map(pair), run: last.agent_id.clone().or_else(|| last.tool_use_id.clone()) })
        }
        _ => None,
    };
    if let Some(sp) = ctx.speculative {
        if let Some(marker) = ask.explore().map(|_| "explore").or(ask.climb().map(|_| "climb")) {
            return Err(format!(
                "atlas judge (enforced): a speculative brief (Acceptance: none named) is neither explored nor climbed; launch at {} without the {marker} line.",
                pair(sp)
            ));
        }
        if !ok(sp) {
            return Err(format!(
                "atlas judge (enforced): the brief says `Acceptance: none named`, so the speculative rule picks {}; the launch asks {shown}{missing}: pass model {:?} and effort {:?}.",
                pair(sp),
                sp.0,
                sp.1
            ));
        }
        let line = format!("atlas judge (enforced): speculative brief (Acceptance: none named) at {}; logged, not counted{why}.", pair(sp));
        return Ok(Admit {
            pick,
            launched: shown,
            explore: false,
            brandon_named: false,
            speculative: true,
            climb: false,
            continued: cont,
            unavailable,
            line,
            score_cadence: None,
            task: Task::default(),
        });
    }
    // With no pick a continuation cannot be re-judged: it keeps the continued
    // run's pair (the rule before re-judging) rather than being denied.
    if let (None, Some(c), Ok(last)) = (&pick, &cont, &ctx.last) {
        let deny = |what: String| {
            Err(format!("atlas judge (enforced): classifier unavailable: {}; `Judge: continue` keeps the pair of the lane's last run, {what}.", unavailable.as_deref().unwrap_or_default()))
        };
        let Some(lp) = &last.pair else {
            return deny(format!("but its row (dogfood row {}) names no model/effort pair", last.row));
        };
        if brandon_tier(lp) {
            return deny(format!("{} (dogfood row {}), and {}", pair(lp), last.row, brandon_call(lp)));
        }
        if !ok(lp) {
            return deny(format!("{} (dogfood row {}); the launch asks {shown}{missing}: pass model {:?} and effort {:?}", pair(lp), last.row, lp.0, lp.1));
        }
        let line = format!(
            "atlas judge (enforced): continue launch at {} (the lane's last run, dogfood row {}, kept: no pick to re-judge){why}; logged, not counted.",
            pair(lp),
            last.row
        );
        return Ok(Admit {
            pick,
            launched: shown,
            explore: false,
            brandon_named: false,
            speculative: false,
            climb: false,
            continued: Some(c.clone()),
            unavailable,
            line,
            score_cadence: None,
            task: Task::default(),
        });
    }
    let Some(p) = pick else {
        return Err(format!("atlas judge (enforced): classifier unavailable: {}; no pick, so no launch.", unavailable.unwrap_or_default()));
    };
    let want = (p.model.clone(), p.effort.clone());
    let head = format!("the pick is {} (demand score {}, {})", pair(&want), p.score, p.source);
    let below = rung_below(map, &want);
    // A score with a cadence that has launches left uses its own counters;
    // otherwise the default cadence and counter apply.
    let own = ctx.by_score.get(&p.score).filter(|(c, n)| n.routed < c.launches);
    let (since, every, applied) = match own {
        Some((c, n)) => (n.since, c.every, Some(p.score)),
        None => (ctx.since, ctx.every, None),
    };
    let cadence_due = due(since, every);
    let spread = spread_allows(ctx.task, &ctx.kinds, since + 1 >= 2 * every);
    let is_due = cadence_due && spread;
    let cadence = match (own, ctx.by_score.get(&p.score)) {
        (Some((c, n)), _) => format!(" [score {} cadence: every {}, {} of {} launches left]", p.score, c.every, c.launches - n.routed, c.launches),
        (None, Some((c, _))) => format!(" [default cadence: every {}; the score {} cadence is spent after {} launches]", ctx.every, p.score, c.launches),
        (None, None) => String::new(),
    };
    let expl = if cont.is_some() {
        "a continuation is not an explore (the counter is unchanged)".to_string()
    } else if cadence_due && !spread {
        format!(
            "the explore launch is due but spread over task kinds: {} launches are explored above the overall rate, so it falls on a less-explored kind (it stays due){cadence}",
            ctx.task
        )
    } else {
        explore_text(map, &want, since, every) + &cadence
    };
    if let Ask::Climb(cm, ce, run) = ask {
        let c = (cm.clone(), ce.clone());
        let deny = |what: String| Err(format!("atlas judge (enforced): `Judge: climb {}` {what}; {head}.", pair(&c)));
        let last = match &ctx.last {
            Ok(l) => l,
            Err(why) => return deny(format!("follows a failed run, but {why}")),
        };
        let Some(from) = &last.pair else {
            return deny(format!("follows the lane's last run, but its row (dogfood row {}) names no model/effort pair", last.row));
        };
        // A failed explore below the pick climbs back to the pick, at most
        // the top rung under it (a pick that is Brandon's call), and only
        // when that is above the failed run.
        let back = last
            .back_to
            .as_ref()
            .map(|b| if brandon_tier(b) { ladder_cap(b) } else { b.clone() })
            .filter(|b| rank(b) > rank(from));
        let Some(next) = back.clone().or_else(|| next_rung(from)) else {
            return deny(format!(
                "follows {} (dogfood row {}): top rung reached; fable/max is Brandon's call (Judge: brandon-named): ask Brandon, then launch with `Judge: brandon-named fable/max`",
                pair(from),
                last.row
            ));
        };
        if let Some(r) = run.as_deref().filter(|r| last.agent_id.as_deref() != Some(*r) && last.tool_use_id.as_deref() != Some(*r)) {
            return deny(format!(
                "names run {r}, which is not the lane's last row (dogfood row {}, agent {}): a climb follows the lane's last run, and a climb from it runs at {}",
                last.row,
                last.agent_id.as_deref().unwrap_or("not yet filled"),
                pair(&next)
            ));
        }
        if brandon_tier(&c) {
            return deny(format!("is never a climb: {}; a climb from {} runs at {}", brandon_call(&c), pair(from), pair(&next)));
        }
        if let (true, Some(b)) = (c != next, back.as_ref().and(last.back_to.as_ref())) {
            let to = if brandon_tier(b) {
                format!("{}, the top rung under the pick {} (Brandon's call)", pair(&next), pair(b))
            } else {
                format!("the pick, {}", pair(&next))
            };
            return deny(format!(
                "is not the climb from the failed explore at {} (dogfood row {}): a failed explore below the pick climbs back to {to}",
                pair(from),
                last.row
            ));
        }
        if c != next {
            return deny(format!(
                "is not one rung above the failed run's {} (dogfood row {}): a climb runs at exactly {} (the ladder {})",
                pair(from),
                last.row,
                pair(&next),
                ladder_list()
            ));
        }
        if !ok(&c) {
            return Err(format!("atlas judge (enforced): the Judge line names climb {} but the launch asks {shown}{missing}; pass model {cm:?} and effort {ce:?}.", pair(&c)));
        }
        let line = format!("atlas judge (enforced): climb launch at {} ({head}); logged, not counted.", pair(&c));
        return Ok(Admit {
            pick: Some(p),
            launched: shown,
            explore: false,
            brandon_named: false,
            speculative: false,
            climb: true,
            continued: None,
            unavailable: None,
            line,
            score_cadence: None,
            task: Task::default(),
        });
    }
    if let Ask::ExploreAt(xm, xe) = ask {
        let x = (xm.clone(), xe.clone());
        let deny = |what: String| Err(format!("atlas judge (enforced): `Judge: explore {}` {what}; {head}.", pair(&x)));
        if brandon_tier(&x) {
            return deny(format!("is never an explore: {}", brandon_call(&x)));
        }
        if x == want {
            return deny("is the pick, not an explore: launch at it without the explore line".into());
        }
        if !is_due {
            return deny(format!("but {expl}. Launch at {} without the explore line", pair(&want)));
        }
        if !ok(&x) {
            return deny(format!("names {} but the launch asks {shown}{missing}: pass model {:?} and effort {:?}", pair(&x), x.0, x.1));
        }
        let line = format!("atlas judge (enforced): explore launch at {} (named pair; {head}); counter reset{cadence}.", pair(&x));
        return Ok(Admit {
            pick: Some(p),
            launched: shown,
            explore: true,
            brandon_named: false,
            speculative: false,
            climb: false,
            continued: None,
            unavailable: None,
            line,
            score_cadence: applied,
            task: Task::default(),
        });
    }
    if *ask == Ask::Explore {
        return match (&below, is_due) {
            (Some(r), true) if ok(r) => {
                let line = format!("atlas judge (enforced): explore launch at {} ({head}); counter reset{cadence}.", pair(r));
                Ok(Admit {
                    pick: Some(p),
                    launched: shown,
                    explore: true,
                    brandon_named: false,
                    speculative: false,
                    climb: false,
                    continued: None,
                    unavailable: None,
                    line,
                    score_cadence: applied,
                    task: Task::default(),
                })
            }
            (Some(r), true) => Err(format!("atlas judge (enforced): an explore launch runs at exactly {}, one rung below the pick, but the launch asks {shown}{missing}; {head}.", pair(r))),
            _ => Err(format!("atlas judge (enforced): `Judge: explore` but {expl}; {head}. Launch at {} without the explore line.", pair(&want))),
        };
    }
    // A continuation is never an explore: it neither waits for the cadence nor resets it.
    if let (Some(r), true, None) = (&below, is_due, &cont) {
        return Err(format!("atlas judge (enforced): the explore launch is due: launch at {} with a `Judge: explore` line (the launch asks {shown}); {head}{cadence}.", pair(r)));
    }
    // A pick that is Brandon's call runs at the top ladder rung under it
    // unless he names it (TASK-JUDGE 0306).
    let tier = brandon_tier(&want);
    let run_at = if tier { ladder_cap(&want) } else { want.clone() };
    if tier && ok(&want) {
        return Err(format!(
            "atlas judge (enforced): {head}, and {}; without it launch at {}, the top rung under it.",
            brandon_call(&want),
            pair(&run_at)
        ));
    }
    if !ok(&run_at) {
        let note =
            if tier { format!(" ({}; without it the launch runs at the top rung under it)", brandon_call(&want)) } else { String::new() };
        return Err(format!(
            "atlas judge (enforced): the launch asks {shown}{missing}; {head}{note}: pass model {:?} and effort {:?}. {expl}.",
            run_at.0, run_at.1
        ));
    }
    let line = if let Some(c) = &cont {
        let from = c.pair.as_deref().unwrap_or("an unknown pair");
        let top = if tier { format!(", the top rung under the pick ({})", brandon_call(&want)) } else { String::new() };
        format!("atlas judge (enforced): continue launch at {}{top}, re-judged on its own brief (continues {from}), {head}; logged, not counted.", pair(&run_at))
    } else if tier {
        format!(
            "atlas judge (enforced): launch at {}, the top rung under the pick, {head} ({}); {expl}.",
            pair(&run_at),
            brandon_call(&want)
        )
    } else {
        // A launch at its pick says nothing (its row is still logged).
        String::new()
    };
    Ok(Admit {
        pick: Some(p),
        launched: shown,
        explore: false,
        brandon_named: false,
        speculative: false,
        climb: false,
        continued: cont,
        unavailable: None,
        line,
        score_cadence: applied,
        task: Task::default(),
    })
}

/// The kind of a launch, for the judge: the one function the launch hook,
/// the advisory line and `note op=judge` all use, so they report the same
/// pick. A builder is a launch [`crate::orchestrate::classify_source`] holds
/// as one by its `Kind:` line, its `subagent_type` map or worktree
/// isolation; a reviewer or research launch named only by its type map is
/// that kind; anything else is [`crate::taskjudge::launch_kind`]'s.
/// A brief writer, by its `Kind:` line or its type, is [`BRIEF_WRITER`]. Two
/// guesses are not made (S4): a `fork` is `other` (it inherits its parent's
/// model, so no pair can be held, whatever its `Kind:` line), and an Explore
/// or Plan agent with no `Kind:` line is `other`, not research. A launch
/// description is never read as a kind.
pub fn kind_of(s: &crate::orchestrate::OrchSettings, brief: &str, ty: &str, isolation: &str) -> &'static str {
    use crate::orchestrate::{classify_source, Kind, KindSource};
    if ty.trim().eq_ignore_ascii_case("fork") {
        return "other";
    }
    match classify_source(s, brief, ty, isolation) {
        (Kind::Research | Kind::BriefWriter, KindSource::Type) if ["explore", "plan"].iter().any(|t| ty.trim().eq_ignore_ascii_case(t)) => {
            "other"
        }
        (Kind::Builder, KindSource::Line | KindSource::Type | KindSource::Worktree) => BUILDER,
        (Kind::BriefWriter, KindSource::Line | KindSource::Type) => BRIEF_WRITER,
        (Kind::Reviewer, KindSource::Type) => "reviewer",
        (Kind::Research, KindSource::Type) => "research",
        _ => crate::taskjudge::launch_kind(brief),
    }
}

/// The kind a dogfood row was written for; a row with no `kind` field is a
/// builder row (every row before the hook logged all agent kinds).
pub fn row_kind(v: &Value) -> &str {
    v["kind"].as_str().filter(|k| !k.is_empty()).unwrap_or(BUILDER)
}

/// The verdict on a launch that is not a builder's (a reviewer, research or
/// other launch, `kind`): `Ok` with its row facts, `Err` with the denial.
///
/// The rule per kind, in one place:
/// - The explore cadence, `Judge: explore`, `Judge: climb` and the counter
///   are builders' alone. An explore compares a cheaper pair's outcome with
///   the pick's, and only a builder's outcome (its gates) is graded that way;
///   a reviewer's pick is often the map's lowest rung, which has no rung
///   below, and a research or other launch has no outcome to compare. Such a
///   line is denied; a non-builder row is never counted and never resets the
///   counter.
/// - A reviewer or research launch that has a pick launches at it (for a
///   pick that is Brandon's call, at the top rung under it, as a builder).
/// - An `other` launch (a fork, a web fetch, a guide) is logged with its pick
///   when it has one and is never denied for its pair: no rule says what it
///   should cost.
/// - A launch with no pick (no brief named, or the classifier cannot score)
///   is admitted at its own pair and logged with the reason: only a builder
///   is held to a brief.
/// - A launch at a Brandon's-call pair (xhigh or max effort) is denied on
///   every path, with a pick or without, unless it carries `Judge:
///   brandon-named <pair>` (S3).
/// - `Judge: explore`, `Judge: climb` and a malformed `Judge:` line are
///   denied for an `other` launch too, before its early return: "never
///   denied for its pair" is about the pair, not the line (N2).
/// - `Judge: brandon-named <pair>` is honoured as for a builder;
///   `Judge: continue` is read as a plain launch.
pub fn decide_other(kind: &str, scored: Result<ClassPick, String>, ask: &Ask, model: &str, effort: &str) -> Result<Admit, String> {
    let (m, e) = launched(model, effort);
    let shown = format!(
        "{}/{}",
        m.unwrap_or(if model.is_empty() { "(none)" } else { model }),
        e.unwrap_or(if effort.is_empty() { "(none)" } else { effort })
    );
    let ok = |p: &(String, String)| m == Some(p.0.as_str()) && e == Some(p.1.as_str());
    let (pick, unavailable) = match scored {
        Ok(p) => (Some(p), None),
        Err(why) => (None, Some(why)),
    };
    let admit = |pick, unavailable, brandon_named, line| {
        Ok(Admit {
            pick,
            launched: shown.clone(),
            explore: false,
            brandon_named,
            speculative: false,
            climb: false,
            continued: None,
            unavailable,
            line,
            score_cadence: None,
            task: Task::default(),
        })
    };
    match ask {
        Ask::BrandonNamed(bm, be) => {
            if !ok(&(bm.clone(), be.clone())) {
                return Err(format!("atlas judge (enforced): the Judge line names {bm}/{be} (brandon-named) but the launch asks {shown}; pass model {bm:?} and effort {be:?}."));
            }
            let line = format!("atlas judge (enforced): {kind} launch, brandon-named {bm}/{be}; logged, not counted.");
            return admit(pick, unavailable, true, line);
        }
        Ask::Explore | Ask::ExploreAt(..) | Ask::Climb(..) | Ask::Malformed(..) => {
            return Err(format!(
                "atlas judge (enforced): a {kind} launch has no explore cadence and no climb: `Judge: explore` and `Judge: climb` are builders' only. Launch without the line."
            ));
        }
        Ask::Plain | Ask::Continue(_) => {}
    }
    // A pair that is Brandon's call (xhigh or max effort) needs his naming on
    // every path, pick or no pick (S3); `Judge: brandon-named` returned above.
    // brandon_tier reads the effort alone, so a launch passing no model
    // (the agent's frontmatter model applies) is checked too (F1).
    let tier_ask = e.map(|le| (m.unwrap_or("(none)").to_string(), le.to_string())).filter(brandon_tier);
    if let Some(lp) = tier_ask {
        return Err(format!("atlas judge (enforced): a {kind} launch asks {}, and {}.", pair(&lp), brandon_call(&lp)));
    }
    let Some(p) = pick else {
        let why = unavailable.clone().unwrap_or_default();
        let line = format!("atlas judge (enforced): {kind} launch at {shown} logged with no pick ({why}); no explore for {kind} launches.");
        return admit(None, unavailable, false, line);
    };
    let want = (p.model.clone(), p.effort.clone());
    let head = if p.source == PINNED {
        format!("the pick is {} (pinned for a {kind}, journal:TASK-JUDGE:0389)", pair(&want))
    } else {
        format!("the pick is {} (demand score {}, {})", pair(&want), p.score, p.source)
    };
    if kind == "other" {
        let line = format!("atlas judge (enforced): other launch at {shown} logged, not held to the pick; {head}.");
        return admit(Some(p), None, false, line);
    }
    let tier = brandon_tier(&want);
    let run_at = if tier { ladder_cap(&want) } else { want.clone() };
    if tier && ok(&want) {
        return Err(format!("atlas judge (enforced): {head}, and {}; without it launch at {}, the top rung under it.", brandon_call(&want), pair(&run_at)));
    }
    if !ok(&run_at) {
        let missing = if e.is_none() { " (a launch must pass effort)" } else { "" };
        return Err(format!(
            "atlas judge (enforced): the {kind} launch asks {shown}{missing}; {head}: pass model {:?} and effort {:?}. A {kind} launch is never an explore.",
            run_at.0, run_at.1
        ));
    }
    // A launch at its pick says nothing (its row is still logged).
    admit(Some(p), None, false, String::new())
}

/// The verdict on a brief-writer launch: its pick is [`BRIEF_WRITER_PAIR`]
/// with no classifier and no brief read (the brief does not exist yet when
/// its writer launches), held as [`decide_other`] holds a pick: that pair is
/// admitted, any other is denied naming it, `Judge: explore` and `Judge:
/// climb` are denied, and `Judge: brandon-named <pair>` is honoured. The row
/// logs task kind [`BRIEF_WRITER`]; it never moves the explore counter.
pub fn decide_brief_writer(ask: &Ask, model: &str, effort: &str) -> Result<Admit, String> {
    let (m, e) = BRIEF_WRITER_PAIR;
    let pin = ClassPick { score: 0, source: PINNED, model: m.to_string(), effort: e.to_string() };
    decide_other(BRIEF_WRITER, Ok(pin), ask, model, effort).map(|mut a| {
        a.task.kind = BRIEF_WRITER;
        a
    })
}

/// The dogfood log row for an admitted launch, in the log's own format:
/// `outcome` null until the review lands, `agent_id` null until the
/// agent starts (filled by [`fill_agent`]).
pub fn row(ts: &str, lane: &str, kind: &str, brief: &str, a: &Admit, tool_use_id: &str) -> String {
    let pick = a.pick.as_ref();
    json::object(400, |w| {
        w.field("ts", ts)
            .field("lane", lane)
            .field("kind", kind)
            .field("brief", brief)
            .field("score", &pick.filter(|p| p.source != PINNED).map(|p| p.score))
            .field("source", &pick.map(|p| p.source))
            .field("pick", &pick.map(|p| format!("{}/{}", p.model, p.effort)))
            .field("launched", a.launched.as_str())
            .field("explore", &a.explore)
            .field("brandon_named", &a.brandon_named)
            .field("speculative", &a.speculative)
            .field("climb", &a.climb)
            .field("continue", &a.continued.is_some())
            .field("continued_pair", &a.continued.as_ref().and_then(|c| c.pair.clone()))
            .field("continued_run", &a.continued.as_ref().and_then(|c| c.run.clone()))
            .field("task_kind", &(!a.task.kind.is_empty()).then_some(a.task.kind))
            .field("parent_pair", &a.task.parent.as_ref().and_then(|c| c.pair.clone()))
            .field("parent_run", &a.task.parent.as_ref().and_then(|c| c.run.clone()))
            .field("parent_match", &a.task.parent.as_ref().and(a.task.parent_match))
            .field("classifier_pick", &a.task.lowered_from)
            .field("classifier_unavailable", &a.unavailable)
            .field("judged_before_launch", &true)
            .field("outcome", &Value::Null)
            .field("agent_id", &Value::Null)
            .field("tool_use_id", tool_use_id);
    })
}

/// Fills `agent_id` in the log row of launch `tool_use_id`, when that row's
/// agent id is still null. The row text is otherwise unchanged.
pub fn fill_agent(log: &Path, tool_use_id: &str, agent_id: &str) -> std::io::Result<bool> {
    if tool_use_id.is_empty() || agent_id.is_empty() {
        return Ok(false);
    }
    // A bounded wait: past it the fill is held and lands at the next locked
    // write, never lost.
    let _lock = match crate::judge_outcome::lock_and_drain(log) {
        Ok(g) => g,
        Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
            eprintln!("atlas judge log {}: {e}; agent id held", log.display());
            crate::judge_outcome::hold(log, &format!("F\t{tool_use_id}\t{agent_id}"))?;
            return Ok(true);
        }
        Err(e) => return Err(e),
    };
    fill_in(log, tool_use_id, agent_id)
}

/// [`fill_agent`] without the lock: the caller holds it.
pub(crate) fn fill_in(log: &Path, tool_use_id: &str, agent_id: &str) -> std::io::Result<bool> {
    let Ok(text) = std::fs::read_to_string(log) else { return Ok(false) };
    let from = format!("\"agent_id\":null,\"tool_use_id\":{}", json::to_string(tool_use_id));
    if !text.contains(&from) {
        return Ok(false);
    }
    let to = format!("\"agent_id\":{},\"tool_use_id\":{}", json::to_string(agent_id), json::to_string(tool_use_id));
    std::fs::write(log, text.replacen(&from, &to, 1))?;
    Ok(true)
}

/// The owed outcomes: each builder, reviewer or research log row whose
/// `outcome` is null, as `dogfood row N LANE (outcome owed)` (`dogfood row N
/// LANE KIND (outcome owed)` for a reviewer or research row), oldest first.
/// An `other` row has no outcome schema (a fork, a web fetch, a guide), so it
/// is never owed. `N` is the log line number, which counts every kind's rows.
pub fn owed(log: &str) -> Vec<String> {
    log.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .filter_map(|(i, l)| {
            let v = json::parse(l).ok()?;
            let kind = row_kind(&v);
            if kind == "other" {
                return None;
            }
            let kind = if kind == BUILDER { String::new() } else { format!(" {kind}") };
            v["outcome"].is_null().then(|| format!("dogfood row {} {}{kind} (outcome owed)", i + 1, v["lane"].as_str().unwrap_or("?")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::pr_numbers;

    #[test]
    fn pr_numbers_ignores_dates() {
        for name in ["BRIEF_486_FIX1_2026-12-03.md", "BRIEF_486_FIX1_20261203.md", "BRIEF_486_FIX1_2026-12.md"] {
            assert_eq!(pr_numbers(name, "Acceptance: none"), ["486"], "{name}");
            assert_eq!(pr_numbers(name, "Acceptance: #486 stays green"), ["486", "486"], "{name}");
        }
        assert_eq!(pr_numbers("BRIEF_479_FIX2.md", ""), ["479"]);
        // A #N is never filtered, even one that reads as a year.
        assert_eq!(pr_numbers("BRIEF_X.md", "Acceptance: #2026, #12"), ["2026", "12"]);
        // A word that is not a date stays a PR number.
        assert_eq!(pr_numbers("BRIEF_2026_13_40.md", ""), ["2026", "13", "40"]);
        assert_eq!(pr_numbers("BRIEF_19991203.md", ""), ["19991203"]);
    }
}
