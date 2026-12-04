//! The configuration file: vaults, read-only sources and identifier
//! patterns, given with `--config PATH`.
//!
//! The format is JSON. It is read by hand from a parsed JSON value (no
//! derive), and every object's keys are checked, so a misspelt key is an
//! error rather than silently ignored. Patterns are regexes; `[0-9]` reads
//! better in JSON than `\\d`. Relative paths are taken from the
//! configuration file's folder.
//!
//! ```json
//! {
//!   "db": "state/atlas.sqlite",
//!   "vaults": [{"name": "notes", "path": "../Notes"}],
//!   "sources": [
//!     {"name": "handbook", "root": "../docs", "include": ["*.md"],
//!      "chunk": {"top_level_items": true}},
//!     {"name": "memory", "root": "../memory", "include": ["*.md"],
//!      "id_keys": ["name"], "names_kind": "memory"}
//!   ],
//!   "ids": [
//!     {"name": "ticket", "regex": "\\bTK-[0-9]{3}\\b"},
//!     {"name": "pr", "regex": "(?:^|[^A-Za-z0-9_&/])(?P<id>#[0-9]{1,5})\\b"}
//!   ],
//!   "wikilinks": true,
//!   "refresh_limit": 64
//! }
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use crate::json::{Map, Value};

use crate::chunk::ChunkRule;
use crate::error::{Error, Result};
use crate::registry::PatternSpec;

/// The largest configuration file read, in bytes.
pub const MAX_CONFIG: u64 = 1 << 20;

/// The default for [`Config::refresh_limit`].
pub const DEFAULT_REFRESH_LIMIT: usize = 64;

/// The default for [`Config::rescan_interval_s`]: how often a watched root
/// is walked anyway, as a safety net under change notification.
pub const DEFAULT_RESCAN_INTERVAL_S: u64 = 30;

/// A vault in the configuration.
#[derive(Debug, Clone)]
pub struct VaultSpec {
    /// Short name, as `--vault NAME=PATH`.
    pub name: String,
    /// The vault folder.
    pub path: PathBuf,
}

/// A read-only source in the configuration.
#[derive(Debug, Clone)]
pub struct SourceSpec {
    /// Short name; unique across vaults and sources.
    pub name: String,
    /// The folder the globs are relative to.
    pub root: PathBuf,
    /// Globs of the files to index (see [`crate::sources::Source::include`]).
    pub include: Vec<String>,
    /// Globs that drop matched files.
    pub exclude: Vec<String>,
    /// How files are cut into sections.
    pub chunk: ChunkRule,
    /// Frontmatter keys naming the identifier a file defines (default
    /// `["id"]`).
    pub id_keys: Option<Vec<String>>,
    /// Make every file stem an identifier of this kind.
    pub names_kind: Option<String>,
}

/// Whether atlas may run scip-clang on a code root's C++
/// (`code.roots[].cpp.trust`). The compilation database scip-clang reads is
/// the repository's own file and names the compiler it may run, so this is
/// off unless the root is trusted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CppTrust {
    /// The root's C++ is scanned; scip-clang never runs (the default).
    #[default]
    Off,
    /// scip-clang runs on a database whose content was approved (`atlas
    /// trust cpp`, or the session-start question); after any change to it
    /// the root is scanned until it is approved again.
    Ask,
    /// scip-clang runs on any database the root holds.
    Always,
}

/// A code root: a folder whose Rust (through `rust-analyzer scip`) and
/// WGSL (through [`crate::wgsl`]) are indexed for the `symbol` tool.
#[derive(Debug, Clone)]
pub struct CodeRootSpec {
    /// Short name; unique across vaults, sources and code roots.
    pub name: String,
    /// The folder: a Cargo workspace or package root for Rust, any folder
    /// for WGSL.
    pub root: PathBuf,
    /// Let rust-analyzer run this root's build scripts and load its proc
    /// macros (into a `rust-analyzer` folder of the workspace's target
    /// directory, so the project's own builds are not disturbed). Off by
    /// default: off, no compiler runs and derive-generated items are not
    /// indexed.
    pub build_scripts: bool,
    /// Its prebuilt SCIP files: `true` or absent, `index.scip` in a unit's
    /// folder; `false`, none; a path, the root folder's file; an object
    /// from unit folder (below the root; `""` or `"."` the root) to a path
    /// or `false`, other folders following the convention. Paths are
    /// relative to the configuration file.
    pub scip: crate::code::Prebuilt,
    /// Whether scip-clang may run on its C++ ([`CppTrust`]).
    pub cpp: CppTrust,
    /// Globs, relative to the root, of folders and files the code index
    /// leaves out ([`crate::code::excluded`]): the walk never enters them,
    /// so no unit of their own is indexed and nothing there is scanned. An
    /// indexer whose unit or workspace holds them (rust-analyzer, a unit
    /// folder above them) still reads them; its rows for them are dropped.
    pub exclude: Vec<String>,
}

/// `code.indexers` as an object: each named indexer's path, or `None` when
/// it is turned off.
pub type IndexerPaths = Vec<(String, Option<PathBuf>)>;

/// The code index settings (see [`crate::code`]).
#[derive(Debug, Clone, Default)]
pub struct CodeSpec {
    /// The roots indexed.
    pub roots: Vec<CodeRootSpec>,
    /// The rust-analyzer binary; found on `PATH` or through `rustup which`
    /// when absent.
    pub rust_analyzer: Option<PathBuf>,
    /// The SCIP indexers of the language table ([`crate::langs`]): `None`
    /// (the key absent, or `true`) finds each as
    /// [`crate::langs::Driver::find`] does; `Some(None)` (`false`) runs
    /// none; `Some(Some(map))` names tools: a path runs that binary (or Node
    /// package folder, or script), `false` turns the tool off, and a tool
    /// not named is found as usual.
    pub indexers: Option<Option<IndexerPaths>>,
    /// The longest a rust-analyzer run may take before it is killed
    /// (default [`crate::code::DEFAULT_TIMEOUT_S`]).
    pub timeout_s: Option<usize>,
    /// How long a root must go without a change before it is re-indexed
    /// (default [`crate::code::DEFAULT_DEBOUNCE_S`]).
    pub debounce_s: Option<usize>,
    /// A lock file (a shared build or GPU lock): while it exists, background
    /// re-indexing waits. Default none. Re-indexing also waits while any
    /// `cargo` process that is not an ancestor of atlas runs.
    pub defer_lock: Option<PathBuf>,
    /// Where `.scip` files and the indexer log go (default: a `code` folder
    /// beside the database).
    pub dir: Option<PathBuf>,
}

/// Semantic search settings (see [`crate::embed`]).
#[derive(Debug, Clone, Default)]
pub struct SemanticSpec {
    /// The packed model file (default: `models/embed.atm` beside the
    /// database). Semantic search is off while the file is absent.
    pub model: Option<PathBuf>,
    /// Encoder threads for embedding (default
    /// [`DEFAULT_EMBED_THREADS`]).
    pub threads: Option<usize>,
    /// The id in `models.files` whose file is the model when `model` is
    /// absent (default [`DEFAULT_MODEL_ID`]).
    pub model_id: Option<String>,
}

/// The model id semantic search and the recall gate use by default.
pub const DEFAULT_MODEL_ID: &str = "embed";

/// One file of the model list (see [`crate::models`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFileSpec {
    /// What `semantic.model_id` names it by.
    pub id: String,
    /// The file name it is stored under in the models folder.
    pub file: String,
    /// Where it is downloaded from: `https`, or `http` to the loopback
    /// address.
    pub url: String,
    /// Its SHA-256, lowercase hex.
    pub sha256: String,
    /// Its size in bytes.
    pub size: u64,
}

/// The model list and download settings.
#[derive(Debug, Clone, Default)]
pub struct ModelsSpec {
    /// The folder the files are kept in (default `models/` in the user's
    /// data folder).
    pub dir: Option<PathBuf>,
    /// Download missing files in the background when the server starts
    /// (default true). `atlas --setup` downloads them either way.
    pub auto_download: Option<bool>,
    /// The `curl` binary (default: the one Windows ships, else `curl` on
    /// `PATH`).
    pub curl: Option<PathBuf>,
    /// The files.
    pub files: Vec<ModelFileSpec>,
}

/// The server profiles (`profiles`, see [`crate::profile`]).
#[derive(Debug, Clone, Default)]
pub struct ProfilesSpec {
    /// Exact `clientInfo.name` to a profile name, checked at load; over the
    /// shipped entries ([`crate::profile::SHIPPED_BY_CLIENT`]).
    pub by_client: Vec<(String, String)>,
}

/// The pull profile's footer (`pull`, see [`crate::profile::FooterMode`]).
#[derive(Debug, Clone, Default)]
pub struct PullSpec {
    /// `footer`: auto, on or off (default).
    pub footer: Option<crate::profile::FooterMode>,
    /// `footer_session_tokens`: the footer's budget for one conversation.
    pub footer_session_tokens: Option<usize>,
}

/// The release check at session start (see `crate::update`).
#[derive(Debug, Clone, Default)]
pub struct UpdateSpec {
    /// Check for a newer signed release at session start (default true;
    /// `atlas settings off update` writes false). Builds from source never
    /// check.
    pub enabled: Option<bool>,
    /// A pinned version: when set, atlas stays on what is installed.
    pub pin: Option<String>,
    /// The manifest URL (default `crate::update::DEFAULT_URL`): `https`, or
    /// plain `http` to the loopback address. The signature check does not
    /// depend on where the manifest comes from.
    pub url: Option<String>,
    /// Tell the user when an update is available, staged or installed (a
    /// session start banner and a status line badge; default true). Off,
    /// a pinned or off setup asks for no manifest at all.
    pub notify: Option<bool>,
}

/// The self-calibration of the measured ratio (see `crate::calibrate`).
#[derive(Debug, Clone, Default)]
pub struct CalibrateSpec {
    /// Calibrate in the background when the server starts and the stored
    /// baseline is missing or stale (default true). `atlas --calibrate`
    /// runs it by hand either way.
    pub auto: Option<bool>,
    /// What leaves a transcript out, matched against its session folder and
    /// the Claude Code folder it is filed under (a replay keeps the folder of
    /// the session it copies, so the second is the only sign of it): a
    /// path (it has `/`, `\` or `:`) leaves out that folder and those
    /// below it; a word leaves out a folder path that has it as a whole
    /// word (split at every character but a letter or digit) below the
    /// project root that holds it (the whole path when none does). Replaces the
    /// default, `crate::calibrate::DEFAULT_SKIPS`.
    pub skip: Option<Vec<String>>,
    /// The handoff file-name pattern (default
    /// `crate::calibrate::DEFAULT_HANDOFF`).
    pub handoff: Option<String>,
}

