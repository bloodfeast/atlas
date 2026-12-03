//! The gates phase of an Agent launch (the enforced judge, the classifier's
//! scoring of the brief, admission, the dogfood row) answers well inside the
//! hook budget, cold and warm.

use super::*;

/// A launch event for `brief`, as Claude Code sends it.
fn launch(brief: &str, kind: &str, id: &str, model: &str) -> HookEvent {
    let mut v = Value::Null;
    if let Ok(p) = crate::json::parse(&format!(
        "{{\"hook_event_name\":\"PreToolUse\",\"session_id\":\"gs-sess\",\"tool_name\":\"Agent\",\"tool_use_id\":\"{id}\",\"tool_input\":{{\"description\":\"x\",\"model\":\"{model}\",\"effort\":\"medium\",\"subagent_type\":\"{kind}\",\"prompt\":{}}}}}",
        crate::json::to_string(&Value::String(brief.to_string()))
    )) {
        v = p;
    }
    let mut ev = HookEvent::from_value(&v);
    ev.transcript_path = std::env::var("GS_TRANSCRIPT").unwrap_or_default();
    ev
}

/// Profiling harness, not a gate: `GS_CONFIG` (an atlas.json), `GS_DB`,
/// `GS_BRIEFS` (briefs separated by `;`), `GS_KIND`. Prints each launch's
/// phases (`cargo test gate_phases_profile -- --ignored --nocapture`).
#[test]
#[ignore]
fn gate_phases_profile() {
    let (Ok(cfg), Ok(db), Ok(briefs)) = (std::env::var("GS_CONFIG"), std::env::var("GS_DB"), std::env::var("GS_BRIEFS")) else {
        return;
    };
    let kind = std::env::var("GS_KIND").unwrap_or_else(|_| "builder".into());
    let loaded = crate::config::Config::load(Path::new(&cfg)).unwrap();
    let s = Settings::from_config(Some(&loaded), Path::new(&db)).unwrap();
    let mut h = Hooks::open(s).unwrap();
    for (i, b) in briefs.split(';').enumerate() {
        // The enforced judge alternates: a launch is refused when the other
        // line is due, so each brief is tried with both until one is let in.
        // GS_PRESCORE: the brief is written first, as the orchestrator's Write
        // does, and its encoding is given the time a launch's gap would.
        if std::env::var("GS_PRESCORE").is_ok() {
            let w = HookEvent::from_value(
                &crate::json::parse(&format!("{{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"gs-sess\",\"tool_name\":\"Write\",\"tool_input\":{{\"file_path\":{}}}}}", crate::json::to_string(&Value::String(b.to_string())))).unwrap(),
            );
            h.handle(&w);
            eprintln!("gs prescore hook: {}", h.budget.trace_line("PostToolUse"));
            let text = crate::judge_vectors::gate_text(Path::new(b)).unwrap();
            while !h.brief_vectors.has(&text) {
                std::thread::yield_now();
            }
        }
        let mut admitted = false;
        for round in 0..4 {
            let judge = if round % 2 == 0 { "Judge: explore" } else { "" };
            let text = format!("Kind: {kind}\nLane: GS-{i}\n{judge}\nYour brief is {b}. Read it and follow it.\n");
            let ev = launch(&text, &kind, &format!("gs-{i}-{round}"), if round % 2 == 0 { "sonnet" } else { "opus" });
            let a = h.handle(&ev);
            let why: String = a.deny.as_deref().unwrap_or("").chars().take(60).collect();
            eprintln!("gs {} r{round} deny={why:?} | {}", b.rsplit('/').next().unwrap(), h.budget.trace_line("PreToolUse"));
            if a.deny.is_none() {
                admitted = true;
                break;
            }
        }
        assert!(admitted || std::env::var("GS_ALLOW_DENY").is_ok());
    }
}

/// Picks check: for every brief in `GS_BRIEF_DIR`, the gate's vector (windows
/// in parallel) equals the sequential one to the bit, so the head scores the
/// same and every pick is the one before (`GS_MODEL`, the encoder file).
#[test]
#[ignore]
fn gate_vectors_match_sequential_on_real_briefs() {
    let (Ok(m), Ok(dir)) = (std::env::var("GS_MODEL"), std::env::var("GS_BRIEF_DIR")) else {
        return;
    };
    let model = crate::embed::Model::load(Path::new(&m)).unwrap();
    let mut files: Vec<_> =
        std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    files.sort();
    let n = std::env::var("GS_COUNT").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    for p in files.iter().step_by((files.len() / n).max(1)).take(n) {
        let Some(text) = crate::judge_vectors::gate_text(p) else { continue };
        let (want, windows) = crate::judge_vectors::sequential_vector(&model, &text);
        let got = crate::taskjudge::input_vector(&model, &text, &mut Default::default());
        assert_eq!(got, want, "{}", p.display());
        eprintln!("gs same {} windows={windows}", p.file_name().unwrap().to_string_lossy());
    }
}

