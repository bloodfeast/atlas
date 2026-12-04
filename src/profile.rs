//! Server profiles: what atlas serves a client, and how it knows one
//! conversation from another when no hook tells it.
//!
//! A profile is chosen at `initialize`, first match wins
//! ([`Selector::for_client`]): `--profile NAME`, then `ATLAS_PROFILE`, then
//! `profiles.by_client` in atlas.json keyed by the exact `clientInfo.name`
//! (shipped: `claude-code` and `codex-mcp-client` get full), else pull.
//!
//! * full: today's surface, byte for byte. Hooks do the steering.
//! * pull: for a client that runs no hooks. The same tools minus `hook`
//!   (still callable by a real hook, refused to a model), three steering
//!   descriptions (`recall`, `remember`, `journal`), `journal` without a
//!   lane files to `inbox:<client>`, and the project card on a conversation's
//!   first call.
//! * slim: accepted and served as pull until its own surface ships, with one
//!   stderr line at start.
//!
//! The conversation key ([`Conversation`]) decides what repeat dedupe
//! compares and where pull's first-call card goes, in order: a hook's
//! `session/agent` caller; a `_meta` session id the call carries (Codex's
//! `x-codex-turn-metadata`); the process, for a client known to run one
//! process per conversation; else none (every answer whole).

use std::path::Path;

use crate::json;
use crate::json::Value;

/// A served profile. `slim` parses to [`Profile::Pull`] for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Today's surface: hooks do the steering.
    Full,
    /// No hooks: the tools steer to memory.
    Pull,
}

/// The profile names accepted, for a refusal.
pub const NAMES: &str = "full, pull, slim";

/// The stderr line when `slim` is named: it is served as pull until P5.
pub const SLIM_NOTE: &str = "atlas: profile slim is served as pull until the slim surface ships";

/// The line every pull answer ends with when the call has no conversation
/// key: the card cannot be sent once, so it is pointed at.
pub const POINTER: &str = "no-arg recall: where the work stands";

/// The `by_client` entries atlas ships, under any the configuration names.
pub const SHIPPED_BY_CLIENT: &[(&str, Profile)] = &[("claude-code", Profile::Full), ("codex-mcp-client", Profile::Full)];

/// Clients known to start one server process per conversation: for them the
/// process is the conversation (rule 3).
pub const ONE_PROCESS_PER_CONVERSATION: &[&str] = &["claude-code", "codex-mcp-client"];

impl Profile {
    /// A profile by name, and whether the name was `slim`.
    ///
    /// # Errors
    ///
    /// An unknown name, naming the allowed set.
    pub fn parse(name: &str) -> Result<(Profile, bool), String> {
        match name {
            "full" => Ok((Profile::Full, false)),
            "pull" => Ok((Profile::Pull, false)),
            "slim" => Ok((Profile::Pull, true)),
            o => Err(format!("unknown profile {o:?}; use one of {NAMES}")),
        }
    }

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Full => "full",
            Profile::Pull => "pull",
        }
    }

    /// Whether `hook` is left out of `tools/list` and refused to a model.
    pub fn hides_hook(self) -> bool {
        self == Profile::Pull
    }

    /// Whether a conversation's first call carries the project card, and an
    /// answer with no conversation key ends with [`POINTER`].
    pub fn sends_card(self) -> bool {
        self == Profile::Pull
    }

    /// Whether answers may end with the related-records footer
    /// ([`FooterMode`]); full never does, its hooks do that work.
    pub fn may_footer(self) -> bool {
        self == Profile::Pull
    }
}

/// `pull.footer`: whether a pull answer ends with related records
/// (HOOKLESS_DESIGN 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FooterMode {
    /// On until a hook event is seen, then off for good.
    Auto,
    /// Always, hooks or not.
    On,
    /// Never (the default: the pull-arm memory eval showed no payback,
    /// so a client with no config pays no footer tokens).
    #[default]
    Off,
}

impl FooterMode {
    /// A mode by name.
    ///
    /// # Errors
    ///
    /// An unknown name, naming the allowed set.
    pub fn parse(name: &str) -> Result<FooterMode, String> {
        match name {
            "auto" => Ok(FooterMode::Auto),
            "on" => Ok(FooterMode::On),
            "off" => Ok(FooterMode::Off),
            o => Err(format!("unknown footer mode {o:?}; use one of auto, on, off")),
        }
    }
}

/// The footer's budget for one answer, in tokens (the shipped
/// `recall.budget_tokens`).
pub const FOOTER_ANSWER_TOKENS: usize = 150;