/// One export of the memory store (see `crate::memory::export`).
#[derive(Debug, Clone, Default)]
pub struct ExportCfg {
    /// Its name, unique among exports.
    pub name: String,
    /// `memory`, `items` or `headings`.
    pub shape: String,
    /// The file, or the folder for `memory`, relative to `export_dir`.
    pub path: String,
    /// The index file inside a memory folder (default `MEMORY.md`).
    pub index: Option<String>,
    /// New handoff records are added to this export.
    pub handoffs: bool,
    /// Cut each index line to this many characters (default: no cut).
    pub index_cap: Option<usize>,
    /// Generate the memory index as a clustered summary under these topics
    /// (default: the line-per-memory index, byte-exact to its import).
    pub index_topics: Option<Vec<TopicCfg>>,
}

/// One topic header of a clustered memory index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TopicCfg {
    /// The header.
    pub name: String,
    /// Lowercase words; a memory is listed under the first topic with a word
    /// in its slug, else the first with a word in its description.
    pub words: Vec<String>,
}

/// The memory store's settings.
#[derive(Debug, Clone, Default)]
pub struct MemorySpec {
    /// The store file (default `memory.sqlite` beside the database).
    pub store: Option<PathBuf>,
    /// The private folder exports are written to (none: no exports).
    pub export_dir: Option<PathBuf>,
    /// The exports.
    pub exports: Vec<ExportCfg>,
    /// Hours between automatic snapshots (default 24).
    pub snapshot_hours: Option<usize>,
    /// The snapshot folder (default `snapshots/` beside the store).
    pub snapshot_dir: Option<PathBuf>,
    /// Snapshots are pruned oldest first past this many MB (default 1024).
    pub snapshot_cap_mb: Option<usize>,
    /// The rulebook a brief would tell an agent to read in full without
    /// atlas; its size at each subagent start is the "brief without atlas"
    /// reference (default: the first `items` export).
    pub brief_reference: Option<PathBuf>,
    /// Memory folders whose memories marked `scope: user` the `user` export
    /// also imports (the other projects' folders; set by
    /// [`crate::project::resolve`], not read from the file).
    pub user_scope_from: Vec<PathBuf>,
    /// The user layer's memory folder, where a memory written with `scope:
    /// user` goes (set by [`crate::project::resolve`], not read from the
    /// file).
    pub user_memory: Option<PathBuf>,
    /// The user-level state folder (the asked-once offer state and the
    /// routing switch, shared by every project; set by
    /// [`crate::project::resolve`], not read from the file).
    pub user_state: Option<PathBuf>,
    /// Index the session transcripts as an opt-in source (default false;
    /// see `crate::transcripts`).
    pub transcripts: Option<bool>,
    /// The resume card at a new or cleared session (default true; see
    /// `crate::resume`).
    pub resume_card: Option<bool>,
    /// Days after which an open question is flagged stale (default 3; see
    /// `crate::questions`).
    pub question_stale_days: Option<usize>,
    /// Experimental, off by default: whether atlas manages the memory folder and rule files (see
    /// `crate::memory::rules::Mode`): unset or `false` keeps what is configured by
    /// hand, `true` is `Live`, `"off"` is `Off`.
    pub rules: Option<crate::memory::rules::Mode>,
    /// Idea capture and its surfaces (`memory.ideas`; see `crate::ideas`).
    pub ideas: Option<crate::ideas::IdeaSettings>,
    /// The memory index as a tree (see `crate::memory::tree`); `None` keeps
    /// the index as it is.
    pub tree: Option<crate::memory::tree::TreeSpec>,
}

/// Parses `memory.tree`: every key optional, defaults from
/// [`crate::memory::tree::TreeSpec::new`].
fn parse_tree(tv: &Value, exports: &[ExportCfg], per_project: bool) -> Result<crate::memory::tree::TreeSpec> {
    use crate::memory::tree::{BranchSpec, TreeSpec};
    let f = Fields::new("memory.tree", tv, &["export", "hub_dir", "hub_max", "hub_target", "hub_min", "line_max", "pin_body_chars", "line_format", "name_stop", "keyword_weight", "pins", "branches"])?;
    // A configuration with projects keeps a top-level tree as every
    // project's default: each project points it at its own memory export
    // (see `crate::project::resolve`), so no export is checked here.
    let export = match f.string("export")? {
        Some(e) => e,
        None if per_project => String::new(),
        None => exports.iter().find(|e| e.shape == "memory").map(|e| e.name.clone()).ok_or_else(|| f.bad("export", "a memory export (none is configured)"))?,
    };
    if !per_project && !exports.iter().any(|e| e.name == export && e.shape == "memory") {
        return Err(f.bad("export", "the name of a memory export"));
    }
    if export == crate::project::USER_EXPORT {
        return Err(f.bad("export", "a project's memory export: the user layer has no tree"));
    }
    let mut t = TreeSpec::new(&export);
    if let Some(v) = f.string("hub_dir")? {
        t.hub_dir = v;
    }
    t.hub_max = f.uint("hub_max")?.unwrap_or(t.hub_max);
    t.hub_target = f.uint("hub_target")?.unwrap_or(t.hub_target);
    t.hub_min = f.uint("hub_min")?.unwrap_or(t.hub_min);
    t.line_max = f.uint("line_max")?.unwrap_or(t.line_max);
    t.pin_body_chars = f.uint("pin_body_chars")?.unwrap_or(t.pin_body_chars);
    if let Some(v) = f.get("keyword_weight") {
        let x = v.as_f64().filter(|x| (0.0..=10.0).contains(x)).ok_or_else(|| f.bad("keyword_weight", "a number from 0 to 10"))?;
        t.keyword_weight = (x * 1000.0).round() as u32;
    }
    t.pins = f.strings("pins")?.unwrap_or_default();
    t.name_stop.extend(f.strings("name_stop")?.unwrap_or_default().into_iter().map(|w| w.to_lowercase()));
    if let Some(v) = f.string("line_format")? {
        t.format = crate::memory::tree::LineFormat::parse(&v)?;
    }
    if f.get("branches").is_some() {
        t.branches.clear();
        for (i, bv) in f.list("branches")?.iter().enumerate() {
            let b = Fields::new(&format!("memory.tree.branches[{i}]"), bv, &["name", "title", "hook", "words", "types", "repo"])?;
            let name = b.req_string("name")?;
            t.branches.push(BranchSpec {
                repo: b.string("repo")?,
                title: b.string("title")?.unwrap_or_else(|| name.clone()),
                hook: b.string("hook")?.unwrap_or_default(),
                words: b.strings("words")?.unwrap_or_default().into_iter().map(|w| w.to_lowercase()).collect(),
                types: b.strings("types")?.unwrap_or_default(),
                name,
            });
        }
    }
    t.validate()?;
    Ok(t)
}

/// The recall hook's settings.
#[derive(Debug, Clone, Default)]
pub struct RecallSpec {
    /// Tokens a prompt's recall may inject (default 600).
    pub budget_tokens: Option<usize>,
    /// Tokens a lane recall may take (default 2000).
    pub lane_budget_tokens: Option<usize>,
    /// The least FTS5 score (negated bm25) a record needs.
    pub fts_floor: Option<f64>,
    /// The least number of distinct query words a record must contain.
    pub min_terms: Option<usize>,
    /// The cosine a lexical match also needs (with a model).
    pub cos_floor: Option<f64>,
    /// The cosine at which a record passes on meaning alone (with a model).
    pub cos_alone: Option<f64>,
    /// Tokens of the prompt the gate embeds (with a model).
    pub query_tokens: Option<usize>,
    /// The bm25 floor of a lexical match when a model is loaded.
    pub hybrid_fts_floor: Option<f64>,
    /// The tokens one session's recall injections may use in all (0: no cap).
    pub session_budget_tokens: Option<usize>,
    /// The most pointers one main-session prompt gets (0: no cap).
    pub prompt_pointers: Option<usize>,
    /// The cosine below which a hook injects nothing (tuned on hit data).
    pub inject_floor: Option<f64>,
    /// Whether `recall {query}` pointers carry their source anchor.
    pub pointer_anchors: Option<bool>,
    /// Context selection of what the hooks inject (`recall.select`).
    pub select: Option<SelectSpec>,
    /// What a subagent is given at its start: `"recall"` (default),
    /// `"binding"` or `"off"`.
    pub subagent_context: Option<crate::memory::settings::SubagentContext>,
    /// Whether the Binding's handoff line names the handoffs it replaces
    /// (default true; false gives the Binding as it was before).
    pub richer_binding: Option<bool>,
    /// The bytes a main-session prompt's one lane view may take (0: no cap).
    pub main_lane_bytes: Option<usize>,
}

/// Context selection (`recall.select`, see [`crate::memory::select`]).
#[derive(Debug, Clone, Default)]
pub struct SelectSpec {
    /// Collapse and trim are on (default true).
    pub enabled: Option<bool>,
    /// The cosine at which two records may collapse (default 0.82).
    pub dup_cos: Option<f64>,
    /// The share of a record's words the one sent before it must hold (default 0.90).
    pub dup_overlap: Option<f64>,
    /// The longest excerpt of a trimmed pointer, in characters (default 90).
    pub trim_chars: Option<usize>,
    /// The longest excerpt of an older lane entry in a lane brief (default 180; 0: whole).
    pub lane_chars: Option<usize>,
}

/// The hooks' settings.
#[derive(Debug, Clone, Default)]
pub struct HooksSpec {
    /// Every hook event answers within this many milliseconds (default
    /// 3000, at most 10000; see [`crate::hook_budget`]).
    pub budget_ms: Option<u64>,
}

/// The context-cap hook's settings.
#[derive(Debug, Clone, Default)]
pub struct CapSpec {
    /// Warn at this many context tokens (default 285000 scaled to the window; every agent kind without its own handoff point).
    pub warn_tokens: Option<usize>,
    /// Block every tool but `handoff` at this many (default 450000 scaled to the window; every agent kind without its own limit).
    pub block_tokens: Option<usize>,
    /// Warn again after this many more tokens (default 25000).
    pub warn_every: Option<usize>,
    /// Apply to the main session too (default true; false: subagents only). The
    /// main session is only ever told to ask the user for /compact (or
    /// /clear), never blocked.
    pub main_session: Option<bool>,
    /// The main session's compact point (default `warn_tokens`).
    pub main_warn_tokens: Option<usize>,
}

/// The compaction settings (`docs/design/compaction.md`).
#[derive(Debug, Clone, Default)]
pub struct CompactSpec {
    /// The compaction features: the PreCompact checkpoint, the
    /// SessionStart(compact) card and ref report, `atlas settings
    /// compact-md` and `defer` (default true; false turns them off).
    pub enabled: Option<bool>,
    /// Block a proactive automatic compaction while a tool chain is running,
    /// up to a hard ceiling (default false).
    pub defer: Option<bool>,
    /// The context window `defer` measures against (default 0: inferred).
    pub window: Option<usize>,
    /// The checkpoint card's budget in tokens (default 400).
    pub card_tokens: Option<usize>,
    /// Ask the main session for its checkpoint entry before Claude Code's
    /// predicted automatic compaction, and defer that compaction once for it
    /// (default true).
    pub checkpoint_prompt: Option<bool>,
    /// How far before the predicted point the checkpoint is asked for, in
    /// tokens (default 40000).
    pub checkpoint_margin: Option<usize>,
    /// The context right after a compaction past which a clear is
    /// recommended instead of another compaction (default 80000; 0: never).
    pub clear_floor: Option<usize>,
    /// Model id to context window in tokens, over the built-in table
    /// ([`crate::autocompact::model_window`]).
    pub model_windows: Option<std::collections::BTreeMap<String, u64>>,
}

