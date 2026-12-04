//! Runtime settings of the memory store, the recall hook and the
//! context-cap hook, resolved from the configuration.

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::error::Result;

use super::export::{ExportSpec, Shape};

/// Recall budgets and the relevance gate.
#[derive(Debug, Clone, PartialEq)]
pub struct RecallSettings {
    /// Tokens one prompt's recall may inject (pointers: title and key).
    pub budget_tokens: usize,
    /// Tokens a lane recall may take.
    pub lane_budget_tokens: usize,
    /// The least FTS5 score (negated bm25) a record needs.
    pub fts_floor: f64,
    /// The least number of distinct query words a record must contain.
    pub min_terms: usize,
    /// The cosine a lexical match also needs, when a model is loaded.
    pub cos_floor: f32,
    /// The cosine at which a record passes on meaning alone.
    pub cos_alone: f32,
    /// Tokens of the prompt that are embedded (its head).
    pub query_tokens: usize,
    /// The bm25 floor of a lexical match when a model is loaded (the
    /// cosine floor then guards it, so it is calibrated lower).
    pub hybrid_fts_floor: f64,
    /// With a model, how far below the prompt's best cosine a recalled
    /// record may be.
    pub cos_margin: f32,
    /// The cosine below which a hook injects a record not at all (records
    /// without a vector are not held to it).
    pub inject_floor: f32,
    /// The tokens one session's (or subagent's) recall injections may use
    /// in all; past it the hooks inject nothing more and `recall {query}`
    /// still answers. 0 is no cap.
    pub session_budget_tokens: usize,
    /// The most pointers one main-session prompt gets; the rest are counted
    /// in the `+N more` line. A subagent's brief is not capped. 0 is no cap.
    pub prompt_pointers: usize,
    /// Whether a `recall {query}` pointer ends with its anchor
    /// (`@src:path:line`, see [`super::recall::pointer_anchor`]).
    pub pointer_anchors: bool,
    /// Context selection of what the hooks inject (see [`super::select`]).
    pub select: super::select::Select,
    /// `memory.rules`, experimental and off by default: what the hooks and the
    /// sync do with rules and memories (see [`super::rules::Mode`]).
    pub rules: super::rules::Mode,
    /// Whether `memory.rules` is set at all. Unset, the `recall` tool's query
    /// answers live ([`RecallSettings::query_rules`]); `false` is today's
    /// answer, the off switch.
    pub rules_set: bool,
    /// What a subagent is given at its start (`recall.subagent_context`).
    pub subagent_context: SubagentContext,
    /// Whether `recall.subagent_context` is set at all: the no-compiler
    /// warning is for a `"binding"` the user set, not the default.
    pub subagent_context_set: bool,
    /// `recall.richer_binding`: whether the Binding's handoff line names
    /// the handoffs it replaces ([`crate::binding::compile_as`]). On by
    /// default (journal:ATLAS-V03:0548); off gives the Binding as it was.
    pub richer_binding: bool,
    /// The bytes the one lane view a main-session prompt gets may take;
    /// every other lane the prompt names is one [`super::recall::lane_head`]
    /// line. 0 (the default) is today's: each named lane's view whole, up to
    /// `lane_budget_tokens`.
    pub main_lane_bytes: usize,
}

/// What a subagent is given at its start (`recall.subagent_context`, the
/// AB-2 arms of the brief-only design).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubagentContext {
    /// The opt-out to the views of the lanes its brief names, the project
    /// graph's lines for the repositories it names, and pointers (the
    /// default before "binding"; also the "binding" fallback).
    Recall,
    /// The default: only the Binding block of the lane its brief declares
    /// (or of the keys it names, with no lane), compiled at launch and
    /// matched to the agent by its launch's tool use id; no lane view and
    /// no pointers. A Binding answer is at most
    /// [`crate::hooks::SUBAGENT_CONTEXT_CHARS`] characters. When the
    /// Binding would be empty (no lane and no keys, no compiler set, or an
    /// empty block), the agent is given the [`SubagentContext::Recall`]
    /// answer instead.
    #[default]
    Binding,
    /// Nothing of the lane or the store (orchestration lines stay).
    Off,
}

