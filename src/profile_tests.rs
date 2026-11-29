use super::*;

fn by(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries.iter().map(|(c, p)| (c.to_string(), p.to_string())).collect()
}

#[test]
fn the_profile_flag_beats_env_beats_by_client_beats_pull() {
    let map = by(&[("zed", "full")]);
    let s = Selector::new(Some("pull"), Some("full"), &map).unwrap();
    assert_eq!(s.for_client(Some("zed")), Choice { profile: Profile::Pull, from: Source::Flag });
    let s = Selector::new(None, Some("pull"), &map).unwrap();
    assert_eq!(s.for_client(Some("zed")), Choice { profile: Profile::Pull, from: Source::Env });
    let s = Selector::new(None, None, &map).unwrap();
    assert_eq!(s.for_client(Some("zed")), Choice { profile: Profile::Full, from: Source::ByClient });
    assert_eq!(s.for_client(Some("other")), Choice { profile: Profile::Pull, from: Source::Default });
    // An empty environment value is unset.
    let s = Selector::new(None, Some(""), &map).unwrap();
    assert_eq!(s.for_client(Some("zed")).from, Source::ByClient);
    // The configuration's entry is over the shipped one.
    let s = Selector::new(None, None, &by(&[("claude-code", "pull")])).unwrap();
    assert_eq!(s.for_client(Some("claude-code")), Choice { profile: Profile::Pull, from: Source::ByClient });
    assert_eq!(s.by_client().iter().filter(|(c, _)| c == "claude-code").count(), 1);
}

#[test]
fn an_unknown_profile_is_refused_naming_the_set() {
    for (flag, env, map) in [
        (Some("fat"), None, by(&[])),
        (None, Some("fat"), by(&[])),
        (None, None, by(&[("zed", "fat")])),
        (Some("full"), Some("fat"), by(&[])),
    ] {
        let e = Selector::new(flag, env, &map).unwrap_err();
        assert!(e.contains("\"fat\"") && e.contains("full, pull, slim"), "{e}");
    }
    assert!(Selector::new(Some("fat"), None, &[]).unwrap_err().starts_with("--profile"));
    assert!(Selector::new(None, Some("fat"), &[]).unwrap_err().starts_with("ATLAS_PROFILE"));
    assert!(Selector::new(None, None, &by(&[("zed", "fat")])).unwrap_err().starts_with("profiles.by_client.zed"));
}

#[test]
fn slim_is_served_as_pull_until_p5() {
    assert_eq!(Profile::parse("slim").unwrap(), (Profile::Pull, true));
    assert_eq!(Profile::parse("pull").unwrap(), (Profile::Pull, false));
    assert_eq!(Profile::parse("full").unwrap(), (Profile::Full, false));
    let s = Selector::new(Some("slim"), None, &[]).unwrap();
    assert!(s.slim_named());
    assert_eq!(s.at_start().profile, Profile::Pull);
    assert!(!Selector::new(Some("pull"), None, &[]).unwrap().slim_named());
    assert!(Selector::new(None, None, &by(&[("x", "slim")])).unwrap().slim_named());
    assert!(Selector::new(None, Some("slim"), &[]).unwrap().slim_named());
}

#[test]
fn unknown_clients_get_pull() {
    let s = Selector::new(None, None, &[]).unwrap();
    for c in [Some("claude-ai"), Some("Claude Code"), Some("claude-code-x"), Some(""), None] {
        assert_eq!(s.for_client(c), Choice { profile: Profile::Pull, from: Source::Default }, "{c:?}");
    }
    assert_eq!(s.at_start(), Choice { profile: Profile::Pull, from: Source::Default });
    // No client: the flag's.
    assert_eq!(Selector::new(Some("full"), None, &[]).unwrap().for_client(None).profile, Profile::Full);
}

#[test]
fn codex_and_claude_code_get_full() {
    let s = Selector::new(None, None, &[]).unwrap();
    for c in ["claude-code", "codex-mcp-client"] {
        assert_eq!(s.for_client(Some(c)), Choice { profile: Profile::Full, from: Source::ByClient });
        assert!(one_process_per_conversation(c));
    }
    assert!(!one_process_per_conversation("claude-ai"));
    assert!(!one_process_per_conversation("Claude-Code"));
}