/// The configuration `atlas --setup` writes, and the one used when no
/// configuration file exists yet (`config/atlas.template.json`).
pub const TEMPLATE: &str = include_str!("../config/atlas.template.json");

/// Encoder threads when `semantic.threads` is absent.
pub const DEFAULT_EMBED_THREADS: usize = 8;

/// The whole configuration.
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// The database file; `--db` overrides it.
    pub db: Option<PathBuf>,
    /// The writable vaults.
    pub vaults: Vec<VaultSpec>,
    /// The read-only sources.
    pub sources: Vec<SourceSpec>,
    /// Identifier patterns, in priority order.
    pub ids: Vec<PatternSpec>,
    /// Record wikilinks and file stems as `note` identifiers (default true).
    pub wikilinks: Option<bool>,
    /// Frontmatter keys naming a vault note's identifier (default `["id"]`).
    pub vault_id_keys: Option<Vec<String>>,
    /// The most stale files a query re-indexes on the spot before answering
    /// (default 64); past it the answer is marked incomplete instead.
    pub refresh_limit: Option<usize>,
    /// Watch the roots for changes (default true; see [`crate::watch`]).
    pub watch: Option<bool>,
    /// Seconds between safety-net walks of a watched root (default 30).
    pub rescan_interval_s: Option<usize>,
    /// Bytes per token for the token ledger (default 4.0; see
    /// [`crate::tokens`]). Recalibrated by a script, never by judgement.
    pub bytes_per_token: Option<f64>,
    /// The code index, when configured.
    pub code: Option<CodeSpec>,
    /// Semantic search settings.
    pub semantic: Option<SemanticSpec>,
    /// The memory store.
    pub memory: Option<MemorySpec>,
    /// The recall hook.
    pub recall: Option<RecallSpec>,
    /// The context-cap hook.
    pub cap: Option<CapSpec>,
    /// The hooks' time budget (`hooks.budget_ms`).
    pub hooks: Option<HooksSpec>,
    /// Compaction: the checkpoint card and `compact.defer`.
    pub compact: Option<CompactSpec>,
    /// Orchestrator mode: agent caps and per-kind context limits (see
    /// [`crate::orchestrate`]).
    pub orchestrate: Option<crate::orchestrate::OrchestrateSpec>,
    /// The model files downloaded at setup.
    pub models: Option<ModelsSpec>,
    /// The release check at session start.
    pub update: Option<UpdateSpec>,
    /// The self-calibration (`calibrate`).
    pub calibrate: Option<CalibrateSpec>,
    /// Worktree gc (`worktrees`).
    pub worktrees: Option<crate::worktree_gc::WorktreesSpec>,
    /// The server profiles (`profiles.by_client`).
    pub profiles: Option<ProfilesSpec>,
    /// The pull profile's footer (`pull`).
    pub pull: Option<PullSpec>,
    /// The `lean` section, passed through unparsed: each package reads its
    /// own subsection (`handles`, `digests`, `routing`; `setup`, `startup`).
    pub lean: Option<Value>,
    /// The `backlog` section, passed through unparsed: `atlas backlog`
    /// reads its weights and cue lists (see [`crate::backlog::Settings`]).
    pub backlog: Option<Value>,
    /// The `pr_events` section, passed through unparsed: `atlas pr-events
    /// serve` reads its port and lane (see [`crate::pr_listen::Settings`]).
    pub pr_events: Option<Value>,
    /// The `project_tracking` section (`project_tracking.atlassian`), checked at load and
    /// kept as written: it names environment variables, never a credential
    /// (see [`crate::trackers::Settings`]).
    pub trackers: Option<Value>,
    /// The projects, the user-level layer and the checkout map (see
    /// [`crate::project`]). Empty in a configuration without `projects`:
    /// the whole file is then one implicit project, as before projects.
    pub user: crate::project::UserLayer,
}

/// The keys of the configuration file's top level that are not about
/// projects.
pub const TOP_KEYS: &[&str] =
    &["db", "vaults", "sources", "ids", "wikilinks", "vault_id_keys", "refresh_limit", "watch", "rescan_interval_s", "bytes_per_token", "code", "semantic", "memory", "recall", "cap", "hooks", "compact", "orchestrate", "models", "update", "lean", "calibrate", "backlog", "pr_events", "project_tracking", "worktrees", "profiles", "pull"];

pub(crate) fn absolute(base: &Path, p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

/// A JSON object whose keys are checked against a fixed list.
pub(crate) struct Fields<'a> {
    at: String,
    map: &'a Map,
}

impl<'a> Fields<'a> {
    pub(crate) fn new(at: &str, v: &'a Value, known: &[&str]) -> Result<Fields<'a>> {
        let map = v.as_object().ok_or_else(|| Error::InvalidArgument(format!("{at} must be an object")))?;
        if let Some(k) = map.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(Error::InvalidArgument(format!("{at}: unknown field {k:?}; known fields are {}", known.join(", "))));
        }
        Ok(Fields { at: at.to_string(), map })
    }
    pub(crate) fn get(&self, k: &str) -> Option<&'a Value> {
        self.map.get(k).filter(|v| !v.is_null())
    }
    pub(crate) fn bad(&self, k: &str, what: &str) -> Error {
        Error::InvalidArgument(format!("{}.{k} must be {what}", self.at))
    }
    pub(crate) fn string(&self, k: &str) -> Result<Option<String>> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(self.bad(k, "a string")),
        }
    }
    pub(crate) fn req_string(&self, k: &str) -> Result<String> {
        self.string(k)?.ok_or_else(|| Error::InvalidArgument(format!("{}.{k} is required", self.at)))
    }
    /// A required vault, source or identifier pattern name, checked here so
    /// the error names the file it is in (the index checks it again).
    pub(crate) fn short_name(&self, k: &str) -> Result<String> {
        let n = self.req_string(k)?;
        if n.is_empty() || n.len() > crate::project::MAX_SHORT_NAME || !n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err(self.bad(k, &format!("1 to {} characters of A-Z a-z 0-9 _ - (it is {n:?})", crate::project::MAX_SHORT_NAME)));
        }
        Ok(n)
    }
    pub(crate) fn boolean(&self, k: &str) -> Result<Option<bool>> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(self.bad(k, "true or false")),
        }
    }
    pub(crate) fn uint(&self, k: &str) -> Result<Option<usize>> {
        match self.get(k) {
            None => Ok(None),
            Some(v) => v.as_u64().map(|n| Some(n as usize)).ok_or_else(|| self.bad(k, "a non-negative integer")),
        }
    }
    pub(crate) fn strings(&self, k: &str) -> Result<Option<Vec<String>>> {
        match self.get(k) {
            None => Ok(None),
            Some(Value::Array(a)) => a
                .iter()
                .map(|x| x.as_str().map(str::to_string).ok_or_else(|| self.bad(k, "a list of strings")))
                .collect::<Result<Vec<_>>>()
                .map(Some),
            Some(_) => Err(self.bad(k, "a list of strings")),
        }
    }
    pub(crate) fn list(&self, k: &str) -> Result<&'a [Value]> {
        match self.get(k) {
            None => Ok(&[]),
            Some(Value::Array(a)) => Ok(a),
            Some(_) => Err(self.bad(k, "a list")),
        }
    }
}

/// Reads `orchestrate.judge.classifier` (see [`crate::taskjudge::ClassifierSettings`]).
fn parse_classifier(v: &Value) -> Result<crate::taskjudge::ClassifierSettings> {
    use crate::taskjudge::{parse_pick, ClassifierSettings, Override, ScoreSource, SCORES};
    const PICK: &str = "a \"model/effort\" string (haiku, sonnet, opus or fable; low, medium, high, xhigh or max)";
    let f = Fields::new("orchestrate.judge.classifier", v, &["enabled", "weights", "weights_sha256", "source", "map", "overrides"])?;
    let mut c = ClassifierSettings {
        enabled: f.boolean("enabled")?.unwrap_or(false),
        weights: f.string("weights")?.map(PathBuf::from),
        weights_sha256: f.string("weights_sha256")?,
        ..ClassifierSettings::default()
    };
    c.source = match f.string("source")?.as_deref() {
        None | Some("kind") => ScoreSource::Kind,
        Some("head") => ScoreSource::Head,
        Some(_) => return Err(f.bad("source", "\"head\" or \"kind\"")),
    };
    if let Some(mv) = f.get("map") {
        let keys: Vec<String> = (0..SCORES).map(|s| s.to_string()).collect();
        let known: Vec<&str> = keys.iter().map(String::as_str).collect();
        let m = Fields::new("orchestrate.judge.classifier.map", mv, &known)?;
        for (s, k) in keys.iter().enumerate() {
            if let Some(p) = m.string(k)? {
                c.map.base[s] = parse_pick(&p).ok_or_else(|| m.bad(k, PICK))?;
            }
        }
    }
    if let Some(ov) = f.get("overrides") {
        let g = Fields::new("orchestrate.judge.classifier.overrides", ov, &["research", "builder"])?;
        let one = |h: Fields<'_>| -> Result<Override> {
            let pick = h.string("pick")?.ok_or_else(|| h.bad("pick", PICK))?;
            Ok(Override {
                enabled: h.boolean("enabled")?.unwrap_or(false),
                max_score: h.uint("max_score")?.ok_or_else(|| h.bad("max_score", "a score 0 to 5"))?.min(SCORES - 1),
                pick: parse_pick(&pick).ok_or_else(|| h.bad("pick", PICK))?,
            })
        };
        if g.map.contains_key("research") {
            c.map.research = match g.get("research") {
                None => None,
                Some(x) => {
                    let h = Fields::new("orchestrate.judge.classifier.overrides.research", x, &["enabled", "max_score", "pick"])?;
                    Some(one(h)?)
                }
            };
        }
        if g.map.contains_key("builder") {
            c.map.builder = match g.get("builder") {
                None => None,
                Some(x) => {
                    let h = Fields::new("orchestrate.judge.classifier.overrides.builder", x, &["enabled", "max_score", "pick"])?;
                    Some(one(h)?)
                }
            };
        }
    }
    Ok(c)
}