impl SubagentContext {
    /// The mode a `recall.subagent_context` value names.
    pub fn parse(v: &str) -> Option<SubagentContext> {
        match v {
            "recall" => Some(SubagentContext::Recall),
            "binding" => Some(SubagentContext::Binding),
            "off" => Some(SubagentContext::Off),
            _ => None,
        }
    }
}

/// The pull profile's footer settings (`pull`, see [`crate::profile`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PullSettings {
    /// `pull.footer`.
    pub footer: crate::profile::FooterMode,
    /// `pull.footer_session_tokens`: the footer's budget for one
    /// conversation, in tokens (0 sends none).
    pub footer_session_tokens: usize,
}

impl RecallSettings {
    /// The mode `recall {query}` answers in: [`super::rules::Mode::Live`] (a
    /// hit on a replaced ruling is answered by its successor, tagged with the
    /// title it replaces, and an asking lane's records come first) when
    /// `memory.rules` is unset, else the setting. This is the default recall
    /// (journal:ATLAS-V03:0594); the hooks and the sync keep reading
    /// [`RecallSettings::rules`], so unset leaves them as they were.
    pub fn query_rules(&self) -> super::rules::Mode {
        if self.rules_set {
            self.rules
        } else {
            super::rules::Mode::Live
        }
    }

    /// The gate these settings describe.
    pub fn gate(&self, hybrid: bool) -> super::recall::Gate {
        let fts_floor = if hybrid { self.hybrid_fts_floor } else { self.fts_floor };
        super::recall::Gate { rules: self.rules, fts_floor, min_terms: self.min_terms, cos_floor: self.cos_floor, cos_alone: self.cos_alone }
    }
}

/// Context-cap thresholds: of every agent with orchestrated mode off (the
/// v0.2 cap), and of the main session (`cap.main_session`). In
/// orchestrated mode each subagent kind has its own in
/// [`crate::orchestrate::OrchSettings`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapSettings {
    /// Warn at this many context tokens (`cap.warn_tokens`; default
    /// 450,000, or in orchestrated mode 285,000 scaled to the window).
    pub warn_tokens: u64,
    /// Block every tool but `handoff` at this many (`cap.block_tokens`;
    /// default 500,000, or in orchestrated mode 450,000 scaled to the
    /// window).
    pub block_tokens: u64,
    /// Warn again after this many more tokens.
    pub warn_every: u64,
    /// Apply to the main session too (default on, ATLAS-CLEAR 0006): advisory
    /// only, it is told to ask the user for /compact (or /clear) and is never
    /// blocked.
    pub main_session: bool,
    /// The main session's compact point (`cap.main_warn_tokens`; default
    /// `warn_tokens`, which 0 stands for).
    pub main_warn_tokens: u64,
}

/// The context cap of v0.2, kept with orchestrated mode off.
const V02_WARN: u64 = 450_000;
const V02_BLOCK: u64 = 500_000;

/// Compaction settings (see [`crate::checkpoint`]).
#[derive(Debug, Clone, PartialEq)]
pub struct CompactSettings {
    /// The compaction features are on (`compact.enabled`, default true; an
    /// explicit false turns them off). Off, the hooks do no checkpoint, card,
    /// ref report or deferral.
    pub enabled: bool,
    /// Block a proactive automatic compaction while a tool chain runs.
    pub defer: bool,
    /// The window `defer` measures against (0: inferred).
    pub window: u64,
    /// The checkpoint card's budget in tokens.
    pub card_tokens: usize,
    /// Ask the main session for its checkpoint entry before the predicted
    /// automatic compaction, and defer that compaction once for it
    /// (`compact.checkpoint_prompt`).
    pub checkpoint_prompt: bool,
    /// How far before the predicted point it is asked, in tokens.
    pub checkpoint_margin: u64,
    /// The context right after a compaction past which a clear is
    /// recommended instead of another (0: never).
    pub clear_floor: u64,
    /// Model id to context window (`compact.model_windows`), over the
    /// built-in table, for the subagent compaction block.
    pub model_windows: std::collections::BTreeMap<String, u64>,
    /// Claude Code's own automatic-compaction inputs, from the environment.
    pub claude: crate::autocompact::ClaudeCompact,
}

impl Default for CompactSettings {
    fn default() -> Self {
        CompactSettings {
            enabled: true,
            defer: false,
            window: 0,
            card_tokens: 400,
            checkpoint_prompt: true,
            checkpoint_margin: crate::autocompact::DEFAULT_MARGIN,
            clear_floor: crate::autocompact::DEFAULT_CLEAR_FLOOR,
            model_windows: std::collections::BTreeMap::new(),
            claude: crate::autocompact::ClaudeCompact::default(),
        }
    }
}

