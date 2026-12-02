//! The pull footer over the protocol (see [`crate::footer`]): related
//! records after a read answer, scoped by conversation, budgeted, and off
//! once a hook is seen.

use super::tests::{answers, served, Shared};
use super::*;
use crate::hooks::FOOTER_HEAD;
use crate::profile::{FooterMode, Profile, Selector, FOOTER_OFF, POINTER};

/// A pull server whose footer is `mode` with `session` tokens a conversation.
fn server(tag: &str, mode: FooterMode, session: usize) -> (std::path::PathBuf, Server) {
    let (dir, mut s, mut settings) = served(&format!("foot-{tag}"));
    tiny_store_gate(&mut settings);
    settings.pull.footer = mode;
    settings.pull.footer_session_tokens = session;
    s.set_memory(settings);
    s.set_profiles(Selector::new(Some("pull"), None, &[]).unwrap());
    handle(&mut s, &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION, "clientInfo": {"name": "claude-code", "version": "1"}}}));
    (dir, s)
}

/// The hooks' bm25 floor is calibrated on a store of 1,400 records; in a
/// store of a few the query's words weigh too little to clear it, so the
/// gate here is the word count alone (every query word in the record).
fn tiny_store_gate(settings: &mut crate::memory::settings::Settings) {
    settings.recall.fts_floor = 0.0;
    settings.recall.hybrid_fts_floor = 0.0;
}

fn call(s: &mut Server, name: &str, args: Value, meta: Value) -> String {
    let mut params = json!({"name": name, "arguments": args});
    if !meta.is_null() {
        params["_meta"] = meta;
    }
    let r = handle(s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})).unwrap();
    assert!(r["result"]["isError"] != Value::Bool(true), "{r}");
    r["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string()
}

fn codex(session: &str) -> Value {
    json!({"x-codex-turn-metadata": {"session_id": session, "turn_id": "t"}})
}

/// `n` decisions all about quaggas, so a search for them has records to
/// point at (the hooks' recall never points at a journal entry:
/// [`crate::memory::vectors::recallable`]).
fn file_quaggas(s: &mut Server, n: usize) {
    for i in 0..n {
        let title = format!("quagga zebra migration study {i}");
        let body = format!("quagga zebra migration study number {i} with plenty of distinct words like {}", ["amber", "birch", "cedar", "dune", "ember", "fjord"][i % 6]);
        call(s, "remember", json!({"kind": "decision", "title": title, "body": body, "reason": "a footer test"}), Value::Null);
    }
}

/// Every pointer line of footer `f` is one of [`file_quaggas`]'s records.
fn all_quaggas(f: &str) -> bool {
    f.lines().filter(|l| l.starts_with("- ")).all(|l| l.contains("quagga zebra migration study"))
}

fn footer_of(t: &str) -> Option<&str> {
    t.find(FOOTER_HEAD).map(|i| &t[i..])
}

/// The keys a footer points at.
fn keys(f: &str) -> Vec<String> {
    f.lines().filter_map(|l| l.strip_prefix("- ")?.split_once(": ").map(|(k, _)| k.to_string())).collect()
}

fn quagga(s: &mut Server, q: &str, meta: Value) -> String {
    call(s, "search", json!({"query": q}), meta)
}

