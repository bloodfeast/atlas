//! The pull profile's related-records footer (HOOKLESS_DESIGN 2.3): the
//! hooks' recall, run from the thread that answers calls.
//!
//! A hooked client gets related records from its UserPromptSubmit hook; a
//! client with none gets them here, appended to a text answer: pointer lines
//! (`- key: title`) for what the call's own text arguments are about, never
//! what the answer says. Pull only (full has its hooks); `pull.footer`
//! chooses:
//!
//! * `off` (default): never; the pull-arm eval found no answer it changed
//!   for its tokens, so it stays off until a harder question set shows payback;
//! * `auto`: on until any hook event is read, then off for good, with one
//!   notice line on the first answer after ([`FOOTER_OFF`]), if a footer had
//!   been sent before it;
//! * `on`: always.
//!
//! A footer needs a conversation key ([`crate::profile::Conversation`]):
//! its records are remembered per key, so one is not shown twice in a
//! conversation, and it is held to [`FOOTER_ANSWER_TOKENS`] an answer and
//! `pull.footer_session_tokens` a conversation. A call with no key (Claude
//! Desktop, Zed) gets the pointer line instead ([`crate::profile::POINTER`]),
//! never a footer: nothing could say what it was already shown.
//!
//! The hook state is the server's own, opened on the first footer on the
//! calling thread (the hook worker's is on its own thread): its own store
//! connection, its own per-key record of what was shown. It writes no hook
//! log row; the answer is in the token ledger like any other.

use crate::hooks::Hooks;
use crate::json::Value;
use crate::memory::settings::Settings;
use crate::profile::{FooterMode, FOOTER_ANSWER_TOKENS, FOOTER_OFF};

/// The most characters of the call's text the footer searches for.
const QUERY_CHARS: usize = 2_000;

/// The argument names the footer's query is made of, in the order read.
const QUERY_ARGS: &[&str] = &["query", "key", "title", "heading", "text", "body"];

/// The footer's state in one server.
#[derive(Default)]
pub(crate) struct Footer {
    /// The hook state, opened on the first footer.
    hooks: Option<Hooks>,
    /// The open failed: not tried again.
    failed: bool,
    /// A footer has been sent in this process.
    sent: bool,
    /// The auto-off notice has been given.
    told: bool,
}

impl std::fmt::Debug for Footer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Footer").field("open", &self.hooks.is_some()).field("sent", &self.sent).field("told", &self.told).finish()
    }
}

/// The call's own text, the footer's query: its text arguments in
/// [`QUERY_ARGS`] order, one space apart, cut to [`QUERY_CHARS`].
pub(crate) fn query_of(args: &Value) -> String {
    let mut q = String::new();
    for k in QUERY_ARGS {
        if let Some(s) = args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            if !q.is_empty() {
                q.push(' ');
            }
            q.push_str(s);
        }
    }
    q.chars().take(QUERY_CHARS).collect()
}

/// `footer` without the pointer lines whose key `answer` already shows (the
/// model is reading it), or `None` when no pointer line is left.
pub(crate) fn without_shown(footer: &str, answer: &str) -> Option<String> {
    let mut out = String::new();
    let mut pointers = 0;
    for line in footer.split_inclusive('\n') {
        match line.strip_prefix("- ").and_then(|l| l.split_once(": ")) {
            Some((key, _)) if shows(answer, key) => {}
            Some(_) => {
                pointers += 1;
                out.push_str(line);
            }
            None => out.push_str(line),
        }
    }
    (pointers > 0).then_some(out)
}

/// Whether `answer` shows `key` as a whole key: not as part of a longer one
/// (`journal:X:001` in `journal:X:0010`, `rules:r1` in `xrules:r1`). A `.`
/// after it ends a sentence unless a key character follows, and `@` starts
/// a `key@hash` ref.
fn shows(answer: &str, key: &str) -> bool {
    let inner = |c: char| c.is_alphanumeric() || "_-:/".contains(c);
    !key.is_empty()
        && answer.match_indices(key).any(|(i, _)| {
            let before = answer[..i].chars().next_back();
            let mut after = answer[i + key.len()..].chars();
            let next = after.next();
            let ends = match next {
                None => true,
                Some('.') => !after.next().is_some_and(inner),
                Some(c) => !inner(c),
            };
            !before.is_some_and(|c| inner(c) || c == '.') && ends
        })
}

/// `text` with `after` on a line of its own after it.
pub(crate) fn append(text: &mut String, after: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(after);
}

impl Footer {
    /// What `text`, a text answer, gets after it: the footer, the auto-off
    /// notice, or nothing. `settings` are the memory settings (`None`: no
    /// memory store, no footer), `hook_seen` whether a hook event has been
    /// read, `scope` the conversation key (`None`: none), `query` the call's
    /// text ([`query_of`]).
    pub(crate) fn after(&mut self, settings: Option<&Settings>, hook_seen: bool, scope: Option<&str>, query: &str) -> Option<String> {
        let settings = settings?;
        let off = match settings.pull.footer {
            FooterMode::Off => return None,
            FooterMode::On => false,
            FooterMode::Auto => hook_seen,
        };
        if off {
            // Told once, and only if there was a footer to turn off.
            if self.sent && !self.told {
                self.told = true;
                return Some(format!("{FOOTER_OFF}\n"));
            }
            return None;
        }
        let scope = scope?;
        // Nothing to search for: the hooks are not opened for it.
        if query.trim().is_empty() {
            return None;
        }
        if self.hooks.is_none() && !self.failed {
            match Hooks::open(settings.clone()) {
                Ok(h) => self.hooks = Some(h),
                Err(e) => {
                    self.failed = true;
                    eprintln!("atlas: related-records footer off: {e}");
                }
            }
        }
        let hooks = self.hooks.as_mut()?;
        match hooks.footer(scope, query, FOOTER_ANSWER_TOKENS, settings.pull.footer_session_tokens) {
            Ok(t) if !t.is_empty() => {
                self.sent = true;
                Some(t)
            }
            Ok(_) => None,
            Err(e) => {
                eprintln!("atlas: related-records footer: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "footer_tests.rs"]
mod tests;