/// Reads the `orchestrate` section; an unknown kind, mode or choice is an
/// error, so the hook never meets one.
fn parse_orchestrate(v: &Value, base: &Path) -> Result<crate::orchestrate::OrchestrateSpec> {
    use crate::orchestrate::{Fresh, Kind, KindSpec, Mode, OrchestrateSpec};
    fn named<T>(f: &Fields<'_>, k: &str, parse: fn(&str) -> Option<T>, what: &str) -> Result<Option<T>> {
        match f.string(k)? {
            None => Ok(None),
            Some(s) => parse(&s).map(Some).ok_or_else(|| f.bad(k, what)),
        }
    }
    const KINDS: &str = "builder, reviewer, research, brief-writer or none";
    const MODES: &str = "enforced, advisory or off";
    const FRESH: &str = "auto or ask";
    let f = Fields::new("orchestrate", v, &["enabled", "window", "stale_minutes", "disk_full_minutes", "default_kind", "mode", "guided", "fresh", "types", "kinds", "resources", "aging_minutes", "bare_gpu_words", "reviews", "judge", "worktree_roots", "runq_root"])?;
    let mut o = OrchestrateSpec {
        enabled: f.boolean("enabled")?,
        guided: f.boolean("guided")?,
        window: f.uint("window")?,
        stale_minutes: f.uint("stale_minutes")?,
        disk_full_minutes: f.uint("disk_full_minutes")?,
        default_kind: named(&f, "default_kind", Kind::parse, KINDS)?,
        mode: named(&f, "mode", Mode::parse, MODES)?,
        fresh: named(&f, "fresh", Fresh::parse, FRESH)?,
        aging_minutes: f.uint("aging_minutes")?,
        bare_gpu_words: f.boolean("bare_gpu_words")?,
        worktree_roots: f.strings("worktree_roots")?.unwrap_or_default().iter().map(|p| absolute(base, Path::new(p))).collect(),
        runq_root: f.string("runq_root")?.filter(|p| !p.is_empty()).map(|p| absolute(base, Path::new(&p))),
        ..OrchestrateSpec::default()
    };
    if let Some(rv) = f.get("resources") {
        let m = rv.as_object().ok_or_else(|| f.bad("resources", "an object from resource name to capacity"))?;
        for (n, c) in m.iter() {
            let c = c.as_u64().ok_or_else(|| Error::InvalidArgument(format!("orchestrate.resources.{n} must be a whole number (0: never serialize)")))?;
            o.resources.push((n.to_ascii_lowercase(), c as usize));
        }
    }
    if let Some(jv) = f.get("judge") {
        let g = Fields::new("orchestrate.judge", jv, &["enabled", "cells", "classifier", "mode", "log", "require_brief", "require_header", "speculative", "explore_every", "explore_every_by_score"])?;
        o.judge_enabled = g.boolean("enabled")?;
        o.judge_cells = g.string("cells")?.map(PathBuf::from);
        o.judge_mode = named(&g, "mode", crate::taskjudge::JudgeMode::parse, "off, advisory or enforced")?;
        o.judge_log = g.string("log")?.map(PathBuf::from);
        o.judge_require_brief = g.boolean("require_brief")?;
        o.judge_require_header = g.boolean("require_header")?;
        o.judge_explore_every = match g.uint("explore_every")? {
            Some(n) if n < 2 => return Err(g.bad("explore_every", "a whole number of at least 2 (one explore launch every N routed launches)")),
            n => n,
        };
        if let Some(bv) = g.get("explore_every_by_score") {
            let at = "orchestrate.judge.explore_every_by_score";
            let m = bv.as_object().ok_or_else(|| g.bad("explore_every_by_score", "an object from score (0 to 5) to {\"every\", \"launches\"}"))?;
            for (k, v) in m.iter() {
                let score = k
                    .parse::<usize>()
                    .ok()
                    .filter(|s| *s <= 5)
                    .ok_or_else(|| Error::InvalidArgument(format!("{at} key {k:?} must be a demand score, 0 to 5")))?;
                let e = Fields::new(&format!("{at}.{k}"), v, &["every", "launches"])?;
                let every = e.uint("every")?.ok_or_else(|| e.bad("every", "set: a whole number of at least 2"))?;
                let launches = e.uint("launches")?.ok_or_else(|| e.bad("launches", "set: a whole number of at least 1"))?;
                if every < 2 {
                    return Err(e.bad("every", "a whole number of at least 2 (one explore launch every N routed launches at the score)"));
                }
                if launches < 1 {
                    return Err(e.bad("launches", "a whole number of at least 1 (the routed launches at the score the cadence covers)"));
                }
                o.judge_explore_every_by_score.insert(score, crate::taskjudge::ScoreCadence { every, launches });
            }
        }
        if let Some(sv) = g.get("speculative") {
            let h = Fields::new("orchestrate.judge.speculative", sv, &["enabled", "pick"])?;
            let pick = match h.string("pick")? {
                Some(p) => crate::taskjudge::parse_pick(&p)
                    .ok_or_else(|| Error::InvalidArgument(format!("orchestrate.judge.speculative.pick {p:?}: use model/effort")))?,
                None => ("fable".to_string(), "high".to_string()),
            };
            o.judge_speculative = h.boolean("enabled")?.unwrap_or(false).then_some(pick);
        }
        if let Some(cv) = g.get("classifier") {
            o.judge_classifier = parse_classifier(cv)?;
        }
    }
    if let Some(rv) = f.get("reviews") {
        let g = Fields::new("orchestrate.reviews", rv, &["roles", "mode"])?;
        o.review_roles = g.strings("roles")?.unwrap_or_default();
        o.review_mode = named(&g, "mode", Mode::parse, MODES)?;
    }
    if let Some(tv) = f.get("types") {
        let m = tv.as_object().ok_or_else(|| f.bad("types", "an object from agent type to kind"))?;
        for (t, k) in m.iter() {
            let k = k.as_str().and_then(Kind::parse).ok_or_else(|| Error::InvalidArgument(format!("orchestrate.types.{t} must be {KINDS}")))?;
            o.types.push((t.clone(), k));
        }
    }
    if let Some(kv) = f.get("kinds") {
        let kf = Fields::new("orchestrate.kinds", kv, &["builder", "reviewer", "research", "brief-writer"])?;
        for kind in [Kind::Builder, Kind::Reviewer, Kind::Research, Kind::BriefWriter] {
            let Some(x) = kf.get(kind.name()) else { continue };
            // Each label is written out, so the docs test reads every key.
            let g = match kind {
                Kind::Builder => Fields::new("orchestrate.kinds.builder", x, &["max", "window", "limit", "handoff", "handoff_pct", "mode", "fresh", "models"])?,
                Kind::Reviewer => Fields::new("orchestrate.kinds.reviewer", x, &["max", "window", "limit", "handoff", "handoff_pct", "mode", "fresh", "models"])?,
                Kind::BriefWriter => Fields::new(
                    "orchestrate.kinds.brief-writer",
                    x,
                    &["max", "window", "limit", "handoff", "handoff_pct", "mode", "fresh", "models"],
                )?,
                _ => Fields::new("orchestrate.kinds.research", x, &["max", "window", "limit", "handoff", "handoff_pct", "mode", "fresh", "models"])?,
            };
            let pct = g.uint("handoff_pct")?;
            if pct.is_some_and(|p| p == 0 || p > 100) {
                return Err(g.bad("handoff_pct", "1 to 100"));
            }
            let spec = KindSpec {
                models: kind_models(kind, &g)?,
                max: g.uint("max")?,
                window: g.uint("window")?,
                limit: g.uint("limit")?,
                handoff: g.uint("handoff")?,
                handoff_pct: pct,
                mode: named(&g, "mode", Mode::parse, MODES)?,
                fresh: named(&g, "fresh", Fresh::parse, FRESH)?,
            };
            o.kinds.push((kind, spec));
        }
    }
    Ok(o)
}

/// `orchestrate.kinds.<kind>.models` (#403): an object of non-empty model
/// ids or family aliases to `{window, limit, handoff, handoff_pct}`, each
/// entry's handoff at most its limit.
fn kind_models(kind: crate::orchestrate::Kind, g: &Fields) -> Result<Vec<(String, crate::orchestrate::ModelSpec)>> {
    use crate::orchestrate::Kind;
    let Some(v) = g.get("models") else { return Ok(Vec::new()) };
    let map = v.as_object().ok_or_else(|| g.bad("models", "an object of model ids or family aliases to limits"))?;
    let mut out = Vec::new();
    for (m, ev) in map {
        if m.trim().is_empty() {
            return Err(g.bad("models", "an object whose keys are non-empty model ids or family aliases"));
        }
        // Each label is written out, so the docs test reads every key.
        let e = match kind {
            Kind::Builder => Fields::new(&format!("orchestrate.kinds.builder.models[{m:?}]"), ev, &["window", "limit", "handoff", "handoff_pct"])?,
            Kind::Reviewer => Fields::new(&format!("orchestrate.kinds.reviewer.models[{m:?}]"), ev, &["window", "limit", "handoff", "handoff_pct"])?,
            Kind::BriefWriter => Fields::new(&format!("orchestrate.kinds.brief-writer.models[{m:?}]"), ev, &["window", "limit", "handoff", "handoff_pct"])?,
            _ => Fields::new(&format!("orchestrate.kinds.research.models[{m:?}]"), ev, &["window", "limit", "handoff", "handoff_pct"])?,
        };
        let pct = e.uint("handoff_pct")?;
        if pct.is_some_and(|p| p == 0 || p > 100) {
            return Err(e.bad("handoff_pct", "1 to 100"));
        }
        let spec = crate::orchestrate::ModelSpec { window: e.uint("window")?, limit: e.uint("limit")?, handoff: e.uint("handoff")?, handoff_pct: pct };
        if let (Some(h), Some(l)) = (spec.handoff, spec.limit) {
            if h > l {
                return Err(e.bad("handoff", &format!("at most its limit ({l}); it is {h}")));
            }
        }
        out.push((m.clone(), spec));
    }
    Ok(out)
}

/// Reads a code root's `exclude`: globs relative to the root, with `/`
/// separators (none absolute, none with `..`). A leading `./` and a
/// trailing `/` are dropped, so `./tools/gen/` is `tools/gen`.
fn code_excludes(f: &Fields<'_>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in f.strings("exclude")?.unwrap_or_default() {
        let g = raw.strip_prefix("./").unwrap_or(&raw).trim_end_matches('/');
        let bad = g.is_empty()
            || g != g.trim()
            || g.starts_with('/')
            || g.contains(':')
            || g.contains('\\')
            || g.split('/').any(|p| p.is_empty() || p == "..");
        if bad {
            return Err(f.bad("exclude", &format!("a list of globs relative to the root with / separators (not {raw:?})")));
        }
        out.push(g.to_string());
    }
    Ok(out)
}

/// A code root's `cpp` object: `{"trust": "off" | "ask" | "always"}`.
fn cpp_trust(f: &Fields<'_>, at: &str) -> Result<CppTrust> {
    let Some(v) = f.get("cpp") else { return Ok(CppTrust::Off) };
    let c = Fields::new(at, v, &["trust"])?;
    match c.string("trust")?.as_deref() {
        None | Some("off") => Ok(CppTrust::Off),
        Some("ask") => Ok(CppTrust::Ask),
        Some("always") => Ok(CppTrust::Always),
        Some(_) => Err(c.bad("trust", "\"off\", \"ask\" or \"always\"")),
    }
}