/// The footer's default budget for one conversation, in tokens
/// (`pull.footer_session_tokens`).
pub const FOOTER_SESSION_TOKENS: usize = 1_500;

/// The line that ends the footer's life in a process: told once, on the
/// first answer after a hook event is seen.
pub const FOOTER_OFF: &str = "atlas: hooks are running, so the related-records footer is off (pull.footer = on keeps it)";

/// Where a profile choice came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `--profile NAME`.
    Flag,
    /// `ATLAS_PROFILE`.
    Env,
    /// `profiles.by_client` (or a shipped entry).
    ByClient,
    /// Nothing matched.
    Default,
}

impl Source {
    /// Its name, as the serve log and `atlas doctor` write it.
    pub fn name(self) -> &'static str {
        match self {
            Source::Flag => "flag",
            Source::Env => "env",
            Source::ByClient => "by_client",
            Source::Default => "default",
        }
    }
}

/// A profile and where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    /// The profile served.
    pub profile: Profile,
    /// What chose it.
    pub from: Source,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "profile {} (from {})", self.profile.name(), self.from.name())
    }
}

/// Picks the profile: the flag or env choice, else the client's entry, else
/// pull.
#[derive(Debug, Clone, Default)]
pub struct Selector {
    /// The flag's profile, else the env's.
    forced: Option<Choice>,
    /// Exact client names to profiles: the configuration's over the shipped.
    by_client: Vec<(String, Profile)>,
    /// Whether any of them named `slim`.
    slim: bool,
}

impl Selector {
    /// A selector from the flag, the environment value and the
    /// configuration's `profiles.by_client` (name, profile name). An empty
    /// environment value is unset.
    ///
    /// # Errors
    ///
    /// An unknown profile name in any of them, saying where.
    pub fn new(flag: Option<&str>, env: Option<&str>, by_client: &[(String, String)]) -> Result<Selector, String> {
        let mut slim = false;
        let mut parse = |at: &str, name: &str| {
            let (p, s) = Profile::parse(name).map_err(|e| format!("{at}: {e}"))?;
            slim |= s;
            Ok::<Profile, String>(p)
        };
        let flag = flag.map(|n| parse("--profile", n)).transpose()?;
        let env = env.filter(|e| !e.is_empty()).map(|n| parse("ATLAS_PROFILE", n)).transpose()?;
        let mut map: Vec<(String, Profile)> = SHIPPED_BY_CLIENT.iter().map(|(n, p)| (n.to_string(), *p)).collect();
        for (client, name) in by_client {
            let p = parse(&format!("profiles.by_client.{client}"), name)?;
            match map.iter_mut().find(|(c, _)| c == client) {
                Some(e) => e.1 = p,
                None => map.push((client.clone(), p)),
            }
        }
        let forced = match (flag, env) {
            (Some(p), _) => Some(Choice { profile: p, from: Source::Flag }),
            (None, Some(p)) => Some(Choice { profile: p, from: Source::Env }),
            (None, None) => None,
        };
        Ok(Selector { forced, by_client: map, slim })
    }

    /// The profile before any client is known (no `initialize`, or one that
    /// names no client): the flag's or env's, else pull.
    pub fn at_start(&self) -> Choice {
        self.forced.unwrap_or(Choice { profile: Profile::Pull, from: Source::Default })
    }

    /// The profile for the client `initialize` named, first match wins.
    pub fn for_client(&self, client: Option<&str>) -> Choice {
        if let Some(c) = self.forced {
            return c;
        }
        match client.and_then(|n| self.by_client.iter().find(|(c, _)| c == n)) {
            Some((_, p)) => Choice { profile: *p, from: Source::ByClient },
            None => self.at_start(),
        }
    }

    /// Whether `slim` was named anywhere (served as pull, [`SLIM_NOTE`]).
    pub fn slim_named(&self) -> bool {
        self.slim
    }

    /// The client entries, shipped and configured.
    pub fn by_client(&self) -> &[(String, Profile)] {
        &self.by_client
    }
}

/// Whether the client named at `initialize` runs one server process per
/// conversation (rule 3): an exact name in [`ONE_PROCESS_PER_CONVERSATION`].
pub fn one_process_per_conversation(client: &str) -> bool {
    ONE_PROCESS_PER_CONVERSATION.contains(&client)
}

