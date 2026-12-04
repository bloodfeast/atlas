//! ORCHESTRATE-0002: `atlas brief --ticket KEY --out PATH` drafts a compact
//! builder brief from a tracker issue (a fixture transport, no live Jira),
//! and the draft passes the judge's header check.

use super::api::tests::{ok, settings, Script};
use super::brief::{draft, draft_with, MAX_BYTES};
use crate::json::{self, Value};

fn env(n: &str) -> Option<String> {
    match n {
        "E" => Some("e@example.com".into()),
        "T" => Some("SENTINEL-token".into()),
        _ => None,
    }
}

fn temp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("atlas-brief-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// An issue whose description holds an acceptance criteria section (ADF).
const ISSUE: &str = r#"{"key":"PROJ-12","fields":{"summary":"Cart keeps a stale price","issuetype":{"name":"Bug"},"description":{"type":"doc","version":1,"content":[
 {"type":"paragraph","content":[{"type":"text","text":"When a cart holds an item whose price changed, checkout shows the old price."}]},
 {"type":"heading","attrs":{"level":2},"content":[{"type":"text","text":"Acceptance criteria"}]},
 {"type":"bulletList","content":[
  {"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"checkout shows the current price"}]}]},
  {"type":"listItem","content":[{"type":"paragraph","content":[{"type":"text","text":"a changed price is flagged in the cart"}]}]}]}]}}}"#;

fn fixture() -> Value {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/atlassian/jira-issue.json");
    json::parse(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn line<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines().find_map(|l| l.strip_prefix(key)).unwrap_or_else(|| panic!("no {key} line in:\n{text}")).trim()
}

#[test]
fn ticket_brief_passes_require_header() {
    let dir = temp("ok");
    let out = dir.join("BRIEF_PROJ_12.md");
    let t = Script::new(vec![Ok(ok(ISSUE))]);
    let s = settings("https://example.atlassian.net", true);
    let said = draft_with(Some(&s), &env, "proj-12", &out, &t).unwrap();
    assert!(said.contains("PROJ-12"), "{said}");
    assert_eq!(t.seen.borrow().len(), 1, "one issue read");
    let text = std::fs::read_to_string(&out).unwrap();
    // The header lines, Kind and Lane marked as guesses to confirm.
    assert_eq!(crate::orchestrate::brief_kind(&text), Some(crate::orchestrate::Kind::Builder));
    assert_eq!(crate::lanes::declared(&text).lane.as_deref(), Some("PROJ-12"));
    assert_eq!(crate::lanes::declared(&text).tickets, ["PROJ-12"]);
    assert!(text.to_ascii_lowercase().contains("guessed") && text.contains("confirm"), "{text}");
    assert_eq!(line(&text, "Ticket:"), "PROJ-12");
    let acc = line(&text, "Acceptance:");
    assert!(acc.contains("checkout shows the current price") && acc.contains("a changed price is flagged"), "from the criteria: {acc}");
    for k in ["Deliverables:", "Captures:", "Art:", "Builds on:"] {
        line(&text, k);
    }
    assert!(text.contains("Cart keeps a stale price"), "a short goal: {text}");
    // Compact: no raw ticket JSON or ADF, under the stated cap.
    assert!(text.len() <= MAX_BYTES && !text.contains("\"type\"") && !text.contains("{\""), "{text}");
    // The judge's header check passes on it.
    let prompt = format!("Kind: builder\nLane: PROJ-12\nYour brief is {}; read it.", out.display());
    let b = crate::taskjudge::check_brief(&prompt, true).unwrap();
    assert!(b.header.missing().is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn ticket_brief_falls_back_and_stays_compact() {
    // No criteria: the description; neither: none named.
    let desc = json::parse(r#"{"key":"PROJ-3","fields":{"summary":"S","description":"Fix the login redirect.\nIt loops."}}"#).unwrap();
    assert_eq!(line(&draft("PROJ-3", &desc), "Acceptance:"), "Fix the login redirect. It loops.");
    let bare = json::parse(r#"{"key":"PROJ-4","fields":{"summary":"S"}}"#).unwrap();
    assert_eq!(line(&draft("PROJ-4", &bare), "Acceptance:"), "none named");
    // A research-shaped issue type guesses research.
    let spike = json::parse(r#"{"key":"PROJ-5","fields":{"summary":"S","issuetype":{"name":"Spike"}}}"#).unwrap();
    assert_eq!(crate::orchestrate::brief_kind(&draft("PROJ-5", &spike)), Some(crate::orchestrate::Kind::Research));
    // A full real-shaped issue stays under the cap, without its JSON.
    let big = draft("PROJ-123", &fixture());
    assert!(big.len() <= MAX_BYTES && !big.contains("customfield_") && !big.contains("\"type\""), "{} bytes:\n{big}", big.len());
}

#[test]
fn ticket_brief_refuses_a_bad_key_or_no_tracking() {
    let dir = temp("refuse");
    let out = dir.join("BRIEF_X.md");
    let s = settings("https://example.atlassian.net", true);
    let t = Script::new(vec![Ok(ok(ISSUE))]);
    let e = draft_with(Some(&s), &env, "not a key", &out, &t).unwrap_err();
    assert!(e.contains("issue key") && !e.contains('\n'), "{e}");
    let e = draft_with(None, &env, "PROJ-12", &out, &t).unwrap_err();
    assert!(e.contains("project_tracking") && !e.contains('\n'), "{e}");
    assert!(t.seen.borrow().is_empty(), "nothing asked of the tracker");
    assert!(!out.exists(), "nothing written");
    let _ = std::fs::remove_dir_all(dir);
}
