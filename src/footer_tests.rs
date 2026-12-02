//! The footer's parts that need no server: its query, the lines it drops,
//! its settings.

use super::*;
use crate::config::Config;
use crate::json;
use std::path::Path;

fn cfg(text: &str) -> crate::Result<Config> {
    Config::parse(text, Path::new("b"))
}

#[test]
fn the_query_is_the_calls_text_arguments_in_order() {
    let q = query_of(&json!({"body": "last", "query": "first", "vault": "v", "key": "k", "limit": 5}));
    assert_eq!(q, "first k last");
    assert_eq!(query_of(&json!({"vault": "v", "path": "A.md"})), "");
    assert_eq!(query_of(&json!({"query": "  "})), "");
    assert_eq!(query_of(&Value::Null), "");
}

#[test]
fn the_query_is_cut_to_its_cap() {
    let q = query_of(&json!({"text": "x".repeat(QUERY_CHARS + 50)}));
    assert_eq!(q.chars().count(), QUERY_CHARS);
}

#[test]
fn lines_the_answer_shows_are_dropped() {
    let f = "related (read one with recall key=KEY):\n- a:1: first\n- b:2: second\n+3 more: recall {query}\n";
    let kept = without_shown(f, "the answer names b:2 only").unwrap();
    assert!(kept.contains("a:1") && !kept.contains("b:2") && kept.contains("+3 more") && kept.starts_with("related"), "{kept}");
    assert_eq!(without_shown(f, "a:1 and b:2"), None, "no pointer left, no footer, not a bare head");
    assert_eq!(without_shown(f, "nothing").unwrap(), f);
}

/// #444 review N2: a key is shown only as a whole key, never as the start
/// of a longer one (`journal:X:001` is not shown by `journal:X:0010`), and
/// a key at the end of a sentence or in brackets is still shown.
#[test]
fn a_pointer_is_dropped_only_for_its_whole_key() {
    let f = "related:\n- journal:X:001: the first\n- rules:r1: a rule\n";
    let kept = without_shown(f, "== journal:X:0010 journal/next\nsee rules:r10 and xrules:r1").unwrap();
    assert_eq!(kept, f, "a longer key hides no pointer");
    let kept = without_shown(f, "== journal:X:001 journal/next").unwrap();
    assert!(!kept.contains("journal:X:001:") && kept.contains("rules:r1"), "{kept}");
    assert_eq!(without_shown(f, "as journal:X:001 said (rules:r1)."), None);
    assert_eq!(without_shown(f, "rules:r1.\njournal:X:001@abc"), None);
}

#[test]
fn the_settings_default_to_off_and_1500_tokens() {
    let s = crate::memory::settings::Settings::from_config(None, Path::new("x/vaults.sqlite")).unwrap();
    assert_eq!(s.pull.footer, FooterMode::Off);
    let c = cfg(r#"{"pull": {"footer_session_tokens": 40}}"#).unwrap();
    assert_eq!(crate::memory::settings::Settings::from_config(Some(&c), Path::new("x/vaults.sqlite")).unwrap().pull.footer, FooterMode::Off);
    assert_eq!(s.pull.footer_session_tokens, 1_500);
    let c = cfg(r#"{"pull": {"footer": "on", "footer_session_tokens": 40}}"#).unwrap();
    let s = crate::memory::settings::Settings::from_config(Some(&c), Path::new("x/vaults.sqlite")).unwrap();
    assert_eq!((s.pull.footer, s.pull.footer_session_tokens), (FooterMode::On, 40));
    let c = cfg(r#"{"pull": {"footer": "off"}}"#).unwrap();
    assert_eq!(crate::memory::settings::Settings::from_config(Some(&c), Path::new("x/vaults.sqlite")).unwrap().pull.footer, FooterMode::Off);
}

#[test]
fn a_bad_pull_setting_is_refused_at_load() {
    let e = cfg(r#"{"pull": {"footer": "sometimes"}}"#).unwrap_err().to_string();
    assert!(e.contains("pull.footer") && e.contains("auto, on, off"), "{e}");
    assert!(cfg(r#"{"pull": {"footers": "on"}}"#).is_err());
    assert!(cfg(r#"{"pull": {"footer_session_tokens": "many"}}"#).is_err());
}

#[test]
fn the_footer_goes_on_a_line_of_its_own() {
    let mut t = "last line".to_string();
    append(&mut t, "F\n");
    assert_eq!(t, "last line\nF\n");
    let mut t = "ends\n".to_string();
    append(&mut t, "F\n");
    assert_eq!(t, "ends\nF\n");
    let mut t = String::new();
    append(&mut t, "F\n");
    assert_eq!(t, "F\n");
}

#[test]
fn a_call_with_nothing_to_search_for_opens_no_hooks() {
    // An open would leave `hooks` set, or `failed`.
    let dir = std::env::temp_dir().join(format!("atlas-footer-noopen-{}", std::process::id()));
    let s = crate::memory::settings::Settings::from_config(None, &dir.join("v.sqlite")).unwrap();
    let mut f = Footer::default();
    assert_eq!(f.after(Some(&s), false, Some("p"), "  "), None);
    assert!(f.hooks.is_none() && !f.failed, "{f:?}");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(format!("{f:?}").contains("open: false") && format!("{f:?}").contains("sent: false"), "{f:?}");
}