/// Hooks with the judge's classifier on the head, in `mode`.
fn judged(name: &str, mode: crate::taskjudge::JudgeMode) -> Hooks {
    let dir = std::env::temp_dir().join(format!("atlas-hook-gsprescore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let vault = dir.join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    let db = dir.join("vaults.sqlite");
    drop(crate::store::Store::open(&db, crate::paths::Vaults::new(&[("v".into(), vault)]).unwrap()).unwrap());
    let mut s = Settings::from_config(None, &db).unwrap();
    s.snapshot_secs = 0;
    let j = &mut s.orchestrate.judge;
    j.mode = mode;
    j.classifier.enabled = true;
    j.classifier.source = crate::taskjudge::ScoreSource::Head;
    Hooks::open(s).unwrap()
}

#[test]
fn a_brief_write_is_encoded_ahead_only_when_the_enforced_judge_reads_it() {
    use crate::taskjudge::JudgeMode;
    let brief = "Z/briefs/BRIEF_X.md";
    assert!(judged("on", JudgeMode::Enforced).prescore_wanted(brief));
    // Off and advisory never read the kept vectors: a brief write costs nothing.
    assert!(!judged("off", JudgeMode::Off).prescore_wanted(brief));
    assert!(!judged("adv", JudgeMode::Advisory).prescore_wanted(brief));
    // Not a brief file.
    assert!(!judged("notes", JudgeMode::Enforced).prescore_wanted("Z/NOTES.md"));
    // The command-hook fallback: its thread would die with the process.
    let mut cmd = judged("cmd", JudgeMode::Enforced);
    cmd.set_command_hook();
    assert!(!cmd.prescore_wanted(brief));
}

/// The same through the hook: a brief's Write event starts the encoder's
/// load (and so the encode) only for the enforced judge on the head in the
/// server; off, advisory and the command hook do nothing with it (the test
/// above covers the predicate, this the event path that calls it).
#[test]
fn a_brief_write_event_starts_encoding_only_for_the_enforced_judge() {
    use crate::taskjudge::JudgeMode;
    let write = |h: &mut Hooks, file: &str| {
        let ev = HookEvent::from_value(
            &crate::json::parse(&format!(
                concat!(
                    "{{\"hook_event_name\":\"PostToolUse\",\"session_id\":\"gs-sess\",",
                    "\"tool_name\":\"Write\",\"tool_input\":{{\"file_path\":{}}}}}"
                ),
                crate::json::to_string(&Value::String(file.to_string()))
            ))
            .unwrap(),
        );
        h.handle(&ev);
    };
    // A model file that exists, so the load is attempted when the event asks.
    let with_model = |name: &str, mode: JudgeMode, command: bool| {
        let mut h = judged(name, mode);
        let m = std::env::temp_dir().join(format!("atlas-hook-gsprescore-{name}-{}", std::process::id())).join("m.bin");
        std::fs::write(&m, crate::embed::tiny_model_bytes(true, 7)).unwrap();
        h.settings.model = m;
        if command {
            h.set_command_hook();
        }
        h
    };
    let brief = "Z/briefs/BRIEF_X.md";
    let mut on = with_model("ev-on", JudgeMode::Enforced, false);
    write(&mut on, brief);
    assert!(on.model_tried, "enforced: the encoder is loaded for the brief");
    for (name, mode, command) in
        [("ev-off", JudgeMode::Off, false), ("ev-adv", JudgeMode::Advisory, false), ("ev-cmd", JudgeMode::Enforced, true)]
    {
        let mut h = with_model(name, mode, command);
        write(&mut h, brief);
        assert!(!h.model_tried && h.brief_vectors.is_idle(), "{name}: a brief write costs nothing");
    }
    let mut notes = with_model("ev-notes", JudgeMode::Enforced, false);
    write(&mut notes, "Z/NOTES.md");
    assert!(!notes.model_tried, "not a brief file");
}