/// Who a call belongs to: what repeat dedupe compares within, and where
/// pull's first-call card is sent once (HOOKLESS_DESIGN 2.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conversation {
    /// Rule 1: the `session/agent` a hook announced the call with.
    Hook(String),
    /// Rule 1.5: a session id the call's `_meta` carries.
    Meta(String),
    /// Rule 2, reserved: an HTTP `Mcp-Session-Id` (P8). Never built yet.
    HttpSession(String),
    /// Rule 3: the server process, for a client that runs one per
    /// conversation.
    Process,
    /// Rule 4: nothing says; every answer whole.
    None,
}

impl Conversation {
    /// The key of a call: `heard` is what the hooks said
    /// ([`crate::tools::dedup::Dedup::caller`]: the announcing caller,
    /// [`crate::tools::dedup::PROCESS`] when no hook has been seen, `None`
    /// for a call a hooked stream did not announce); `meta` the call's
    /// `_meta` session id; `per_process` whether the client runs one process
    /// per conversation.
    pub fn decide(heard: Option<String>, meta: Option<&str>, per_process: bool) -> Conversation {
        let meta = meta.filter(|m| !m.is_empty());
        match heard {
            Some(c) if c != crate::tools::dedup::PROCESS => Conversation::Hook(c),
            heard => match meta {
                Some(m) => Conversation::Meta(m.to_string()),
                // Once a hook was seen, an unannounced call is compared with
                // nothing, as before.
                None if heard.is_some() && per_process => Conversation::Process,
                None => Conversation::None,
            },
        }
    }

    /// The dedupe caller this key compares within; `None` for no key.
    pub fn scope(&self) -> Option<String> {
        match self {
            Conversation::Hook(c) => Some(c.clone()),
            // Never a hook's `session/agent`, which a PreCompact forgets by
            // its `session/` prefix.
            Conversation::Meta(m) => Some(format!("_meta:{m}")),
            Conversation::HttpSession(s) => Some(format!("_http:{s}")),
            Conversation::Process => Some(crate::tools::dedup::PROCESS.to_string()),
            Conversation::None => None,
        }
    }
}

/// The session id a `tools/call`'s `_meta` carries: Codex's
/// `x-codex-turn-metadata.session_id` (an object, or its JSON text).
pub fn meta_session(params: &Value) -> Option<String> {
    let t = params.get("_meta")?.get("x-codex-turn-metadata")?;
    let parsed;
    let t = match t {
        Value::String(s) => {
            parsed = json::parse(s).ok()?;
            &parsed
        }
        o => o,
    };
    t.get("session_id").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The `initialize` capabilities of a profile: the same for every profile
/// today (L3-Q5 a; L4 adds `prompts` here). `listChanged` is declared so a
/// client acts on the notice a hot swap sends (#191).
pub fn capabilities(_profile: Profile) -> Value {
    json!({"tools": {"listChanged": true}, "resources": {}})
}

/// The `initialize` instructions of a profile, from the server's own: the
/// same for every profile today (L3-Q5 a; L4 decides).
pub fn instructions(_profile: Profile, server: String) -> String {
    server
}

/// The lane a pull `journal` without one files to: `inbox:<client>`, the
/// client's name kept to letters, digits, `.`, `_` and `-`.
pub fn inbox_lane(client: &str) -> String {
    let c: String = client.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    format!("inbox:{}", if c.is_empty() { "unknown" } else { &c })
}

/// `atlas doctor`'s profile lines for the configuration at `config`, with
/// `ATLAS_PROFILE` as it is set now.
pub fn doctor_lines(config: Option<&Path>) -> Vec<String> {
    // Nothing configured: nothing to say beyond the defaults.
    if !config.is_some_and(Path::exists) && std::env::var_os("ATLAS_PROFILE").is_none_or(|v| v.is_empty()) {
        return Vec::new();
    }
    let by_client = match config.filter(|p| p.exists()).map(crate::config::Config::load).transpose() {
        Ok(c) => c.and_then(|c| c.profiles).map(|p| p.by_client).unwrap_or_default(),
        Err(e) => return vec![format!("profile: not checked, the configuration could not be read: {e}")],
    };
    let env = std::env::var("ATLAS_PROFILE").ok();
    match Selector::new(None, env.as_deref(), &by_client) {
        Err(e) => vec![format!("profile: refused at start: {e}")],
        Ok(s) => {
            let map: Vec<String> = s.by_client().iter().map(|(c, p)| format!("{c}={}", p.name())).collect();
            let mut out = vec![format!("{} for a client with no by_client entry; by_client: {}", s.at_start(), map.join(", "))];
            if s.slim_named() {
                out.push(SLIM_NOTE.to_string());
            }
            out
        }
    }
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
