//! Guided orchestrate mode (ORCHESTRATE-0002, `orchestrate.guided`, on by
//! default): advisory lines that push an orchestrator toward the loop the
//! orchestrate skill teaches (brief, judge, launch, review at hand-back,
//! merge). Nothing here denies; the caps, the brief rule, the enforced judge
//! and the review gate stay their own opt-in settings (Q-OR1). Each line is
//! said once a session (this process's memory, as the drift line is; a
//! command hook, a process per event, says none of them).

use std::collections::{HashMap, HashSet};

use super::{held_builder, HookAnswer, HookEvent, Hooks};

/// The first-run card's opening, on a session's first Agent launch.
pub const GUIDED_CARD: &str = "atlas guided: the orchestrate loop";

/// The nudge on a builder launch that names no readable brief.
pub const GUIDED_NO_BRIEF: &str = "atlas guided: this builder launch has no brief";

/// The line after a builder hands back a PR no review entry reads.
pub const GUIDED_REVIEW_OWED: &str = "atlas guided: review owed";

/// The warning on a merge whose head no review entry reads.
pub const GUIDED_UNREVIEWED_MERGE: &str = "atlas guided: unreviewed merge";

/// How to turn the lines off, at the end of each.
const OFF: &str = "`orchestrate.guided: false` turns these lines off.";

/// The most (session, what) pairs [`Guided`] holds. One more clears the set
/// (in a long session, a nudge already said may then be said once more), so
/// the set cannot grow for the life of the process.
const GUIDED_SAID_CAP: usize = 256;

/// What guided mode has said, for the live session. The server serves one
/// live session at a time, so a new session id ends the old one: its said
/// pairs and owed lines are dropped then (see [`Guided::enter`]), and the
/// said set is bounded by [`GUIDED_SAID_CAP`] within a session.
#[derive(Debug, Default)]
pub(super) struct Guided {
    /// The session the state below belongs to.
    session: String,
    /// (session, what) pairs already said.
    said: HashSet<(String, String)>,
    /// Review-owed lines waiting for the session's next call: (key, line).
    owed: HashMap<String, Vec<(String, String)>>,
}

impl Guided {
    /// A call from `session`: on a new session id, every other session's
    /// said pairs and owed lines are dropped. An empty id changes nothing.
    fn enter(&mut self, session: &str) {
        if session.is_empty() || self.session == session {
            return;
        }
        session.clone_into(&mut self.session);
        self.said.retain(|(s, _)| s == session);
        self.owed.retain(|s, _| s == session);
    }
}

#[cfg(test)]
impl Guided {
    /// How many (session, what) pairs are held.
    pub(super) fn said_len(&self) -> usize {
        self.said.len()
    }

    /// How many review-owed lines are queued, across sessions.
    pub(super) fn owed_len(&self) -> usize {
        self.owed.values().map(Vec::len).sum()
    }
}

/// The PRs a hand-back opened, at most three, so an older PR it only
/// mentions ("Rebased on PR #487") is not owed a review: each PR URL, with
/// its repo; else the number after "opened" or "PR is up", or in "PR #12 is
/// up"; else every number it names (`PR #12`, `PR 12`, `pull/12`).
pub(super) fn prs_named(text: &str) -> Vec<crate::reviews::Pr> {
    let mut urls: Vec<crate::reviews::Pr> = Vec::new();
    for word in text.split_whitespace().filter(|w| w.contains("/pull/")) {
        let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        let pr = crate::reviews::Pr::parse(word, None).filter(|p| p.repo.as_deref().is_some_and(|r| r.contains('/')));
        if let Some(pr) = pr.filter(|p| !urls.contains(p)) {
            urls.push(pr);
        }
    }
    if !urls.is_empty() {
        urls.truncate(3);
        return urls;
    }
    let lower = text.to_ascii_lowercase();
    let refs = scan(&lower);
    let mut own: Vec<u64> = refs.iter().filter(|(end, _)| lower[*end..].trim_start().starts_with("is up")).map(|(_, n)| *n).collect();
    for anchor in ["opened", "pr is up"] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(anchor) {
            from += i + anchor.len();
            let rest = &lower[from..];
            // Up to the first digit, within the clause and 24 characters.
            let gap: String = rest.chars().take_while(|c| !c.is_ascii_digit() && !matches!(c, '.' | ';' | '\n')).take(24).collect();
            let digits: String = rest[gap.len()..].chars().take_while(char::is_ascii_digit).collect();
            let named = gap.contains('#') || gap.contains("pr") || gap.contains("pull/");
            if let (true, Ok(n)) = (named, digits.parse::<u64>()) {
                own.push(n);
            }
        }
    }
    let mut out: Vec<u64> = Vec::new();
    for n in if own.is_empty() { refs.iter().map(|(_, n)| *n).collect() } else { own } {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out.truncate(3);
    out.into_iter().map(|number| crate::reviews::Pr { repo: None, number }).collect()
}