#[test]
fn a_read_answer_ends_with_related_records() {
    let (dir, mut s) = server("shows", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    let f = footer_of(&t).unwrap_or_else(|| panic!("no footer: {t}"));
    assert!(t.ends_with('\n') && !f[FOOTER_HEAD.len()..].is_empty(), "{t}");
    let k = keys(f);
    assert!(!k.is_empty() && all_quaggas(f), "{f}");
    // Pointers, not the records' text.
    assert!(!f.contains("with plenty of distinct words"), "{f}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_footer_is_made_of_the_calls_text_never_its_answer() {
    let (dir, mut s) = server("query", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    // The answer says `alpha`; the arguments say nothing to search for.
    call(&mut s, "remember", json!({"kind": "decision", "title": "alpha beta gamma delta", "body": "alpha beta gamma delta", "reason": "a footer test"}), Value::Null);
    let t = call(&mut s, "read_note", json!({"vault": "v", "path": "A.md"}), Value::Null);
    assert!(t.contains("alpha") && footer_of(&t).is_none(), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_the_answer_shows_is_not_pointed_at_again() {
    let (dir, mut s) = server("shown", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    let t = call(&mut s, "recall", json!({"query": "quagga zebra migration"}), Value::Null);
    let body = t.split(FOOTER_HEAD).next().unwrap();
    for k in footer_of(&t).map(keys).unwrap_or_default() {
        assert!(!body.contains(&k), "{k} is in the answer and in the footer: {t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_record_is_pointed_at_once_per_conversation() {
    let (dir, mut s) = server("once", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 3);
    let a = footer_of(&quagga(&mut s, "quagga zebra migration", codex("s1"))).map(keys).unwrap_or_default();
    assert!(!a.is_empty());
    let b = quagga(&mut s, "migration study zebra quagga", codex("s1"));
    let again = footer_of(&b).map(keys).unwrap_or_default();
    assert!(a.iter().all(|k| !again.contains(k)), "{a:?} again in {again:?}");
    // Another conversation of the same process has seen none of them.
    let c = footer_of(&quagga(&mut s, "quagga zebra migration", codex("s2"))).map(keys).unwrap_or_default();
    assert_eq!(a, c);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_answer_gets_at_most_150_tokens_of_footer() {
    let (dir, mut s) = server("answer", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 30);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    let f = footer_of(&t).expect("a footer");
    let cap = crate::memory::settings::Settings::from_config(None, std::path::Path::new("x/v.sqlite")).unwrap().bytes_for(150);
    assert!(f.len() <= cap, "{} bytes over a cap of {cap}: {f}", f.len());
    assert!(keys(f).len() >= 2 && f.contains("more: recall"), "{f}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_conversation_gets_at_most_the_session_budget_of_footer() {
    let (dir, mut s) = server("session", FooterMode::Auto, 100);
    file_quaggas(&mut s, 30);
    let cap = crate::memory::settings::Settings::from_config(None, std::path::Path::new("x/v.sqlite")).unwrap().bytes_for(100);
    let mut total = 0;
    let mut empty_after = false;
    for i in 0..10 {
        let t = quagga(&mut s, &format!("quagga zebra migration study {i}"), Value::Null);
        match footer_of(&t) {
            Some(f) => total += f.len(),
            None => empty_after = true,
        }
    }
    assert!(total > 0 && total <= cap, "{total} bytes against a cap of {cap}");
    assert!(empty_after, "the budget ran out and the footers stopped");
    // Another conversation has a budget of its own.
    assert!(footer_of(&quagga(&mut s, "quagga zebra migration", codex("fresh"))).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_zero_session_budget_sends_none() {
    let (dir, mut s) = server("zero", FooterMode::Auto, 0);
    file_quaggas(&mut s, 5);
    assert!(footer_of(&quagga(&mut s, "quagga zebra migration", Value::Null)).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn off_sends_none() {
    let (dir, mut s) = server("off", FooterMode::Off, 1_500);
    file_quaggas(&mut s, 5);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_none() && !t.contains(FOOTER_OFF), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn a_hook(s: &mut Server) {
    // A real hook event: no toolUseId in `_meta`.
    call(s, "hook", json!({"event": "UserPromptSubmit", "session_id": "S", "prompt": "hi"}), Value::Null);
}

#[test]
fn auto_goes_off_once_a_hook_is_seen_and_says_so_once() {
    let (dir, mut s) = server("auto-off", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    assert!(footer_of(&quagga(&mut s, "quagga zebra migration", Value::Null)).is_some());
    a_hook(&mut s);
    let t = quagga(&mut s, "zebra quagga study", Value::Null);
    assert!(footer_of(&t).is_none() && t.ends_with(&format!("{FOOTER_OFF}\n")), "{t}");
    let t = quagga(&mut s, "study migration quagga", Value::Null);
    assert!(footer_of(&t).is_none() && !t.contains(FOOTER_OFF), "told once: {t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hook_before_any_footer_turns_it_off_without_a_notice() {
    let (dir, mut s) = server("hooked-first", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    a_hook(&mut s);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_none() && !t.contains(FOOTER_OFF), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_footer_that_found_nothing_was_never_sent() {
    let (dir, mut s) = server("found-none", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    let t = quagga(&mut s, "walrus tundra expedition", Value::Null);
    assert!(footer_of(&t).is_none(), "{t}");
    a_hook(&mut s);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_none() && !t.contains(FOOTER_OFF), "no footer had been sent: {t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn on_keeps_the_footer_after_a_hook() {
    let (dir, mut s) = server("on", FooterMode::On, 1_500);
    file_quaggas(&mut s, 5);
    a_hook(&mut s);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_some() && !t.contains(FOOTER_OFF), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The reader notes a hook where it stands in the stream: a call read before
/// the hook still gets its footer, the one read after does not.
#[test]
fn a_hook_turns_the_footer_off_from_its_place_in_the_stream() {
    let (dir, mut s, mut settings) = served("foot-stream");
    tiny_store_gate(&mut settings);
    settings.pull.footer = FooterMode::Auto;
    s.set_memory(settings.clone());
    s.set_profiles(Selector::new(Some("pull"), None, &[]).unwrap());
    file_quaggas(&mut s, 5);
    let search = |id: &str| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": "search", "arguments": {"query": "quagga zebra migration study"}}}).to_string();
    let hook = json!({"jsonrpc": "2.0", "id": "h", "method": "tools/call", "params": {"name": "hook", "arguments": {"event": "UserPromptSubmit", "session_id": "S", "prompt": "hi"}}}).to_string();
    let msgs = [search("before"), hook, search("after")];
    let out = Shared::default();
    // `per_process` is false under profiles and no hook has named a caller:
    // the first answer needs a key, so name the process as one.
    s.pin_profile(Profile::Pull, true);
    serve_with_hooks(&mut s, Some(settings), None, io::Cursor::new((msgs.join("\n") + "\n").into_bytes()), out.clone()).unwrap();
    let a = answers(&out);
    assert!(footer_of(&a["before"].0).is_some(), "{a:?}");
    assert!(footer_of(&a["after"].0).is_none(), "{a:?}");
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_call_with_no_conversation_key_keeps_the_pointer_and_gets_no_footer() {
    let (dir, mut s) = server("nokey", FooterMode::On, 1_500);
    file_quaggas(&mut s, 5);
    // Zed: no hook, no `_meta` session, not a one-process client.
    handle(&mut s, &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION, "clientInfo": {"name": "zed", "version": "1"}}}));
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_none() && t.ends_with(&format!("\n{POINTER}\n")), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_answers_never_get_the_footer() {
    let (dir, mut s) = server("full", FooterMode::On, 1_500);
    file_quaggas(&mut s, 5);
    s.pin_profile(Profile::Full, true);
    let t = quagga(&mut s, "quagga zebra migration", Value::Null);
    assert!(footer_of(&t).is_none() && !t.contains(FOOTER_OFF), "{t}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn json_answers_and_writes_get_no_footer() {
    let (dir, mut s) = server("json", FooterMode::Auto, 1_500);
    file_quaggas(&mut s, 5);
    let j = call(&mut s, "search", json!({"query": "quagga zebra migration", "format": "json"}), Value::Null);
    assert!(crate::json::parse(&j).is_ok() && !j.contains(FOOTER_HEAD), "{j}");
    let w = call(&mut s, "journal", json!({"lane": "Z", "entry": "note", "text": "quagga zebra migration again"}), Value::Null);
    assert!(footer_of(&w).is_none(), "{w}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pull server with the settings `config` gives (None: no config file).
fn configured(tag: &str, config: Option<&str>) -> (std::path::PathBuf, Server) {
    let (dir, mut s, _) = served(&format!("foot-{tag}"));
    let db = dir.join("state").join("vaults.sqlite");
    let c = config.map(|t| crate::config::Config::parse(t, std::path::Path::new("b")).unwrap());
    let mut settings = crate::memory::settings::Settings::from_config(c.as_ref(), &db).unwrap();
    tiny_store_gate(&mut settings);
    s.set_memory(settings);
    s.set_profiles(Selector::new(Some("pull"), None, &[]).unwrap());
    handle(&mut s, &json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": PROTOCOL_VERSION, "clientInfo": {"name": "claude-code", "version": "1"}}}));
    (dir, s)
}

/// The pull-arm eval found no payback (0 answers changed, +1,429 tokens
/// per 100 conversations), so a client with no config pays nothing.
#[test]
fn a_default_config_sends_no_footer() {
    let (dir, mut s) = configured("default", None);
    file_quaggas(&mut s, 5);
    for meta in [Value::Null, codex("c1")] {
        let t = quagga(&mut s, "quagga zebra migration", meta);
        assert!(footer_of(&t).is_none(), "{t}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_config_that_turns_the_footer_on_still_gets_it() {
    for mode in ["on", "auto"] {
        let (dir, mut s) = configured(&format!("cfg-{mode}"), Some(&format!(r#"{{"pull": {{"footer": "{mode}"}}}}"#)));
        file_quaggas(&mut s, 5);
        let t = quagga(&mut s, "quagga zebra migration", Value::Null);
        let f = footer_of(&t).unwrap_or_else(|| panic!("{mode}: no footer: {t}"));
        assert!(!keys(f).is_empty() && all_quaggas(f), "{mode}: {f}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