/// Everything the memory tools and hooks need.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The store file.
    pub store: PathBuf,
    /// The private export folder, if exports are on.
    pub export_dir: Option<PathBuf>,
    /// The exports.
    pub exports: Vec<ExportSpec>,
    /// Seconds between automatic snapshots (0: off).
    pub snapshot_secs: u64,
    /// The snapshot folder.
    pub snapshot_dir: PathBuf,
    /// Snapshot size cap in bytes.
    pub snapshot_cap: u64,
    /// Recall settings.
    pub recall: RecallSettings,
    /// The pull profile's related-records footer (`pull`).
    pub pull: PullSettings,
    /// The packed embedding model the gate scores meaning with (see
    /// [`crate::models::semantic_model`]). A missing file leaves the gate
    /// lexical until it appears.
    pub model: PathBuf,
    /// Encoder threads for embedding records.
    pub embed_threads: usize,
    /// Every hook event's time budget (`hooks.budget_ms`, see
    /// [`crate::hook_budget`]).
    pub hook_budget: std::time::Duration,
    /// Context-cap settings.
    pub cap: CapSettings,
    /// Orchestrator mode: agent caps and per-kind context limits.
    pub orchestrate: crate::orchestrate::OrchSettings,
    /// Compaction settings.
    pub compact: CompactSettings,
    /// Bytes per token (the ledger's ratio).
    pub bytes_per_token: f64,
    /// The index database, for the token log.
    pub index_db: PathBuf,
    /// The rulebook: its pre-atlas reads are the measured "brief without
    /// atlas" ([`crate::tokens::brief_measured`], matched by path text), and
    /// its size at each subagent start is logged as the "if read whole"
    /// line (see [`crate::tokens::log_brief`]). The configured
    /// `memory.brief_reference`, else the first `items` export.
    pub brief_reference: Option<PathBuf>,
    /// The configuration's `lean` section (see [`crate::config::Config::lean`]).
    pub lean: Option<crate::json::Value>,
    /// Memory folders whose memories marked `scope: user` the user export
    /// also imports (see [`crate::project`]).
    pub user_scope_from: Vec<PathBuf>,
    /// The user layer's memory folder: `remember` with `scope: user` writes
    /// there (see [`crate::project`]).
    pub user_memory: Option<PathBuf>,
    /// The user-level state folder of a configuration with projects: the
    /// asked-once offer state and the routing switch live there, shared by
    /// every project (else both stay beside the index database).
    pub user_state: Option<PathBuf>,
    /// The opt-in transcript source (`memory.transcripts`).
    pub transcripts: bool,
    /// The resume card at a new or cleared session (`memory.resume_card`).
    pub resume_card: bool,
    /// Days after which an open question is flagged stale
    /// (`memory.question_stale_days`, default [`crate::questions::STALE_DAYS`]).
    pub question_stale_days: i64,
    /// Idea capture and its surfaces (`memory.ideas`), off by default.
    pub ideas: crate::ideas::IdeaSettings,
    /// The active project's repositories and links, when there is one.
    pub graph: Option<std::sync::Arc<crate::project::Graph>>,
    /// The memory index as a tree (see [`super::tree`]).
    pub tree: Option<super::tree::TreeSpec>,
    /// `project_tracking.atlassian`, when configured: the queue hint says
    /// whether `atlas track snapshot` can read a ticket directly.
    pub trackers: Option<crate::trackers::Settings>,
    /// Worktree gc (`worktrees`; see [`crate::worktree_gc`]).
    pub worktrees: crate::worktree_gc::GcSettings,
    /// The `pr_events` section, for the SessionStart auto-start
    /// ([`crate::pr_autostart`]); `None` when absent or not valid.
    pub pr_events: Option<crate::pr_listen::Settings>,
}

/// The default relevance floor: the negated bm25 a record needs. Derived by
/// `cargo xtask calibrate-recall` from `--recall-scores` over 40 prompts unrelated
/// to the corpus (the floor clears every one of them) and 80 real prompts
/// (64 of 80 then recall something); see `docs/design/atlas-c.md`. bm25
/// scales with the corpus, so a different corpus recalibrates it.
pub const DEFAULT_FTS_FLOOR: f64 = 9.72;
/// The number of records in the store the bm25 floors were calibrated on.
pub const CALIBRATION_RECORDS: i64 = 1400;