#[test]
fn the_choice_reads_as_the_serve_log_writes_it() {
    assert_eq!(Choice { profile: Profile::Pull, from: Source::ByClient }.to_string(), "profile pull (from by_client)");
    assert_eq!(Choice { profile: Profile::Full, from: Source::Flag }.to_string(), "profile full (from flag)");
    assert_eq!(Choice { profile: Profile::Full, from: Source::Env }.to_string(), "profile full (from env)");
    assert_eq!(Choice { profile: Profile::Pull, from: Source::Default }.to_string(), "profile pull (from default)");
    assert!(Profile::Pull.hides_hook() && Profile::Pull.sends_card());
    assert!(!Profile::Full.hides_hook() && !Profile::Full.sends_card());
}

#[test]
fn a_meta_session_id_is_the_conversation_key() {
    let p = json!({"_meta": {"x-codex-turn-metadata": {"session_id": "s1", "turn_id": "t"}}});
    assert_eq!(meta_session(&p).as_deref(), Some("s1"));
    let p = json!({"_meta": {"x-codex-turn-metadata": "{\"session_id\":\"s2\"}"}});
    assert_eq!(meta_session(&p).as_deref(), Some("s2"));
    for p in [json!({}), json!({"_meta": {"threadId": "x"}}), json!({"_meta": {"x-codex-turn-metadata": {"session_id": ""}}})] {
        assert_eq!(meta_session(&p), None, "{p}");
    }
    let process = crate::tools::dedup::PROCESS.to_string();
    // The order: a hook's caller, the `_meta` session, the process, none.
    assert_eq!(Conversation::decide(Some("s/a".into()), Some("m"), true), Conversation::Hook("s/a".into()));
    assert_eq!(Conversation::decide(Some(process.clone()), Some("m"), true), Conversation::Meta("m".into()));
    assert_eq!(Conversation::decide(None, Some("m"), false), Conversation::Meta("m".into()));
    assert_eq!(Conversation::decide(Some(process.clone()), None, true), Conversation::Process);
    assert_eq!(Conversation::decide(Some(process.clone()), Some(""), false), Conversation::None);
    assert_eq!(Conversation::decide(Some(process), None, false), Conversation::None);
    // A hooked stream's unannounced call is compared with nothing, as before.
    assert_eq!(Conversation::decide(None, None, true), Conversation::None);
    assert_eq!(Conversation::Meta("m".into()).scope().as_deref(), Some("_meta:m"));
    assert_eq!(Conversation::HttpSession("h".into()).scope().as_deref(), Some("_http:h"));
    assert_eq!(Conversation::Process.scope().as_deref(), Some(crate::tools::dedup::PROCESS));
    assert_eq!(Conversation::Hook("s/a".into()).scope().as_deref(), Some("s/a"));
    assert_eq!(Conversation::None.scope(), None);
}

#[test]
fn the_inbox_lane_keeps_the_client_name_plain() {
    assert_eq!(inbox_lane("claude-ai"), "inbox:claude-ai");
    assert_eq!(inbox_lane("Zed Agent/1"), "inbox:Zed-Agent-1");
    assert_eq!(inbox_lane(""), "inbox:unknown");
}

#[test]
fn instructions_and_capabilities_are_unchanged() {
    for p in [Profile::Full, Profile::Pull] {
        assert_eq!(capabilities(p).to_string(), r#"{"tools":{"listChanged":false},"resources":{}}"#);
        assert_eq!(instructions(p, "x\ny".into()), "x\ny");
    }
}

/// `profiles` in atlas.json: only `by_client` inside it, each value a known
/// profile name, all checked at load.
#[test]
fn the_profiles_key_is_checked_at_load() {
    let parse = |t: &str| crate::config::Config::parse(t, std::path::Path::new("b"));
    let c = parse(r#"{"profiles": {"by_client": {"Zed": "full", "x": "slim"}}}"#).unwrap();
    assert_eq!(c.profiles.unwrap().by_client, by(&[("Zed", "full"), ("x", "slim")]));
    assert!(parse(r#"{"profiles": {}}"#).unwrap().profiles.unwrap().by_client.is_empty());
    let e = parse(r#"{"profiles": {"by_client": {"zed": "fat"}}}"#).unwrap_err().to_string();
    assert!(e.contains("profiles.by_client.zed") && e.contains("full"), "{e}");
    let e = parse(r#"{"profiles": {"default": "full"}}"#).unwrap_err().to_string();
    assert!(e.contains("profiles") && e.contains("default"), "{e}");
    assert!(parse(r#"{"profiles": {"by_client": ["zed"]}}"#).is_err());
    assert!(parse(r#"{"profiles": {"by_client": {"zed": 1}}}"#).is_err());
}
