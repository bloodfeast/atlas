//! `atlas brief --ticket KEY --out PATH` (ORCHESTRATE-0002): a builder brief
//! drafted from a tracker issue, so a ticket can act as the brief. The draft
//! carries the judge header (Acceptance from the ticket's acceptance
//! criteria, else its description, else `none named`), a `Ticket:` line
//! (which links the lane through sync), a guessed `Kind:` and `Lane:` for the
//! orchestrator to confirm, and a short goal; never the ticket's JSON or ADF,
//! and at most [`MAX_BYTES`].

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use super::api::Client;
use super::digest::rich_md;
use super::http::{Curl, Transport};
use super::{Credential, Ctx, Settings};
use crate::json::Value;

/// The most a drafted brief holds, in bytes.
pub const MAX_BYTES: usize = 3072;

/// The usage line.
pub const USAGE: &str = "usage: atlas brief --ticket KEY --out PATH   draft a builder brief from a tracker issue (project_tracking)";

/// At most `n` characters of `s` on one line, `...` marking a cut.
fn one_line(s: &str, n: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= n {
        return flat;
    }
    let mut cut: String = flat.chars().take(n.saturating_sub(3)).collect();
    cut.push_str("...");
    cut
}

fn str_at<'a>(v: &'a Value, ptr: &str) -> &'a str {
    v.pointer(ptr).and_then(Value::as_str).unwrap_or("")
}

/// A line that heads the acceptance criteria (`## Acceptance criteria`,
/// `Acceptance Criteria:`, `**AC**`).
fn criteria_heading(line: &str) -> bool {
    let l = line.trim().trim_start_matches('#').trim().trim_matches(['*', '_', ':', ' ']).to_ascii_lowercase();
    l == "acceptance criteria" || l == "acceptance" || l == "ac"
}

/// The items under the description's acceptance criteria heading, up to the
/// next heading.
fn criteria_in(md: &str) -> Vec<String> {
    let mut lines = md.lines().skip_while(|l| !criteria_heading(l));
    if lines.next().is_none() {
        return Vec::new();
    }
    lines
        .take_while(|l| !l.trim_start().starts_with('#'))
        .map(|l| l.trim().trim_start_matches(['-', '*', '+']).trim())
        .map(|l| l.split_once(". ").filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).map_or(l, |(_, t)| t).trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// A field the issue's `names` map calls acceptance criteria (an
/// `expand=names` read), as text.
fn criteria_field(issue: &Value) -> Option<String> {
    let names = issue.get("names")?.as_object()?;
    let f = issue.get("fields")?;
    names
        .iter()
        .filter(|(_, n)| n.as_str().is_some_and(|n| n.to_ascii_lowercase().contains("acceptance")))
        .map(|(id, _)| rich_md(f.get(id).unwrap_or(&Value::Null)))
        .find(|t| !t.trim().is_empty())
}

/// The description's first paragraph, without its criteria section.
fn first_paragraph(md: &str) -> String {
    let body: Vec<&str> = md
        .lines()
        .take_while(|l| !criteria_heading(l))
        .skip_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        .take_while(|l| !l.trim().is_empty())
        .collect();
    body.join(" ")
}

/// The brief drafted from one issue (`key` as given, upper-cased).
pub fn draft(key: &str, issue: &Value) -> String {
    let key = key.trim().to_ascii_uppercase();
    let f = issue.get("fields").unwrap_or(&Value::Null);
    let summary = one_line(str_at(f, "/summary"), 160);
    let ty = str_at(f, "/issuetype/name").to_ascii_lowercase();
    let kind = if ["spike", "research", "investigation", "discovery"].iter().any(|w| ty.contains(w)) { "research" } else { "builder" };
    let desc = rich_md(f.get("description").unwrap_or(&Value::Null));
    let items = match criteria_field(issue) {
        Some(t) => {
            let c = criteria_in(&format!("## Acceptance criteria\n{t}"));
            if c.is_empty() {
                vec![t]
            } else {
                c
            }
        }
        None => criteria_in(&desc),
    };
    let acceptance = if !items.is_empty() {
        one_line(&items.join("; "), 600)
    } else if !desc.trim().is_empty() {
        one_line(&first_paragraph(&desc), 400)
    } else {
        String::new()
    };
    let acceptance = if acceptance.trim().is_empty() { "none named".to_string() } else { acceptance.trim().to_string() };
    let goal = one_line(&first_paragraph(&desc), 900);
    let mut out = format!(
        "Kind: {kind}\nLane: {key}\nTicket: {key}\nAcceptance: {acceptance}\nDeliverables: 1\nCaptures: no\nArt: no\nBuilds on: none\n\n\
         Drafted by `atlas brief --ticket {key}` from the ticket. Kind, Lane, Deliverables, Captures and Art are guessed: the orchestrator confirms them before launch.\n\n\
         # {key}: {summary}\n\nGoal: {}\n",
        if goal.is_empty() { summary.clone() } else { goal }
    );
    if out.len() > MAX_BYTES {
        let mut end = MAX_BYTES - 4;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push_str("...\n");
    }
    out
}

/// Reads issue `key` over `t` and writes its brief to `out`; the line to print.
///
/// # Errors
///
/// One line, with nothing written: a key that is not `PROJECT-123` shaped,
/// tracking not configured, a missing credential, a failed read, a path that
/// exists or cannot be written.
pub fn draft_with(
    s: Option<&Settings>,
    env: &dyn Fn(&str) -> Option<String>,
    key: &str,
    out: &Path,
    t: &dyn Transport,
) -> Result<String, String> {
    let key = key.trim().to_ascii_uppercase();
    if !super::write::issue_key_shaped(&key) {
        return Err(format!("atlas brief: {key:?} is not an issue key (PROJECT-123)"));
    }
    let s = s.ok_or("atlas brief: project tracking is not configured (no project_tracking.atlassian in the configuration; see wiki/Project-tracking.md)")?;
    if out.exists() {
        return Err(format!("atlas brief: {} already exists; name a new path", out.display()));
    }
    let cred = Credential::resolve(&s.auth, env).map_err(|m| format!("atlas brief: {m}"))?;
    let sleep = |d: Duration| std::thread::sleep(d);
    let c = Client::new(s, cred, t, &sleep);
    let got = c.issue(&key).map_err(|e| format!("atlas brief: {}", e.to_string().lines().next().unwrap_or("the issue read failed")))?;
    let text = draft(&key, &got.value);
    std::fs::write(out, &text).map_err(|e| format!("atlas brief: {}: {e}", out.display()))?;
    Ok(format!("atlas brief: drafted {} from {key} ({} bytes); confirm its Kind and Lane, then judge it", out.display(), text.len()))
}

/// `atlas brief ARGS`.
///
/// # Errors
///
/// As [`draft_with`], or a usage error.
pub fn cli(args: &[String], ctx: &Ctx<'_>) -> Result<ExitCode, String> {
    if args.first().is_none_or(|a| matches!(a.as_str(), "-h" | "--help" | "help")) {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    let flag = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).filter(|v| !v.starts_with("--"));
    let (Some(key), Some(out)) = (flag("--ticket"), flag("--out")) else {
        return Err(format!("atlas brief: --ticket KEY and --out PATH are both needed\n{USAGE}"));
    };
    let line = draft_with(ctx.settings, ctx.env, key, Path::new(out), &Curl::default())?;
    println!("{line}");
    Ok(ExitCode::SUCCESS)
}