/// The factor a calibrated bm25 floor is scaled by for a store of
/// `records` records. bm25 sums each matched term's IDF, and FTS5's IDF of
/// a term found in one record is `ln((N - 0.5) / 1.5)`: on a small store
/// every score shrinks with it, so an absolute floor tuned on a large store
/// recalls nothing on a new one. The floor follows the same curve (1.0 at
/// the calibration size, 0.27 at 10 records, 0 below 3); the matched-words
/// rule still guards an unrelated prompt.
pub fn floor_scale(records: i64) -> f64 {
    let idf = |n: i64| ((n as f64 - 0.5) / 1.5).ln().max(0.0);
    idf(records) / idf(CALIBRATION_RECORDS)
}

/// The default [`RecallSettings::cos_margin`]. Measured on a replay of 24
/// orchestrator prompts against a 1,400-record store with the bge int8
/// model: the records labelled off-topic passed the gate at cosines 0.47 to
/// 0.56 while each prompt's best was 0.58 to 0.75; 0.10 below the best
/// drops most of them and keeps every top record.
pub const DEFAULT_COS_MARGIN: f32 = 0.10;

/// The default [`RecallSettings::pointer_anchors`], measured on the memory
/// eval (see `cargo xtask memory-eval`, its anchors rows).
pub const DEFAULT_POINTER_ANCHORS: bool = false;

/// The default [`RecallSettings::prompt_pointers`]. On the TOKEN-AUDIT
/// (journal:ATLAS-V03:0050) 8.3% of the orchestrator's pointers were ever
/// used.
pub const DEFAULT_PROMPT_POINTERS: usize = 2;

/// The default [`RecallSettings::inject_floor`] (journal:ATLAS-EFFICIENCY:0004).
/// On 14 days of live hook data (`atlas --hook-report --rows`, see
/// [`crate::hook_hits::tune`]) 0.60 dropped 3,480 pointer rows, about 37k
/// tokens a week, for 8.3% of the hits, and left the memory eval and its
/// hook replay unchanged (61/70 informed, 52/70 strict); 0.66 lost 2
/// informed and 1 strict replay answers.
pub const DEFAULT_INJECT_FLOOR: f32 = 0.60;

/// The default least number of distinct query words in a recalled record.
pub const DEFAULT_MIN_TERMS: usize = 3;
/// The default floors of the hybrid gate (a model loaded), derived together
/// by `cargo xtask calibrate-recall` over the same 120 prompts with the bge
/// int8 model: 0 of 40 unrelated prompts recall anything, 69 of 80 real ones
/// do (64 with the lexical gate). A different model or corpus recalibrates.
pub const DEFAULT_HYBRID_FTS_FLOOR: f64 = 8.89;
/// The default cosine a lexical match also needs (with a model): the floor
/// chosen by the cos_floor sweep on the 30-prompt off-topic set and the
/// 303-prompt hook replay (journal:ATLAS-V05-MEASURE:0010), the lowest arm
/// that passes both parts at a 600-token budget with 2 prompt pointers. It
/// lets no more off-topic records through than 0.57 at 150 tokens did.
pub const DEFAULT_COS_FLOOR: f32 = 0.53;
/// The default hook recall budget in tokens. Pointers, not bodies: a title
/// and key is about 30 tokens. The best strict score of the four-cell hook
/// replay (181 of 303 prompts, about 70 injected tokens per prompt, against
/// 179 at 150 tokens).
pub const DEFAULT_BUDGET_TOKENS: usize = 600;
/// The default cosine at which a record passes on meaning alone: above the
/// highest cosine of any unrelated prompt's candidate (0.70).
pub const DEFAULT_COS_ALONE: f32 = 0.72;
/// The default number of prompt tokens the gate embeds: the same verdicts
/// as 64, 128 and 512 tokens on the calibration prompts, at half the p99
/// of 64 (the encoder's cost grows with the tokens).
pub const DEFAULT_QUERY_TOKENS: usize = 32;