/// Every PR reference in `lower` (lowercased text), in pattern order: where
/// its digits end, and its number.
fn scan(lower: &str) -> Vec<(usize, u64)> {
    let b = lower.as_bytes();
    let mut out: Vec<(usize, u64)> = Vec::new();
    for pat in ["pull/", "pr #", "pr#", "pr "] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(pat) {
            let start = from + i;
            from = start + pat.len();
            if pat != "pull/" && start > 0 && b[start - 1].is_ascii_alphanumeric() {
                continue;
            }
            let mut j = start + pat.len();
            if pat == "pr " && b.get(j) == Some(&b'#') {
                j += 1;
            }
            let n: String = lower[j..].chars().take_while(char::is_ascii_digit).collect();
            if let Ok(v) = n.parse::<u64>() {
                out.push((j + n.len(), v));
            }
        }
    }
    out
}

fn push(a: &mut HookAnswer, line: &str) {
    if !a.context.is_empty() {
        a.context.push('\n');
    }
    a.context.push_str(line);
}

impl Hooks {
    fn guided_on(&self) -> bool {
        self.settings.orchestrate.guided && !self.command_hook
    }

    /// True the first time `what` is said in `session`.
    fn guided_once(&mut self, session: &str, what: &str) -> bool {
        let pair = (session.to_string(), what.to_string());
        if self.guided.said.len() >= GUIDED_SAID_CAP && !self.guided.said.contains(&pair) {
            self.guided.said.clear();
        }
        self.guided.said.insert(pair)
    }

    /// An Agent launch let through: the session's first gets the card; a
    /// builder launch with no readable brief gets the nudge (when the brief
    /// rule is off; on, it denies instead).
    pub(super) fn guided_launch(&mut self, ev: &HookEvent, brief: &str, a: &mut HookAnswer) {
        if !self.guided_on() || a.deny.is_some() {
            return;
        }
        self.guided.enter(&ev.session_id);
        if self.guided_once(&ev.session_id, "card") {
            push(
                a,
                &format!(
                    "{GUIDED_CARD} is brief, judge, launch, review at hand-back, merge. Give each builder a BRIEF_<NAME>.md with the judge header (or draft one from its ticket: `atlas brief --ticket KEY --out PATH`), judge it (`note op=judge`) and launch with that pick, launch a reviewer when a builder hands back a PR, and merge once a review reads its head. The orchestrate skill has the details. Said once a session; {OFF}"
                ),
            );
        }
        if self.settings.orchestrate.judge.brief_required() {
            return;
        }
        let f = |k: &str| ev.tool_input.get(k).and_then(crate::json::Value::as_str).unwrap_or("");
        if held_builder(&self.settings.orchestrate, brief, f("subagent_type"), f("isolation")).is_none() {
            return;
        }
        if crate::taskjudge::check_brief(brief, false).is_ok() || !self.guided_once(&ev.session_id, "brief") {
            return;
        }
        let tickets = crate::lanes::declared(brief).tickets;
        let line = match (crate::taskjudge::brief_path_for(brief, "builder"), tickets.first()) {
            (Some(p), Some(t)) => format!(
                "{GUIDED_NO_BRIEF} file yet ({} is missing). It is let through. Draft it from its ticket: `atlas brief --ticket {t} --out {}`, confirm its Kind and Lane, then judge it (`note op=judge`). {OFF}",
                p.display(),
                p.display()
            ),
            _ => format!(
                "{GUIDED_NO_BRIEF}. It is let through. Next time write a BRIEF_<NAME>.md with this header near its top, name its rooted path in the prompt, and judge it (`note op=judge`); a `Ticket: KEY` line can draft it (`atlas brief --ticket KEY --out PATH`). {OFF}\n{}",
                crate::taskjudge::HEADER_TEMPLATE
            ),
        };
        push(a, &line);
    }

    /// A shell merge when no review roles are set (the gate is off): a
    /// warning for each head no review entry reads; never a deny.
    pub(super) fn guided_merge(&mut self, ev: &HookEvent, a: &mut HookAnswer) {
        if !self.guided_on() || a.deny.is_some() || self.settings.orchestrate.reviews.on() {
            return;
        }
        self.guided.enter(&ev.session_id);
        let command = ev.tool_input.get("command").and_then(crate::json::Value::as_str).unwrap_or("");
        // A repeat merge of PRs this session was already warned about makes
        // no gh call: the warning is once a session, keyed on the PR number
        // (`merged:N`, beside `merge:PR@HEAD`). Decided trade-off: a PR
        // re-pushed to a new head between two merges is not warned again
        // until the server restarts or a new session id clears the state.
        let numbers: Vec<Option<u64>> = crate::reviews::merges(command)
            .iter()
            .map(|m| m.selector.as_deref().and_then(|s| crate::reviews::Pr::parse(s, None)).map(|p| p.number))
            .collect();
        if !numbers.is_empty()
            && numbers.iter().all(|n| n.is_some_and(|n| self.guided.said.contains(&(ev.session_id.clone(), format!("merged:{n}")))))
        {
            return;
        }
        let (head_of, cwd) = (self.pr_head, if ev.cwd.is_empty() { self.cwd.clone() } else { ev.cwd.clone() });
        let found = match crate::reviews::unreviewed(&self.store, command, &|m| head_of(m, &cwd)) {
            Ok(f) => f,
            Err(e) => {
                self.router.miss_text("guided merge", &e);
                return;
            }
        };
        for (pr, head) in found {
            let short: String = head.chars().take(7).collect();
            if self.guided_once(&ev.session_id, &format!("merge:{pr}@{head}")) {
                self.guided_once(&ev.session_id, &format!("merged:{}", pr.number));
                push(
                    a,
                    &format!("{GUIDED_UNREVIEWED_MERGE} of PR {pr} at head {short}: no review entry reads that head. It is not blocked; the guided loop reviews first (a `Kind: reviewer` launch naming the PR). `orchestrate.reviews.roles` makes this a gate. {OFF}"),
                );
            }
        }
    }