/// Reads a code root's `scip`: `true` or absent (the convention), `false`
/// (none), a path (the root folder's file), or an object from unit folder
/// to a path or `false`.
fn prebuilt_spec(f: &Fields<'_>, key: &str, base: &Path) -> Result<crate::code::Prebuilt> {
    use crate::code::Prebuilt;
    let folder = |d: &str| d.replace('\\', "/").trim_start_matches("./").trim_matches('/').to_string();
    match f.get("scip") {
        None | Some(Value::Bool(true)) => Ok(Prebuilt::Convention),
        Some(Value::Bool(false)) => Ok(Prebuilt::Off),
        Some(Value::String(p)) => Ok(Prebuilt::Files(vec![(String::new(), Some(absolute(base, Path::new(p))))])),
        Some(Value::Object(m)) => {
            let mut out = Vec::new();
            for (dir, v) in m.iter() {
                let dir = if dir == "." { String::new() } else { folder(dir) };
                let path = match v {
                    Value::String(p) => Some(absolute(base, Path::new(p))),
                    Value::Bool(false) => None,
                    _ => return Err(Error::InvalidArgument(format!("{key}.{dir} must be a path or false"))),
                };
                out.push((dir, path));
            }
            Ok(Prebuilt::Files(out))
        }
        Some(_) => Err(f.bad("scip", "true, false, a path, or an object from unit folder to a path or false")),
    }
}

/// Reads `code.indexers`: `false` (none run), `true` (the default), or an
/// object from tool name to a path or `false`.
fn indexers_spec(f: &Fields<'_>, base: &Path) -> Result<Option<Option<IndexerPaths>>> {
    let what = "false, true, or an object from indexer name to a path or false";
    match f.get("indexers") {
        None | Some(Value::Bool(true)) => Ok(None),
        Some(Value::Bool(false)) => Ok(Some(None)),
        Some(Value::Object(m)) => {
            // The SCIP indexers, then the language servers.
            let mut known: Vec<&str> = crate::langs::LANGS.iter().filter_map(|l| l.driver.as_ref().map(|d| d.tool)).collect();
            known.extend(crate::langs::LANGS.iter().flat_map(|l| l.lsp.iter().map(|s| s.tool)));
            let mut out = Vec::new();
            for (tool, v) in m.iter() {
                if !known.contains(&tool.as_str()) {
                    return Err(Error::InvalidArgument(format!(
                        "code.indexers: unknown indexer {tool:?}; known indexers are {}",
                        known.join(", ")
                    )));
                }
                let path = match v {
                    Value::String(p) => Some(absolute(base, Path::new(p))),
                    Value::Bool(false) => None,
                    _ => return Err(Error::InvalidArgument(format!("code.indexers.{tool} must be a path or false"))),
                };
                out.push((tool.clone(), path));
            }
            Ok(Some(Some(out)))
        }
        Some(_) => Err(f.bad("indexers", what)),
    }
}

impl Config {
    /// Reads and checks a configuration file.
    ///
    /// # Arguments
    ///
    /// * `path` - the JSON file. Relative paths inside it are resolved
    ///   against its folder.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidArgument`] if the file is missing, over
    /// [`MAX_CONFIG`], not valid JSON, has an unknown field or a value of the
    /// wrong type, or names the same short name twice across vaults and
    /// sources.
    pub fn load(path: &Path) -> Result<Config> {
        let meta = fs::metadata(path).map_err(|e| Error::InvalidArgument(format!("config {}: {e}", path.display())))?;
        if meta.len() > MAX_CONFIG {
            return Err(Error::InvalidArgument(format!("config {} is over {MAX_CONFIG} bytes", path.display())));
        }
        let text = fs::read_to_string(path).map_err(|e| Error::InvalidArgument(format!("config {}: {e}", path.display())))?;
        let base = path.parent().map(Path::to_path_buf).unwrap_or_default();
        Config::parse(&text, &base).map_err(|e| match e {
            Error::InvalidArgument(m) => Error::InvalidArgument(format!("config {}: {m}", path.display())),
            other => other,
        })
    }

    /// Parses configuration text.
    ///
    /// # Arguments
    ///
    /// * `text` - the JSON.
    /// * `base` - the folder relative paths are resolved against.
    ///
    /// # Errors
    ///
    /// As [`Config::load`].
    pub fn parse(text: &str, base: &Path) -> Result<Config> {
        let v: Value = crate::json::parse(text).map_err(|e| Error::InvalidArgument(format!("not valid JSON: {e}")))?;
        let known: Vec<&str> = TOP_KEYS.iter().chain(crate::project::USER_KEYS).copied().collect();
        let mut c = Config::parse_object(&v, base, "config", &known)?;
        crate::project::parse_user_keys(&v, base, &mut c)?;
        Ok(c)
    }