impl Settings {
    /// Resolves settings from an optional configuration and the index
    /// database path.
    ///
    /// # Errors
    ///
    /// [`crate::Error::InvalidArgument`] for an unknown export shape.
    pub fn from_config(c: Option<&Config>, db: &Path) -> Result<Settings> {
        let beside = db.parent().unwrap_or(Path::new(".")).to_path_buf();
        let m = c.and_then(|c| c.memory.clone()).unwrap_or_default();
        let r = c.and_then(|c| c.recall.clone()).unwrap_or_default();
        let k = c.and_then(|c| c.cap.clone()).unwrap_or_default();
        let store = m.store.clone().unwrap_or_else(|| beside.join("memory.sqlite"));
        let orchestrate = crate::orchestrate::resolve(c.and_then(|c| c.orchestrate.as_ref()), k.warn_tokens, k.block_tokens, |n| std::env::var(n).ok());
        let mut exports = Vec::new();
        for e in &m.exports {
            exports.push(ExportSpec {
                name: e.name.clone(),
                shape: Shape::parse(&e.shape)?,
                path: PathBuf::from(&e.path),
                index: e.index.clone().unwrap_or_else(|| "MEMORY.md".into()),
                handoffs: e.handoffs,
                index_cap: e.index_cap,
                index_topics: e.index_topics.as_ref().map(|ts| ts.iter().map(|t| (t.name.clone(), t.words.clone())).collect()),
            });
        }
        let snapshot_dir = m.snapshot_dir.clone().unwrap_or_else(|| store.parent().unwrap_or(Path::new(".")).join("snapshots"));
        let brief_reference = m.brief_reference.clone().or_else(|| {
            let dir = m.export_dir.as_ref()?;
            exports.iter().find(|e| e.shape == Shape::Items && e.name != super::rules::CLAUDE_MD).map(|e| dir.join(&e.path))
        });
        Ok(Settings {
            store,
            export_dir: m.export_dir.clone(),
            exports,
            snapshot_secs: m.snapshot_hours.unwrap_or(24) as u64 * 3600,
            snapshot_dir,
            snapshot_cap: m.snapshot_cap_mb.unwrap_or(1024) as u64 * 1024 * 1024,
            recall: RecallSettings {
                budget_tokens: r.budget_tokens.unwrap_or(DEFAULT_BUDGET_TOKENS),
                lane_budget_tokens: r.lane_budget_tokens.unwrap_or(2000),
                fts_floor: r.fts_floor.unwrap_or(DEFAULT_FTS_FLOOR),
                min_terms: r.min_terms.unwrap_or(DEFAULT_MIN_TERMS),
                cos_floor: r.cos_floor.map_or(DEFAULT_COS_FLOOR, |x| x as f32),
                cos_alone: r.cos_alone.map_or(DEFAULT_COS_ALONE, |x| x as f32),
                query_tokens: r.query_tokens.unwrap_or(DEFAULT_QUERY_TOKENS),
                hybrid_fts_floor: r.hybrid_fts_floor.unwrap_or(DEFAULT_HYBRID_FTS_FLOOR),
                cos_margin: DEFAULT_COS_MARGIN,
                inject_floor: r.inject_floor.map_or(DEFAULT_INJECT_FLOOR, |x| x as f32),
                session_budget_tokens: r.session_budget_tokens.unwrap_or(0),
                prompt_pointers: r.prompt_pointers.unwrap_or(DEFAULT_PROMPT_POINTERS),
                pointer_anchors: r.pointer_anchors.unwrap_or(DEFAULT_POINTER_ANCHORS),
                rules: super::rules::Mode::of(m.rules),
                rules_set: m.rules.is_some(),
                subagent_context: r.subagent_context.unwrap_or_default(),
                subagent_context_set: r.subagent_context.is_some(),
                richer_binding: r.richer_binding.unwrap_or(true),
                main_lane_bytes: r.main_lane_bytes.unwrap_or(0),
                select: {
                    let d = super::select::Select::default();
                    let x = r.select.clone().unwrap_or_default();
                    super::select::Select {
                        enabled: x.enabled.unwrap_or(d.enabled),
                        dup_cos: x.dup_cos.map_or(d.dup_cos, |v| v as f32),
                        dup_overlap: x.dup_overlap.map_or(d.dup_overlap, |v| v as f32),
                        trim_chars: x.trim_chars.unwrap_or(d.trim_chars).max(16),
                        lane_chars: x.lane_chars.map_or(d.lane_chars, |n| if n == 0 { 0 } else { n.max(16) }),
                    }
                },
            },
            pull: {
                let p = c.and_then(|c| c.pull.clone()).unwrap_or_default();
                PullSettings { footer: p.footer.unwrap_or_default(), footer_session_tokens: p.footer_session_tokens.unwrap_or(crate::profile::FOOTER_SESSION_TOKENS) }
            },
            model: crate::models::semantic_model(c, db),
            embed_threads: c.and_then(|c| c.semantic.as_ref()).and_then(|s| s.threads).unwrap_or(crate::config::DEFAULT_EMBED_THREADS).max(1),
            hook_budget: crate::hook_budget::limit(c.and_then(|c| c.hooks.as_ref()).and_then(|h| h.budget_ms)),
            cap: CapSettings {
                warn_tokens: if orchestrate.enabled { orchestrate.other.handoff } else { k.warn_tokens.map_or(V02_WARN, |w| w as u64) },
                block_tokens: if orchestrate.enabled { orchestrate.other.limit } else { k.block_tokens.map_or(V02_BLOCK, |b| b as u64) },
                warn_every: k.warn_every.unwrap_or(25_000) as u64,
                main_session: k.main_session.unwrap_or(true),
                main_warn_tokens: k.main_warn_tokens.map_or(0, |w| w as u64),
            },
            orchestrate,
            compact: {
                let x = c.and_then(|c| c.compact.clone()).unwrap_or_default();
                let d = CompactSettings::default();
                CompactSettings {
                    enabled: x.enabled.unwrap_or(d.enabled),
                    defer: x.defer.unwrap_or(d.defer),
                    window: x.window.map_or(d.window, |w| w as u64),
                    card_tokens: x.card_tokens.unwrap_or(d.card_tokens),
                    checkpoint_prompt: x.checkpoint_prompt.unwrap_or(d.checkpoint_prompt),
                    checkpoint_margin: x.checkpoint_margin.map_or(d.checkpoint_margin, |m| m as u64),
                    clear_floor: x.clear_floor.map_or(d.clear_floor, |f| f as u64),
                    model_windows: x.model_windows.unwrap_or_default(),
                    claude: crate::autocompact::ClaudeCompact::from_sources(&|n| std::env::var(n).ok(), crate::claude_settings::Paths::user_settings().as_ref()),
                }
            },
            bytes_per_token: c.and_then(|c| c.bytes_per_token).unwrap_or(crate::tokens::DEFAULT_BYTES_PER_TOKEN),
            index_db: db.to_path_buf(),
            brief_reference,
            lean: c.and_then(|c| c.lean.clone()),
            user_scope_from: m.user_scope_from.clone(),
            user_memory: m.user_memory.clone(),
            user_state: m.user_state.clone(),
            transcripts: m.transcripts.unwrap_or(false),
            resume_card: m.resume_card.unwrap_or(true),
            question_stale_days: m.question_stale_days.and_then(|d| i64::try_from(d).ok()).unwrap_or(crate::questions::STALE_DAYS),
            ideas: m.ideas.clone().unwrap_or_default(),
            graph: None,
            tree: m.tree.clone(),
            trackers: c.and_then(|c| crate::trackers::Settings::from_config(c.trackers.as_ref()).ok().flatten()),
            worktrees: crate::worktree_gc::GcSettings::from_spec(c.and_then(|c| c.worktrees.as_ref())),
            // `.ok()` drops nothing a loaded configuration holds: loading
            // rejects a `pr_events` section that is not valid, with the
            // message (autostart without a port included), so no session
            // runs on one in silence.
            pr_events: c.and_then(|c| c.pr_events.as_ref()).and_then(|v| crate::pr_listen::Settings::from_config(Some(v)).ok()),
        })
    }

    /// Bytes allowed for a token budget.
    pub fn bytes_for(&self, tokens: usize) -> usize {
        (tokens as f64 * self.bytes_per_token) as usize
    }

    /// The export memory records are listed in (the first memory-shaped one).
    pub fn memory_export(&self) -> Option<&ExportSpec> {
        self.exports.iter().find(|e| e.shape == Shape::MemoryDir)
    }

    /// The export new handoff records are added to.
    pub fn handoff_export(&self) -> Option<&ExportSpec> {
        self.exports.iter().find(|e| e.handoffs)
    }
}
