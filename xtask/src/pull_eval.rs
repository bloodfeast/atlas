//! The pull arm of `memory-eval` (`--pull`): the question set asked of a
//! server pinned to the pull profile, every call carrying a `_meta` session
//! id (Codex's `x-codex-turn-metadata`), so the related-records footer
//! ([`atlas::footer`]) has a conversation key and fires. Run twice on one
//! store, `pull.footer` off (the answers a pull client got before the footer)
//! and on, and compared per question: whether the footer's pointers changed
//! the answer (facts found, pass), and what it cost or saved in tokens over
//! the first call and its follow-up.
//!
//! Two session shapes: each question its own conversation (the footer's
//! per-answer cost, and its effect on the follow-up), and the whole set in
//! one conversation (the per-conversation budget,
//! `pull.footer_session_tokens`, capping it).

use std::collections::BTreeMap;

use atlas::json::Value;
use atlas::profile::FooterMode;

use crate::memory_eval::{median, score, Policy, Question, Scored};

/// One question under one footer mode.
#[derive(Debug, Clone, Default)]
struct Arm {
    s: Scored,
    /// Bytes of footer over the question's answers.
    footer: usize,
    /// Footers sent over the question's answers.
    footers: usize,
    /// The question's source key was among the footer's pointers.
    points_at_source: bool,
}

/// The footer an answer ends with, if any.
fn footer_of(text: &str) -> Option<&str> {
    text.find(atlas::hooks::FOOTER_HEAD).map(|i| &text[i..])
}

/// Runs the set through a pull server over `store`, footer `mode`, the
/// conversation key of question `i` given by `session(i)`.
fn arm(
    store: atlas::store::Store,
    settings: &atlas::memory::settings::Settings,
    mode: FooterMode,
    qs: &[Question],
    session: &dyn Fn(&Question) -> String,
) -> Vec<Arm> {
    let mut server = atlas::tools::Server::new(store);
    // Not one process per conversation: the `_meta` session is the key.
    server.pin_profile(atlas::profile::Profile::Pull, false);
    let mut s = settings.clone();
    s.pull.footer = mode;
    server.set_memory(s);
    let mut out = Vec::new();
    for q in qs {
        let sid = session(q);
        let (mut footer, mut footers, mut keys) = (0, 0, Vec::new());
        let mut call = |tool: &str, args: &Value| -> String {
            let text = match server.answer_with(tool, args, None, Some(&sid)) {
                Ok(a) => a.into_text(),
                Err(e) => format!("error: {e}"),
            };
            if let Some(f) = footer_of(&text) {
                footer += f.len();
                footers += 1;
                keys.extend(crate::memory_eval::keys_in(f));
            }
            text
        };
        let s = score(q, Policy::Informed, &mut call);
        let source = q.source.strip_prefix("record:");
        let points_at_source = keys.iter().any(|k| Some(k.as_str()) == source || q.source_records.contains(k));
        out.push(Arm { s, footer, footers, points_at_source });
    }
    out
}

/// The pull arm: prints its lines and per-question rows (`rows`).
///
/// # Errors
///
/// A message, when a store copy cannot be opened.
pub fn run(
    open: &dyn Fn() -> Result<atlas::store::Store, String>,
    settings: &atlas::memory::settings::Settings,
    qs: &[Question],
    bpt: f64,
    rows: bool,
) -> Result<(), String> {
    let own = |q: &Question| format!("pull-eval-{}", q.id);
    let one = |_: &Question| "pull-eval-one".to_string();
    for (shape, session) in [("one conversation per question", &own as &dyn Fn(&Question) -> String), ("the set in one conversation", &one)] {
        let off = arm(open()?, settings, FooterMode::Off, qs, session);
        let on = arm(open()?, settings, FooterMode::On, qs, session);
        let n = qs.len();
        let t = |a: &Arm| a.s.bytes as f64 / bpt;
        let pass = |v: &[Arm]| v.iter().filter(|a| a.s.pass).count();
        let facts = |v: &[Arm]| v.iter().map(|a| a.s.found).sum::<usize>();
        let calls = |v: &[Arm]| v.iter().map(|a| a.s.calls).sum::<usize>();
        let total = |v: &[Arm]| v.iter().map(t).sum::<f64>();
        let ftok: f64 = on.iter().map(|a| a.footer as f64 / bpt).sum();
        let fired = on.iter().filter(|a| a.footers > 0).count();
        let pointed = on.iter().filter(|a| a.points_at_source).count();
        let (mut gained, mut lost, mut fewer, mut more) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut kinds: BTreeMap<&str, (usize, f64)> = BTreeMap::new();
        for ((q, a), b) in qs.iter().zip(&off).zip(&on) {
            if b.s.found > a.s.found || (b.s.pass && !a.s.pass) {
                gained.push(q.id.as_str());
            }
            if b.s.found < a.s.found || (a.s.pass && !b.s.pass) {
                lost.push(q.id.as_str());
            }
            if b.s.calls < a.s.calls {
                fewer.push(q.id.as_str());
            }
            if b.s.calls > a.s.calls {
                more.push(q.id.as_str());
            }
            let k = kinds.entry(q.kind.as_str()).or_default();
            k.0 += 1;
            k.1 += t(b) - t(a);
        }
        let deltas: Vec<f64> = off.iter().zip(&on).map(|(a, b)| t(b) - t(a)).collect();
        println!("(p) pull, {shape}: {n} questions; footer off: pass {}/{n}, facts {}, calls {}, tokens {:.0}", pass(&off), facts(&off), calls(&off), total(&off));
        println!("(p) pull, {shape}: {n} questions; footer on:  pass {}/{n}, facts {}, calls {}, tokens {:.0}", pass(&on), facts(&on), calls(&on), total(&on));
        println!(
            "(p) pull, {shape}: footer on {fired}/{n} questions, {ftok:.0} footer tokens ({:.0} a question it fired on); pointed at the source {pointed}; token delta on-off total {:+.0}, mean {:+.1}, median {:+.0}",
            ftok / fired.max(1) as f64,
            total(&on) - total(&off),
            deltas.iter().sum::<f64>() / n.max(1) as f64,
            median(deltas.clone())
        );
        println!(
            "(p) pull, {shape}: answer changed: gained {} [{}], lost {} [{}]; follow-ups: fewer {} [{}], more {} [{}]",
            gained.len(),
            gained.join(" "),
            lost.len(),
            lost.join(" "),
            fewer.len(),
            fewer.join(" "),
            more.len(),
            more.join(" ")
        );
        for (k, (c, d)) in &kinds {
            println!("    {k}: {c} questions, token delta {d:+.0}");
        }
        if rows {
            println!("(p) row\tid\tkind\tpass off/on\tfacts off/on\tcalls off/on\ttokens off/on\tfooter tokens\tpoints at source");
            for ((q, a), b) in qs.iter().zip(&off).zip(&on) {
                println!(
                    "(p) row\t{}\t{}\t{}/{}\t{}/{}\t{}/{}\t{:.0}/{:.0}\t{:.0}\t{}",
                    q.id,
                    q.kind,
                    a.s.pass as u8,
                    b.s.pass as u8,
                    a.s.found,
                    b.s.found,
                    a.s.calls,
                    b.s.calls,
                    t(a),
                    t(b),
                    b.footer as f64 / bpt,
                    b.points_at_source as u8
                );
            }
        }
    }
    Ok(())
}