    /// A builder's hand-back (SubagentStop): each PR it names that no review
    /// entry covers is owed a review, said on the session's next call.
    pub(super) fn guided_handback(&mut self, ev: &HookEvent) {
        if !self.guided_on() {
            return;
        }
        self.guided.enter(&ev.session_id);
        let dir = crate::orchestrate::subagents_dir(&ev.transcript_path);
        if self.orch.kind_of(&self.settings.orchestrate, &dir, &ev.agent_id, &ev.agent_type) != crate::orchestrate::Kind::Builder {
            return;
        }
        let mut text = ev.last_message.clone();
        if let Some((r, _)) = self.handback_report.get(super::bare_agent(&ev.agent_id)) {
            text.push('\n');
            text.push_str(r);
        }
        let lane = match self.lane_of(&ev.agent_id) {
            l if l.starts_with("agent:") || l.is_empty() => "<LANE>".to_string(),
            l => l,
        };
        for pr in prs_named(&text) {
            let n = pr.number;
            match crate::reviews::reviews(&self.store, &pr) {
                Ok(rs) if rs.is_empty() => {}
                Ok(_) => continue,
                Err(e) => {
                    self.router.miss_text("guided review owed", &e);
                    continue;
                }
            }
            let key = format!("review:{pr}");
            if self.guided.said.contains(&(ev.session_id.clone(), key.clone())) {
                continue;
            }
            let line = format!(
                "{GUIDED_REVIEW_OWED} on PR {pr} (builder {} handed it back; no review entry reads it). Nothing is blocked. A ready reviewer launch:\n  Kind: reviewer\n  Lane: {lane}\n  Review PR {pr} at its head and file a `review` journal entry (role:, pr: {n}, head:, verdict:, report:).\n{OFF}",
                ev.agent_id
            );
            let q = self.guided.owed.entry(ev.session_id.clone()).or_default();
            if !q.iter().any(|(k, _)| *k == key) {
                q.push((key, line));
            }
        }
    }

    /// The session's own next call carries the review-owed lines.
    pub(super) fn guided_owed(&mut self, ev: &HookEvent, a: &mut HookAnswer) {
        self.guided.enter(&ev.session_id);
        if !ev.agent_id.is_empty() || !matches!(ev.event.as_str(), "PreToolUse" | "PostToolUse" | "UserPromptSubmit") {
            return;
        }
        let Some(q) = self.guided.owed.remove(&ev.session_id) else { return };
        for (key, line) in q {
            if self.guided_once(&ev.session_id, &key) {
                push(a, &line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::prs_named;

    fn numbers(text: &str) -> Vec<u64> {
        prs_named(text).iter().map(|p| p.number).collect()
    }

    #[test]
    fn prs_are_read_from_a_handback() {
        // The PR URL is the hand-back's own PR; the other number is only mentioned.
        assert_eq!(numbers("Opened PR #512 (https://github.com/o/r/pull/512); pr 7 too"), [512]);
        assert_eq!(numbers("Merged pull/12 and PR 13"), [12, 13]);
        assert_eq!(numbers("PR#3, sprint 4, apr 5"), [3]);
        assert!(prs_named("no pull request here").is_empty());
    }

    #[test]
    fn a_handbacks_own_pr_is_read_not_an_old_one_it_mentions() {
        let own = crate::reviews::Pr { repo: Some("o/r".into()), number: 512 };
        assert_eq!(prs_named("Rebased on PR #487. Opened PR #512 (https://github.com/o/r/pull/512)"), [own]);
        // No URL: the number after "opened" or in "PR ... is up".
        assert_eq!(numbers("Rebased on PR #487. Opened PR #512; gates green."), [512]);
        assert_eq!(numbers("Rebased on PR #487; PR #513 is up."), [513]);
        // Neither: every number the scan reads, as before.
        assert_eq!(numbers("Fixed the gate; see PR #513."), [513]);
        assert_eq!(numbers("Fixed the gate after PR #4; see PR #513."), [4, 513]);
    }
}