    /// Parses one configuration object: the whole file, or one entry of
    /// `projects` (see [`crate::project`]), whose own keys are in `known` and
    /// are left to the caller.
    ///
    /// # Errors
    ///
    /// As [`Config::load`].
    pub fn parse_object(v: &Value, base: &Path, at: &str, known: &[&str]) -> Result<Config> {
        let top = Fields::new(at, v, known)?;
        // Where a nested key is, for a message: `projects[1].sources[0]`.
        let pre = if at == "config" { String::new() } else { format!("{at}.") };
        let mut c = Config {
            db: top.string("db")?.map(|d| absolute(base, Path::new(&d))),
            wikilinks: top.boolean("wikilinks")?,
            vault_id_keys: top.strings("vault_id_keys")?,
            refresh_limit: top.uint("refresh_limit")?,
            watch: top.boolean("watch")?,
            rescan_interval_s: top.uint("rescan_interval_s")?,
            bytes_per_token: match top.get("bytes_per_token") {
                None => None,
                Some(v) => Some(v.as_f64().filter(|f| *f > 0.0).ok_or_else(|| top.bad("bytes_per_token", "a positive number"))?),
            },
            ..Config::default()
        };
        for (i, x) in top.list("vaults")?.iter().enumerate() {
            let f = Fields::new(&format!("{pre}vaults[{i}]"), x, &["name", "path"])?;
            c.vaults.push(VaultSpec { name: f.short_name("name")?, path: absolute(base, Path::new(&f.req_string("path")?)) });
        }
        for (i, x) in top.list("sources")?.iter().enumerate() {
            let at = format!("{pre}sources[{i}]");
            let f = Fields::new(&at, x, &["name", "root", "include", "exclude", "chunk", "id_keys", "names_kind"])?;
            let mut chunk = ChunkRule::default();
            if let Some(cv) = f.get("chunk") {
                let cf = Fields::new(&format!("{at}.chunk"), cv, &["top_level_items", "max_level"])?;
                chunk.top_level_items = cf.boolean("top_level_items")?.unwrap_or(false);
                chunk.max_level = cf.uint("max_level")?.unwrap_or(6);
                if !(1..=6).contains(&chunk.max_level) {
                    return Err(cf.bad("max_level", "1 to 6"));
                }
            }
            c.sources.push(SourceSpec {
                name: f.short_name("name")?,
                root: absolute(base, Path::new(&f.req_string("root")?)),
                include: f.strings("include")?.ok_or_else(|| Error::InvalidArgument(format!("{at}.include is required")))?,
                exclude: f.strings("exclude")?.unwrap_or_default(),
                chunk,
                id_keys: f.strings("id_keys")?,
                names_kind: f.string("names_kind")?,
            });
        }
        for (i, x) in top.list("ids")?.iter().enumerate() {
            let f = Fields::new(&format!("{pre}ids[{i}]"), x, &["name", "regex", "case_insensitive", "exclude"])?;
            c.ids.push(PatternSpec {
                name: f.short_name("name")?,
                regex: f.req_string("regex")?,
                case_insensitive: f.boolean("case_insensitive")?.unwrap_or(false),
                exclude: f.strings("exclude")?.unwrap_or_default(),
            });
        }
        if let Some(cv) = top.get("code") {
            let f = Fields::new("code", cv, &["roots", "rust_analyzer", "indexers", "timeout_s", "debounce_s", "defer_lock", "dir"])?;
            let mut code = CodeSpec {
                rust_analyzer: f.string("rust_analyzer")?.map(|p| absolute(base, Path::new(&p))),
                indexers: indexers_spec(&f, base)?,
                timeout_s: f.uint("timeout_s")?,
                debounce_s: f.uint("debounce_s")?,
                defer_lock: f.string("defer_lock")?.map(|p| absolute(base, Path::new(&p))),
                dir: f.string("dir")?.map(|p| absolute(base, Path::new(&p))),
                ..CodeSpec::default()
            };
            for (i, x) in f.list("roots")?.iter().enumerate() {
                let r = Fields::new(&format!("{pre}code.roots[{i}]"), x, &["name", "root", "build_scripts", "scip", "exclude", "cpp"])?;
                code.roots.push(CodeRootSpec {
                    name: r.req_string("name")?,
                    root: absolute(base, Path::new(&r.req_string("root")?)),
                    build_scripts: r.boolean("build_scripts")?.unwrap_or(false),
                    scip: prebuilt_spec(&r, &format!("code.roots[{i}].scip"), base)?,
                    cpp: cpp_trust(&r, &format!("code.roots[{i}].cpp"))?,
                    exclude: code_excludes(&r)?,
                });
            }
            c.code = Some(code);
        }
        if let Some(sv) = top.get("semantic") {
            let f = Fields::new("semantic", sv, &["model", "threads", "model_id"])?;
            c.semantic = Some(SemanticSpec {
                model: f.string("model")?.map(|p| absolute(base, Path::new(&p))),
                threads: f.uint("threads")?,
                model_id: f.string("model_id")?,
            });
        }
        if let Some(mv) = top.get("models") {
            let f = Fields::new("models", mv, &["dir", "auto_download", "curl", "files"])?;
            let mut m = ModelsSpec {
                dir: f.string("dir")?.map(|p| absolute(base, Path::new(&p))),
                auto_download: f.boolean("auto_download")?,
                curl: f.string("curl")?.map(PathBuf::from),
                ..ModelsSpec::default()
            };
            for (i, x) in f.list("files")?.iter().enumerate() {
                let e = Fields::new(&format!("models.files[{i}]"), x, &["id", "file", "url", "sha256", "size"])?;
                let file = e.req_string("file")?;
                if file.is_empty() || file.len() > 128 || file.starts_with('.') || file.contains(['/', '\\', ':']) || file.ends_with(".part") {
                    return Err(e.bad("file", "a plain file name (no folder, not starting with a dot, not ending in .part)"));
                }
                let url = e.req_string("url")?;
                if !crate::models::url_allowed(&url) {
                    return Err(e.bad("url", "an https URL (plain http only to 127.0.0.1, localhost or [::1])"));
                }
                let sha256 = e.req_string("sha256")?.to_ascii_lowercase();
                if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(e.bad("sha256", "64 hex characters"));
                }
                let size = match e.get("size") {
                    Some(v) => v.as_u64().filter(|n| *n > 0).ok_or_else(|| e.bad("size", "a positive integer"))?,
                    None => return Err(Error::InvalidArgument(format!("models.files[{i}].size is required"))),
                };
                m.files.push(ModelFileSpec { id: e.req_string("id")?, file, url, sha256, size });
            }
            for (what, by_id) in [("id", true), ("file", false)] {
                let mut v: Vec<&str> = m.files.iter().map(|f| if by_id { f.id.as_str() } else { f.file.as_str() }).collect();
                v.sort_unstable();
                if let Some(w) = v.windows(2).find(|w| w[0] == w[1]) {
                    return Err(Error::InvalidArgument(format!("models.files: the {what} {:?} is used twice", w[0])));
                }
            }
            c.models = Some(m);
        }
        if let Some(uv) = top.get("update") {
            let f = Fields::new("update", uv, &["enabled", "pin", "url", "notify"])?;
            let url = f.string("url")?;
            if let Some(u) = &url {
                if !crate::models::url_allowed(u) {
                    return Err(f.bad("url", "an https URL (plain http only to 127.0.0.1, localhost or [::1])"));
                }
            }
            let pin = f.string("pin")?;
            if let Some(p) = &pin {
                if crate::update::parse_version(p).is_none() {
                    return Err(f.bad("pin", "a version, MAJOR.MINOR.PATCH"));
                }
            }
            c.update = Some(UpdateSpec { enabled: f.boolean("enabled")?, pin, url, notify: f.boolean("notify")? });
        }
        if let Some(wv) = top.get("worktrees") {
            let f = Fields::new("worktrees", wv, &["auto_gc", "dirty", "notify_gb", "target_dirs", "quiet_minutes", "disposable"])?;
            let dirty = match f.string("dirty")? {
                None => None,
                Some(d) => Some(crate::worktree_gc::Dirty::parse(&d).ok_or_else(|| f.bad("dirty", "report, remove_target or commit_delete"))?),
            };
            let mut target_dirs = Vec::new();
            for t in f.strings("target_dirs")?.unwrap_or_default() {
                if !t.contains("{name}") {
                    return Err(f.bad("target_dirs", "folders that each hold {name}, the worktree's folder name"));
                }
                target_dirs.push(absolute(base, Path::new(&t)).to_string_lossy().into_owned());
            }
            c.worktrees = Some(crate::worktree_gc::WorktreesSpec {
                auto_gc: f.boolean("auto_gc")?,
                dirty,
                notify_gb: f.uint("notify_gb")?.map(|n| n as u64),
                target_dirs,
                quiet_minutes: f.uint("quiet_minutes")?.map(|n| n as u64),
                disposable: match f.strings("disposable")? {
                    None => None,
                    Some(globs) => {
                        // Relative globs that name something: never every path.
                        let bad = |g: &String| {
                            let t = g.trim_end_matches('/');
                            t.is_empty()
                                || g.starts_with('/')
                                || g.contains('\\')
                                || g.split('/').any(|s| s == "..")
                                || t.split('/').all(|s| s.chars().all(|c| c == '*' || c == '?'))
                        };
                        let want = "globs relative to a worktree's top, such as \"target/\" or \"**/__pycache__/\"";
                        if globs.iter().any(bad) {
                            return Err(f.bad("disposable", want));
                        }
                        Some(globs)
                    }
                },
            });
        }
        if let Some(pv) = top.get("profiles") {
            let f = Fields::new(&format!("{pre}profiles"), pv, &["by_client"])?;
            let mut by_client = Vec::new();
            if let Some(m) = f.get("by_client") {
                let m = m.as_object().ok_or_else(|| f.bad("by_client", "an object of client name to profile name"))?;
                for (client, p) in m.iter() {
                    let name = p.as_str().ok_or_else(|| f.bad("by_client", "profile names as strings"))?;
                    crate::profile::Profile::parse(name)
                        .map_err(|e| Error::InvalidArgument(format!("{pre}profiles.by_client.{client}: {e}")))?;
                    by_client.push((client.clone(), name.to_string()));
                }
            }
            c.profiles = Some(ProfilesSpec { by_client });
        }
        if let Some(pv) = top.get("pull") {
            let f = Fields::new(&format!("{pre}pull"), pv, &["footer", "footer_session_tokens"])?;
            let footer = match f.string("footer")? {
                None => None,
                Some(m) => Some(crate::profile::FooterMode::parse(&m).map_err(|e| Error::InvalidArgument(format!("{pre}pull.footer: {e}")))?),
            };
            c.pull = Some(PullSpec { footer, footer_session_tokens: f.uint("footer_session_tokens")? });
        }
        if let Some(cv) = top.get("calibrate") {
            let f = Fields::new("calibrate", cv, &["auto", "skip", "handoff"])?;
            let handoff = f.string("handoff")?;
            if let Some(h) = &handoff {
                if crate::regex::Regex::new(h).is_err() {
                    return Err(f.bad("handoff", "a regular expression"));
                }
            }
            c.calibrate = Some(CalibrateSpec { auto: f.boolean("auto")?, skip: f.strings("skip")?, handoff });
        }
        if let Some(mv) = top.get("memory") {
            let f = Fields::new("memory", mv, &["store", "export_dir", "exports", "snapshot_hours", "snapshot_dir", "snapshot_cap_mb", "brief_reference", "tree", "transcripts", "resume_card", "question_stale_days", "ideas", "rules"])?;
            let mut m = MemorySpec {
                store: f.string("store")?.map(|p| absolute(base, Path::new(&p))),
                export_dir: f.string("export_dir")?.map(|p| absolute(base, Path::new(&p))),
                snapshot_hours: f.uint("snapshot_hours")?,
                snapshot_dir: f.string("snapshot_dir")?.map(|p| absolute(base, Path::new(&p))),
                snapshot_cap_mb: f.uint("snapshot_cap_mb")?,
                brief_reference: f.string("brief_reference")?.map(|p| absolute(base, Path::new(&p))),
                transcripts: f.boolean("transcripts")?,
                resume_card: f.boolean("resume_card")?,
                question_stale_days: match f.uint("question_stale_days")? {
                    Some(0) => return Err(f.bad("question_stale_days", "a whole number of days, at least 1")),
                    d => d,
                },
                rules: match f.get("rules") {
                    None => None,
                    Some(Value::Bool(true)) => Some(crate::memory::rules::Mode::Live),
                    Some(Value::Bool(false)) => Some(crate::memory::rules::Mode::Today),
                    Some(Value::String(s)) if s == "off" => Some(crate::memory::rules::Mode::Off),
                    Some(_) => return Err(f.bad("rules", "true, false or \"off\"")),
                },
                ..MemorySpec::default()
            };
            if let Some(iv) = mv.get("ideas") {
                let i = Fields::new("memory.ideas", iv, &["enabled", "weights", "band_below", "band_above", "asks_per_day"])?;
                let d = crate::ideas::IdeaSettings::default();
                let band = |k: &str, or: f32| -> Result<f32> {
                    match iv.get(k) {
                        None => Ok(or),
                        Some(v) => v.as_f64().filter(|x| *x >= 0.0).map(|x| x as f32).ok_or_else(|| i.bad(k, "a number, 0 or more")),
                    }
                };
                m.ideas = Some(crate::ideas::IdeaSettings {
                    enabled: i.boolean("enabled")?.unwrap_or(d.enabled),
                    weights: i.string("weights")?.map(|p| absolute(base, Path::new(&p))),
                    band_below: band("band_below", d.band_below)?,
                    band_above: band("band_above", d.band_above)?,
                    asks_per_day: i.uint("asks_per_day")?.unwrap_or(d.asks_per_day),
                });
            }
            for (i, x) in f.list("exports")?.iter().enumerate() {
                let e = Fields::new(&format!("memory.exports[{i}]"), x, &["name", "shape", "path", "index", "handoffs", "index_cap", "index_topics"])?;
                let shape = e.req_string("shape")?;
                if !["memory", "items", "headings"].contains(&shape.as_str()) {
                    return Err(e.bad("shape", "memory, items or headings"));
                }
                m.exports.push(ExportCfg {
                    name: e.req_string("name")?,
                    shape,
                    path: e.req_string("path")?,
                    index: e.string("index")?,
                    handoffs: e.boolean("handoffs")?.unwrap_or(false),
                    index_cap: e.uint("index_cap")?,
                    index_topics: match e.get("index_topics") {
                        None => None,
                        Some(_) => {
                            let mut ts = Vec::new();
                            for (j, tv) in e.list("index_topics")?.iter().enumerate() {
                                let tf = Fields::new(&format!("memory.exports[{i}].index_topics[{j}]"), tv, &["name", "words"])?;
                                let words = tf.strings("words")?.unwrap_or_default().into_iter().map(|w| w.to_lowercase()).collect();
                                ts.push(TopicCfg { name: tf.req_string("name")?, words });
                            }
                            Some(ts)
                        }
                    },
                });
            }
            let mut en: Vec<&str> = m.exports.iter().map(|e| e.name.as_str()).collect();
            en.sort_unstable();
            if let Some(w) = en.windows(2).find(|w| w[0] == w[1]) {
                return Err(Error::InvalidArgument(format!("the export name {:?} is used twice", w[0])));
            }
            if let Some(tv) = f.get("tree") {
                m.tree = Some(parse_tree(tv, &m.exports, at == "config" && v.get("projects").is_some())?);
            }
            c.memory = Some(m);
        }
        if let Some(rv) = top.get("recall") {
            let f = Fields::new("recall", rv, &["budget_tokens", "lane_budget_tokens", "fts_floor", "min_terms", "cos_floor", "cos_alone", "query_tokens", "hybrid_fts_floor", "inject_floor", "session_budget_tokens", "prompt_pointers", "pointer_anchors", "select", "subagent_context", "richer_binding", "main_lane_bytes"])?;
            let num = |k: &str| -> Result<Option<f64>> {
                match f.get(k) {
                    None => Ok(None),
                    Some(v) => Ok(Some(v.as_f64().ok_or_else(|| f.bad(k, "a number"))?)),
                }
            };
            c.recall = Some(RecallSpec {
                budget_tokens: f.uint("budget_tokens")?,
                lane_budget_tokens: f.uint("lane_budget_tokens")?,
                fts_floor: num("fts_floor")?,
                min_terms: f.uint("min_terms")?,
                cos_floor: num("cos_floor")?,
                cos_alone: num("cos_alone")?,
                query_tokens: f.uint("query_tokens")?,
                hybrid_fts_floor: num("hybrid_fts_floor")?,
                inject_floor: num("inject_floor")?,
                session_budget_tokens: f.uint("session_budget_tokens")?,
                prompt_pointers: f.uint("prompt_pointers")?,
                pointer_anchors: f.boolean("pointer_anchors")?,
                subagent_context: match f.string("subagent_context")? {
                    None => None,
                    Some(v) => Some(crate::memory::settings::SubagentContext::parse(&v).ok_or_else(|| f.bad("subagent_context", "\"recall\", \"binding\" or \"off\""))?),
                },
                richer_binding: f.boolean("richer_binding")?,
                main_lane_bytes: f.uint("main_lane_bytes")?,
                select: match f.get("select") {
                    None => None,
                    Some(sv) => {
                        let g = Fields::new("recall.select", sv, &["enabled", "dup_cos", "dup_overlap", "trim_chars", "lane_chars"])?;
                        let unit = |k: &str| -> Result<Option<f64>> {
                            match g.get(k) {
                                None => Ok(None),
                                Some(v) => Ok(Some(v.as_f64().filter(|x| (0.0..=1.0).contains(x)).ok_or_else(|| g.bad(k, "a number from 0 to 1"))?)),
                            }
                        };
                        Some(SelectSpec { enabled: g.boolean("enabled")?, dup_cos: unit("dup_cos")?, dup_overlap: unit("dup_overlap")?, trim_chars: g.uint("trim_chars")?, lane_chars: g.uint("lane_chars")? })
                    }
                },
            });
        }
        if let Some(cv) = top.get("cap") {
            let f = Fields::new("cap", cv, &["warn_tokens", "block_tokens", "warn_every", "main_session", "main_warn_tokens"])?;
            c.cap = Some(CapSpec {
                warn_tokens: f.uint("warn_tokens")?,
                block_tokens: f.uint("block_tokens")?,
                warn_every: f.uint("warn_every")?,
                main_session: f.boolean("main_session")?,
                main_warn_tokens: f.uint("main_warn_tokens")?,
            });
        }
        if let Some(hv) = top.get("hooks") {
            let f = Fields::new("hooks", hv, &["budget_ms"])?;
            let budget_ms = f.uint("budget_ms")?.map(|n| n as u64);
            // 0 would skip every phase of every hook (review N3 of #329).
            if budget_ms == Some(0) {
                return Err(Error::InvalidArgument("hooks.budget_ms must be at least 1 (milliseconds)".into()));
            }
            c.hooks = Some(HooksSpec { budget_ms });
        }
        if let Some(cv) = top.get("compact") {
            let f = Fields::new("compact", cv, &["enabled", "defer", "window", "card_tokens", "checkpoint_prompt", "checkpoint_margin", "clear_floor", "model_windows"])?;
            let model_windows = match f.get("model_windows") {
                None => None,
                Some(v) => Some(
                    v.as_object()
                        .and_then(|m| {
                            m.iter()
                                .map(|(k, n)| {
                                    let n = n.as_u64().filter(|n| *n > crate::autocompact::OUTPUT_RESERVE)?;
                                    (!k.trim().is_empty()).then(|| (k.clone(), n))
                                })
                                .collect::<Option<_>>()
                        })
                        .ok_or_else(|| {
                            f.bad("model_windows", &format!("an object of non-empty model ids to token counts above {}", crate::autocompact::OUTPUT_RESERVE))
                        })?,
                ),
            };
            c.compact = Some(CompactSpec {
                model_windows,
                enabled: f.boolean("enabled")?,
                defer: f.boolean("defer")?,
                window: f.uint("window")?,
                card_tokens: f.uint("card_tokens")?,
                checkpoint_prompt: f.boolean("checkpoint_prompt")?,
                checkpoint_margin: f.uint("checkpoint_margin")?,
                clear_floor: f.uint("clear_floor")?,
            });
        }
        if let Some(ov) = top.get("orchestrate") {
            c.orchestrate = Some(parse_orchestrate(ov, base)?);
        }
        if let Some(lv) = top.get("lean") {
            if lv.as_object().is_none() {
                return Err(top.bad("lean", "an object"));
            }
            c.lean = Some(lv.clone());
        }
        if let Some(bv) = top.get("backlog") {
            crate::backlog::Settings::from_config(Some(bv)).map_err(Error::InvalidArgument)?;
            c.backlog = Some(bv.clone());
        }
        if let Some(pv) = top.get("pr_events") {
            crate::pr_listen::Settings::from_config(Some(pv)).map_err(Error::InvalidArgument)?;
            c.pr_events = Some(pv.clone());
        }
        if let Some(tv) = top.get("project_tracking") {
            crate::trackers::Settings::from_config(Some(tv)).map_err(Error::InvalidArgument)?;
            c.trackers = Some(tv.clone());
        }
        let mut names: Vec<&str> = c
            .vaults
            .iter()
            .map(|v| v.name.as_str())
            .chain(c.sources.iter().map(|s| s.name.as_str()))
            .chain(c.code.iter().flat_map(|k| k.roots.iter().map(|r| r.name.as_str())))
            .collect();
        names.sort_unstable();
        if let Some(w) = names.windows(2).find(|w| w[0] == w[1]) {
            return Err(Error::InvalidArgument(format!("the name {:?} is used twice across vaults and sources", w[0])));
        }
        Ok(c)
    }

    /// Fails when a name is used twice across vaults, sources and code
    /// roots (checked again on a project's merged configuration).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidArgument`] naming the name.
    pub fn check_names(&self) -> Result<()> {
        let mut names: Vec<&str> = self
            .vaults
            .iter()
            .map(|v| v.name.as_str())
            .chain(self.sources.iter().map(|s| s.name.as_str()))
            .chain(self.code.iter().flat_map(|k| k.roots.iter().map(|r| r.name.as_str())))
            .collect();
        names.sort_unstable();
        match names.windows(2).find(|w| w[0] == w[1]) {
            Some(w) => Err(Error::InvalidArgument(format!("the name {:?} is used twice across vaults and sources", w[0]))),
            None => Ok(()),
        }
    }

    /// The refresh limit, defaulted.
    pub fn refresh_limit(&self) -> usize {
        self.refresh_limit.unwrap_or(DEFAULT_REFRESH_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_resolves_relative_paths() {
        let c = Config::parse(
            r#"{"db": "s/a.sqlite", "vaults": [{"name": "n", "path": "V"}],
                "sources": [{"name": "d", "root": "/abs", "include": ["*.md"], "chunk": {"top_level_items": true}}],
                "ids": [{"name": "t", "regex": "T-[0-9]+"}]}"#,
            Path::new("base"),
        )
        .unwrap();
        assert_eq!(c.db.unwrap(), Path::new("base").join("s/a.sqlite"));
        assert_eq!(c.vaults[0].path, Path::new("base").join("V"));
        assert!(c.sources[0].chunk.top_level_items);
        assert_eq!(c.ids[0].regex, "T-[0-9]+");
        let c = Config::parse(r#"{"code": {"roots": [{"name": "app", "root": "src"}], "timeout_s": 60}, "semantic": {"model": "m.atm"}}"#, Path::new("b")).unwrap();
        let code = c.code.unwrap();
        assert_eq!(code.roots[0].root, Path::new("b").join("src"));
        assert_eq!(code.timeout_s, Some(60));
        assert_eq!(c.semantic.unwrap().model.unwrap(), Path::new("b").join("m.atm"));
        let c = Config::parse(
            r#"{"models": {"dir": "m", "files": [{"id": "embed", "file": "e.atm", "url": "https://example.com/e.atm", "sha256": "00000000000000000000000000000000000000000000000000000000000000AA", "size": 7}]}}"#,
            Path::new("b"),
        )
        .unwrap();
        let m = c.models.unwrap();
        assert_eq!(m.dir.unwrap(), Path::new("b").join("m"));
        assert_eq!(m.files[0].sha256, "00000000000000000000000000000000000000000000000000000000000000aa");
        assert_eq!(m.files[0].size, 7);
    }

    #[test]
    fn parses_context_selection() {
        let c = Config::parse(r#"{"recall": {"select": {"enabled": false, "dup_cos": 0.9, "dup_overlap": 0.95, "trim_chars": 70, "lane_chars": 0}}}"#, Path::new("b")).unwrap();
        let s = c.recall.clone().unwrap().select.unwrap();
        assert_eq!((s.enabled, s.dup_cos, s.dup_overlap, s.trim_chars, s.lane_chars), (Some(false), Some(0.9), Some(0.95), Some(70), Some(0)));
        let r = crate::memory::settings::Settings::from_config(Some(&c), Path::new("b/i.sqlite")).unwrap().recall.select;
        assert_eq!((r.enabled, r.trim_chars, r.lane_chars), (false, 70, 0));
        let d = crate::memory::settings::Settings::from_config(None, Path::new("b/i.sqlite")).unwrap().recall.select;
        assert_eq!(d, crate::memory::select::Select::default());
        assert!(d.enabled, "on by default");
    }

    #[test]
    fn parses_the_orchestrate_section() {
        use crate::orchestrate::{Fresh, Kind, Mode};
        let c = Config::parse(r#"{"orchestrate": {"enabled": true, "window": 200000, "mode": "advisory", "types": {"critic": "reviewer"}, "kinds": {"builder": {"max": 3, "handoff_pct": 60, "fresh": "ask"}}}}"#, Path::new(".")).unwrap();
        let o = c.orchestrate.unwrap();
        assert_eq!((o.enabled, o.window, o.mode), (Some(true), Some(200_000), Some(Mode::Advisory)));
        assert_eq!(o.types, vec![("critic".to_string(), Kind::Reviewer)]);
        assert_eq!(o.kinds[0].0, Kind::Builder);
        assert_eq!((o.kinds[0].1.max, o.kinds[0].1.handoff_pct, o.kinds[0].1.fresh), (Some(3), Some(60), Some(Fresh::Ask)));
    }

    #[test]
    fn a_brief_writer_cap_is_its_own_kind() {
        use crate::orchestrate::{Kind, Mode};
        let c = Config::parse(r#"{"orchestrate": {"default_kind": "brief-writer", "types": {"scribe": "brief writer"}, "kinds": {"brief-writer": {"max": 0, "mode": "off"}, "research": {"max": 4}}}}"#, Path::new(".")).unwrap();
        let o = c.orchestrate.unwrap();
        assert_eq!(o.default_kind, Some(Kind::BriefWriter));
        assert_eq!(o.types, vec![("scribe".to_string(), Kind::BriefWriter)]);
        let of = |k: Kind| o.kinds.iter().find(|(x, _)| *x == k).map(|(_, s)| s.clone()).unwrap();
        assert_eq!((of(Kind::BriefWriter).max, of(Kind::BriefWriter).mode), (Some(0), Some(Mode::Off)));
        assert_eq!(of(Kind::Research).max, Some(4));
        assert!(Config::parse(r#"{"orchestrate": {"kinds": {"brief-writer": {"cap": 1}}}}"#, Path::new(".")).is_err());
    }

    /// ORCHESTRATE-0002: guided nudges are on by default; nothing that
    /// denies (the caps, the brief rule, the judge, the review gate) is, and
    /// `orchestrate.mode` (the context-limit mode) keeps its default.
    #[test]
    fn guided_default_is_on_and_denies_off() {
        use crate::orchestrate::{resolve, Mode};
        let read = |text: &str| {
            let c = Config::parse(text, Path::new("b")).unwrap();
            resolve(c.orchestrate.as_ref(), None, None, |_| None)
        };
        for text in [TEMPLATE, "{}", r#"{"orchestrate": {"window": 200000}}"#] {
            let s = read(text);
            assert!(s.guided, "guided by default: {text}");
            assert!(!s.enabled, "caps off: {text}");
            assert!(!s.judge.brief_required(), "brief rule off: {text}");
            assert_eq!(s.judge.mode, crate::taskjudge::JudgeMode::Off, "{text}");
            assert!(!s.reviews.on(), "review gate off: {text}");
            assert_eq!(s.builder.mode, Mode::Enforced, "context-limit mode unchanged: {text}");
        }
        // As `--setup` writes it: guided is not named, so it stays on.
        let s = read(r#"{"orchestrate": {"enabled": true, "mode": "enforced"}}"#);
        assert!(s.guided && s.enabled && s.builder.mode == Mode::Enforced);
        // `false` turns it off; anything but a boolean is refused.
        let c = Config::parse(r#"{"orchestrate": {"guided": false}}"#, Path::new("b")).unwrap();
        assert_eq!(c.orchestrate.as_ref().and_then(|o| o.guided), Some(false));
        assert!(!read(r#"{"orchestrate": {"guided": false}}"#).guided);
        assert!(read(r#"{"orchestrate": {"guided": true}}"#).guided);
        let e = Config::parse(r#"{"orchestrate": {"guided": "yes"}}"#, Path::new("b")).unwrap_err().to_string();
        assert!(e.contains("orchestrate.guided must be true or false"), "{e}");
    }

    #[test]
    fn the_shipped_template_parses() {
        let c = Config::parse(TEMPLATE, Path::new("b")).unwrap();
        let m = c.models.expect("the template lists the models");
        assert!(m.files.iter().any(|f| f.id == DEFAULT_MODEL_ID), "the template names the default model id");
    }

    #[test]
    fn rejects_unknown_fields_bad_types_and_duplicate_names() {
        let base = Path::new(".");
        for bad in [
            r#"{"vault": []}"#,
            r#"{"sources": [{"name": "a", "root": "r", "include": ["*.md"], "chunks": {}}]}"#,
            r#"{"ids": [{"name": "a"}]}"#,
            r#"{"wikilinks": "yes"}"#,
            r#"{"vaults": [{"name": "a", "path": "x"}], "sources": [{"name": "a", "root": "r", "include": ["*.md"]}]}"#,
            r#"{"sources": [{"name": "a", "root": "r", "include": ["*.md"], "chunk": {"max_level": 9}}]}"#,
            "not json",
            r#"{"code": {"roots": [{"name": "a", "path": "x"}]}}"#,
            r#"{"code": {"roots": [{"name": "a", "root": "x"}]}, "vaults": [{"name": "a", "path": "y"}]}"#,
            r#"{"semantic": {"model": 3}}"#,
            r#"{"models": {"files": [{"id": "e", "file": "m.atm", "url": "http://example.com/m", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "size": 3}]}}"#,
            r#"{"models": {"files": [{"id": "e", "file": "../m.atm", "url": "https://example.com/m", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "size": 3}]}}"#,
            r#"{"models": {"files": [{"id": "e", "file": "m.atm", "url": "https://example.com/m", "sha256": "abc", "size": 3}]}}"#,
            r#"{"models": {"files": [{"id": "e", "file": "m.atm", "url": "https://example.com/m", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa"}]}}"#,
            r#"{"models": {"files": [{"id": "e", "file": "m.atm", "url": "https://x.org/a", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "size": 3}, {"id": "e", "file": "n.atm", "url": "https://x.org/b", "sha256": "00000000000000000000000000000000000000000000000000000000000000aa", "size": 3}]}}"#,
            r#"{"recall": {"select": {"dup_cos": 1.5}}}"#,
            r#"{"recall": {"select": {"trim": 90}}}"#,
            r#"{"recall": {"select": true}}"#,
            r#"{"orchestrate": {"kinds": {"wizard": {"max": 1}}}}"#,
            r#"{"orchestrate": {"kinds": {"builder": {"mode": "strict"}}}}"#,
            r#"{"orchestrate": {"kinds": {"builder": {"handoff_pct": 120}}}}"#,
            r#"{"orchestrate": {"types": {"Explore": "scout"}}}"#,
            r#"{"orchestrate": {"default_kind": "boss"}}"#,
            r#"{"orchestrate": {"fresh": "maybe"}}"#,
            r#"{"orchestrate": {"cap": 2}}"#,
        ] {
            assert!(Config::parse(bad, base).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn a_code_root_scip_is_true_false_a_path_or_a_map_of_unit_folders() {
        use crate::code::Prebuilt;
        let scip = |v: &str| {
            Config::parse(&format!(r#"{{"code": {{"roots": [{{"name": "a", "root": "r", "scip": {v}}}]}}}}"#), Path::new("b"))
                .map(|c| c.code.unwrap().roots[0].scip.clone())
        };
        assert_eq!(scip("true").unwrap(), Prebuilt::Convention);
        assert_eq!(scip("false").unwrap(), Prebuilt::Off);
        assert_eq!(scip(r#""ci/index.scip""#).unwrap(), Prebuilt::Files(vec![(String::new(), Some(Path::new("b").join("ci/index.scip")))]));
        assert_eq!(
            scip(r#"{".": "x.scip", "./svc/api/": false}"#).unwrap(),
            Prebuilt::Files(vec![(String::new(), Some(Path::new("b").join("x.scip"))), ("svc/api".to_string(), None)])
        );
        assert!(scip(r#"{"svc": 1}"#).unwrap_err().to_string().contains("code.roots[0].scip.svc must be a path or false"));
        assert!(scip("3").unwrap_err().to_string().contains("code.roots[0].scip must be"));
        let none = Config::parse(r#"{"code": {"roots": [{"name": "a", "root": "r"}]}}"#, Path::new("b")).unwrap();
        assert_eq!(none.code.unwrap().roots[0].scip, Prebuilt::Convention);
    }

    #[test]
    fn an_unknown_server_name_is_refused() {
        let code = |v: &str| Config::parse(&format!(r#"{{"code": {{"indexers": {v}}}}}"#), Path::new("b")).map(|c| c.code.unwrap().indexers);
        assert_eq!(
            code(r#"{"pyright-langserver": "PATH", "gopls": false}"#).unwrap(),
            Some(Some(vec![("pyright-langserver".to_string(), Some(Path::new("b").join("PATH"))), ("gopls".to_string(), None)]))
        );
        let e = code(r#"{"pyright": "x"}"#).unwrap_err().to_string();
        assert!(e.contains("unknown indexer \"pyright\"") && e.contains("gopls, basedpyright-langserver, pyright-langserver"), "{e}");
    }

    #[test]
    fn code_indexers_is_false_true_or_a_map_of_known_tools() {
        let code =
            |v: &str| Config::parse(&format!(r#"{{"code": {{"indexers": {v}}}}}"#), Path::new("b")).map(|c| c.code.unwrap().indexers);
        assert_eq!(code("true").unwrap(), None);
        assert_eq!(code("false").unwrap(), Some(None));
        assert_eq!(
            code(r#"{"scip-go": "bin/scip-go", "scip-typescript": false}"#).unwrap(),
            Some(Some(vec![("scip-go".to_string(), Some(Path::new("b").join("bin/scip-go"))), ("scip-typescript".to_string(), None)]))
        );
        let e = code(r#"{"scip-goo": "x"}"#).unwrap_err().to_string();
        assert!(e.contains("unknown indexer \"scip-goo\"") && e.contains("scip-go, scip-typescript"), "{e}");
        assert!(code(r#"{"scip-go": true}"#).unwrap_err().to_string().contains("code.indexers.scip-go must be a path or false"));
        assert!(code("3").unwrap_err().to_string().contains("code.indexers must be"));
        let setup = |v: &str| {
            crate::code::CodeSetup::from_spec(
                &Config::parse(&format!(r#"{{"code": {{"indexers": {v}}}}}"#), Path::new("b")).unwrap().code.unwrap(),
                Path::new("db"),
                false,
            )
            .indexers
        };
        assert_eq!(setup("true"), crate::code::Indexers::Search);
        assert!(matches!(setup("false"), crate::code::Indexers::Off(_)));
        assert_eq!(setup(r#"{"scip-go": false}"#), crate::code::Indexers::Chosen(vec![("scip-go".into(), None)]));
    }

    /// #403: `orchestrate.kinds.<kind>.models` parses per kind and is
    /// checked: an object of non-empty keys, known fields only, a 1 to 100
    /// handoff_pct, and each entry's handoff at most its limit.
    #[test]
    fn parses_and_checks_per_model_kind_limits() {
        use crate::orchestrate::{Kind, ModelSpec};
        let c = Config::parse(
            r#"{"orchestrate": {"kinds": {"builder": {"handoff": 285000, "models": {"haiku": {"limit": 180000, "handoff": 90000}, "claude-opus-5-5": {"handoff_pct": 50, "window": 200000}}}, "brief-writer": {"models": {"sonnet": {"limit": 300000}}}}}}"#,
            Path::new("."),
        )
        .unwrap();
        let o = c.orchestrate.unwrap();
        let of = |k: Kind| o.kinds.iter().find(|(x, _)| *x == k).map(|(_, s)| s.models.clone()).unwrap();
        assert_eq!(
            of(Kind::Builder),
            vec![
                ("haiku".to_string(), ModelSpec { limit: Some(180_000), handoff: Some(90_000), ..Default::default() }),
                ("claude-opus-5-5".to_string(), ModelSpec { window: Some(200_000), handoff_pct: Some(50), ..Default::default() }),
            ]
        );
        assert_eq!(of(Kind::BriefWriter), vec![("sonnet".to_string(), ModelSpec { limit: Some(300_000), ..Default::default() })]);
        let err = |j: &str| Config::parse(j, Path::new(".")).err().map(|e| e.to_string()).unwrap_or_default();
        let e = err(r#"{"orchestrate": {"kinds": {"builder": {"models": {"haiku": {"limit": 90000, "handoff": 100000}}}}}}"#);
        assert!(e.contains(r#"orchestrate.kinds.builder.models["haiku"].handoff must be at most its limit (90000)"#), "{e}");
        let e = err(r#"{"orchestrate": {"kinds": {"reviewer": {"models": {"haiku": {"max": 1}}}}}}"#);
        assert!(e.contains(r#"orchestrate.kinds.reviewer.models["haiku"]: unknown field "max""#), "{e}");
        let e = err(r#"{"orchestrate": {"kinds": {"research": {"models": {"haiku": {"handoff_pct": 0}}}}}}"#);
        assert!(e.contains(r#"orchestrate.kinds.research.models["haiku"].handoff_pct must be 1 to 100"#), "{e}");
        for bad in [
            r#"{"orchestrate": {"kinds": {"builder": {"models": {" ": {"limit": 1}}}}}}"#,
            r#"{"orchestrate": {"kinds": {"builder": {"models": ["haiku"]}}}}"#,
            r#"{"orchestrate": {"kinds": {"builder": {"models": {"haiku": 90000}}}}}"#,
            r#"{"orchestrate": {"kinds": {"builder": {"models": {"haiku": {"limit": "big"}}}}}}"#,
        ] {
            assert!(Config::parse(bad, Path::new(".")).is_err(), "accepted {bad}");
        }
    }
}
