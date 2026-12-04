//! `atlas` command line.
//!
//! ```text
//! atlas [--config PATH] [--project NAME] [--vault NAME=PATH ...] [--db PATH]
//!       [--rescan | --recall-check [--phrase TEXT ...] | --token-report [--verbose | --tsv | --repeats [--since TIME]] [--transcripts DIR] | --calibrate [--audit FILE]
//!        | --hook-report [--transcripts DIR] [--since TIME] [--rows]
//!        | --code-index [NAME ...] [--scip FILE] | --version]
//! ```
//!
//! Without a mode flag it serves MCP on stdin and stdout until stdin closes.
//! The configuration comes from `--config`, else (when no `--vault` is
//! given) from the `ATLAS_CONFIG` environment variable, else from
//! `atlas.json` in the folder above the binary, else from `atlas.json` in
//! the user's configuration folder (see [`atlas::dirs`]). When none exists,
//! the first run writes the template there (with an empty `notes` vault
//! beside it) and uses it. `--vault` and `--db` work with or without a
//! configuration, as they did before it existed.
//!
//! * `--setup` writes the configuration if there is none, creates the data
//!   folder, downloads every model file the configuration lists (resuming a
//!   partial download), checks each against its SHA-256, and prints what to
//!   do next. The server also downloads missing models in the background
//!   on start, unless `models.auto_download` is false (see
//!   [`atlas::models`]).
//!
//! * `--rescan` brings the index up to date, prints one JSON line of stats
//!   and exits.
//! * `--recall-check` indexes, then compares the index with a plain scan of
//!   the same files (see [`atlas::recall`]); prints the misses and exits 1
//!   when there are any.
//! * `--bench` prints timings (see `bench.rs`). A measuring mode, built only
//!   with the `dev` feature, as `cargo xtask` builds it; a release binary
//!   does not know the flag.
//! * `--code-index` indexes the configured code roots now (all, or the
//!   named ones), in the foreground, and prints one line of stats per root
//!   (see [`atlas::code_index::index_root`]); `--scip FILE` decodes a SCIP
//!   file already written instead of running rust-analyzer: rust-analyzer's,
//!   or any other SCIP indexer's for that language's rows.
//! * `--embed [THREADS]` brings the index up to date, then embeds every
//!   section without a vector for the semantic model, then splits long
//!   sections into windows and embeds those (see [`atlas::semantic`]), and
//!   prints the counts and times.
//! * `--embed-check DIR` compares the tokenizer and encoder with reference
//!   files (see `measure.rs`).
//! * With the `dev` feature only: `--judge FILE [--modes M,M] [--runs N]`,
//!   `--symbol-bench FILE [--runs N]` and `--recall-scores FILE [--runs N]`
//!   print the semantic search, code index and recall gate measurements
//!   (see `measure.rs`), and `--bench [RUNS] [--queries FILE] [--before EXE
//!   CONFIG] [--cold-runs N]` the timings.
//! * `atlas digest [--as SHAPE] FILE` prints the digest of a saved output
//!   (a check log: its totals tables, failures, panics and verdicts only);
//!   `atlas crop IN OUT ...` cuts frames or a region out of a picture strip
//!   into a small PNG (see [`atlas::crop`]). Neither reads a configuration.
//! * `--token-report` prints the token ledger in about 15 lines: the
//!   measured ratio, credit, cost and net, the savings by source and the
//!   last 7 days (see [`atlas::token_report::summary`]). With `--verbose` it
//!   prints the full report: the totals by tool and by day, tokens returned,
//!   the counterfactual, and their ratio (see [`atlas::tokens`]), headed by
//!   the measured ratio and the ledger ratio, with the brief-without-atlas
//!   and hook-injection lines at the end (see [`atlas::token_report`]);
//!   `--tsv` prints the full report as tab-separated lines, the format
//!   scripts read.
//!   With `--repeats [--since TIME]` it lists instead the 20 targets looked
//!   up again after a compaction most (see [`atlas::compact::repeats`]).
//! * `--calibrate [--audit FILE]` measures the pre-atlas baseline the
//!   measured ratio divides by, now, printing progress and the result (see
//!   [`atlas::calibrate`]); the server also runs it in the background at a
//!   start when the stored one is missing or stale. `--audit` writes one line
//!   per lookup episode.
//! * `--compact-report --transcripts DIR [--since TIME] [--rows] [--sweep T,T,...]` replays
//!   every compaction in recorded Claude Code transcripts and prints numbers
//!   only: the compaction ratio, refs and their dangling rate, post-compaction
//!   misses, fact fidelity, resume tokens and the ref check's latency (see
//!   [`atlas::compact`]). The token report ends with the live compaction line.
//! * `--misses-week [--since TIME]` is the weekly misses pass: the ten open
//!   misses seen most since TIME (default seven days ago) and the ten
//!   injected keys that cost the most tokens.
//! * `--hook-report [--transcripts DIR] [--since TIME] [--rows] [--tune-floor SCALE]`
//!   prints the hooks' hit rate: each injected key, marked hit when the
//!   session later used it (see [`atlas::hook_hits`]); `--transcripts` adds
//!   injections reconstructed from past transcripts, `--rows` one row per
//!   key, `--tune-floor` the relevance-floor curve and the tuned floor.

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;

use atlas::config::Config;
use atlas::paths::Vaults;
use atlas::store::{AtlasSetup, Store};
use atlas::tools::Server;

#[cfg(feature = "dev")]
mod bench;
mod measure;

#[cfg(not(feature = "dev"))]
const USAGE: &str = "usage: atlas [--config PATH] [--project NAME] [--vault NAME=PATH ...] [--db PATH] [--setup | --rescan | --recall-check [--phrase TEXT ...] | --token-report [--verbose | --tsv | --repeats [--since TIME]] [--transcripts DIR] | --calibrate [--audit FILE] | --misses-week [--since TIME] | --hook-report [--transcripts DIR] [--since TIME] [--rows] [--tune-floor SCALE] | --compact-report --transcripts DIR [--since TIME] [--rows] [--sweep T,T,...] | --code-index [NAME ...] [--scip FILE] | --embed [THREADS] | --embed-check DIR | settings on|off update | --version]";
/// With the `dev` feature: the measuring modes too.
#[cfg(feature = "dev")]
const USAGE: &str = "usage: atlas [--config PATH] [--project NAME] [--vault NAME=PATH ...] [--db PATH] [--setup | --rescan | --recall-check [--phrase TEXT ...] | --bench [RUNS] [--queries FILE] [--before EXE CONFIG] | --token-report [--verbose | --tsv | --repeats [--since TIME]] [--transcripts DIR] | --calibrate [--audit FILE] | --misses-week [--since TIME] | --hook-report [--transcripts DIR] [--since TIME] [--rows] [--tune-floor SCALE] | --compact-report --transcripts DIR [--since TIME] [--rows] [--sweep T,T,...] | --code-index [NAME ...] [--scip FILE] | --embed [THREADS] | --embed-check DIR | --judge FILE [--modes M,M] [--runs N] | --symbol-bench FILE [--runs N] | --recall-scores FILE [--runs N] | settings on|off update | --version]";

/// `atlas --help`: every mode, subcommand and flag, one per line.
const HELP: &str = "\
atlas: the project-memory MCP server. With no mode it serves MCP on stdin and stdout.

Where it reads from (before any mode or subcommand):
  --config PATH          atlas.json to use (default: ATLAS_CONFIG, else the user configuration)
  --project NAME         the project of a configuration with projects (default: from the folder)
  --vault NAME=PATH      serve a vault without a configuration (repeatable)
  --db PATH              the index database
  --profile NAME         what the server serves: full, pull or slim (default: ATLAS_PROFILE, else profiles.by_client, else pull)

Modes:
  --setup                first-run setup: the model, the Claude Code settings offer, the project
  --rescan               re-index every vault and source, then exit
  --hook                 a Claude Code command hook: the event JSON on stdin, the answer on stdout
  --client NAME          with --hook: the hook client, claude (default), copilot, codex, gemini or opencode
  --event NAME           with --hook: the event, for a client whose input names none (Copilot's camelCase events)
  --statusline           the update badge for a Claude Code status line (reads the update state file only; prints nothing when no update is pending)
  --server-check [--say] tell the user when this session's atlas server is not running, for a UserPromptSubmit hook that is still an mcp_tool hook (--hook says it too; no configuration read; --say prints the verdict)
  --recall-check [--phrase TEXT ...]   every identifier and phrase is found by lookup
  --token-report         the token ledger in about 15 lines: the measured ratio, credit, cost and net, the savings by source, the last 7 days
  --token-report --verbose   the full report: what atlas answered against what reading would cost, every block
  --token-report --tsv   the full report as tab-separated lines, for scripts
  --token-report [--verbose | --tsv] --transcripts DIR   also count the cost atlas left in Claude Code transcripts (read only)
  --token-report --repeats [--since TIME]   the targets looked up again after a compaction most
  --calibrate [--audit FILE]   measure the pre-atlas baseline of the measured ratio now
  --misses-week [--since TIME]         lookups that found nothing, this week
  --hook-report [--transcripts DIR] [--since TIME] [--rows] [--tune-floor SCALE]
  --compact-report --transcripts DIR [--since TIME] [--rows] [--sweep T,T,...]
  --code-index [NAME ...] [--scip FILE]   index code roots now (or one from a SCIP file)
  --embed [THREADS]      embed every section for semantic search
  --embed-check DIR      compare the tokenizer and encoder with reference files in DIR
  --memory-check         the memory store: chains, the .jsonl copy, exports on disk, the round trip
  --memory-snapshot      a verified snapshot of the memory store now
  --memory-as-of KEY TIME   a record as it was at TIME (from the snapshots and archive)
  --memory-export [--adopt] write every export (--adopt: take over files atlas did not write)
  --memory-import EXPORT=PATH ...   import hand-written files into the store
  --memory-tree [DIR] [--check]     rebuild the memory tree in DIR and check it (--check: write nothing)
  --version, -V          the version
  --help, -h             this text

Subcommands:
  atlas run [--digest SHAPE] [--timeout S] [--label TEXT] -- CMD [ARGS...]   run a command, keep its output as a handle
  atlas slice h:ID [--lines A-B | --item NAME | --failures | --grep RE [--context N] | --head N | --tail N | --page K | --digest] [--out FILE]
  atlas slice --list [N]  the newest handles
  atlas digest [--as SHAPE] FILE|-   a digest of a file or stdin
  atlas doctor                       say what it can check of the atlas hooks and project roots
  atlas crop IN OUT [--frames A[-B] --of N [--axis x|y]] [--rect X,Y,W,H] [--max W[xH]]   cut a picture
  atlas ruling --by NAME [--defines ID ...] [--ref REF ...] [--date YYYY-MM-DD] [--] TEXT
  atlas entry --title TITLE [--ref REF ...] [--date YYYY-MM-DD] [--time HH:MM] [--] TEXT
  atlas grammar list | accept N | reject N   identifier shapes found in the notes
  atlas settings list | set ID VALUE | off ID | undo [--yes] | offer [--yes ID...]
  atlas settings compact-md [DIR] [--yes]
  atlas settings rules-template [DIR] [--yes]   write the atlas rules template where the folder has no rules
  atlas settings auto-compact [--yes | --off]   Claude Code compacts at atlas's hard limit
  atlas settings add-project [--vault | --vault-at FOLDER | --new [--name NAME] [--vault-at FOLDER | --no-vault] | --to PROJECT] [--dry-run] (DIR | --yes)
  atlas settings add-project --no DIR   record the answer no to the session's question about DIR
  atlas settings migrate-projects NAME
  atlas settings orchestrate [--yes [--builders N] [--reviewers N] [--research N] [--mode M] [--handoff N] [--limit N] [--fresh auto|ask] | --no]
  atlas settings on|off update
  atlas goal seed --from-memory KEY [--spec FILE] [--lane LANE]   one-shot: the goal record goal:<slug> from memory active-goal-<slug>, its spec from FILE
  atlas rules [scan | counts | sitting 1|2 | link | answer KEY | unmark KEY]   which ruling replaces which (experimental, off by default)
  atlas queue [list | show KEY | drop KEY | done KEY | met KEY [CONDITION] | next | release SLOT|AGENT|LANE | add | plan]   the work queue: launches waiting to start, the batch that can start now, and freeing a dead agent's lane
  atlas backlog [--all] [--as-of TIME] [--json] | dismiss ID --because KEY   ruled work that fell off the queue: aging and waiting items (proposed; the written order is unchanged)
  atlas pr-events serve [--port N] [--lane LANE]   run one gh webhook forward per repository, listen on 127.0.0.1 for their signed GitHub PR events, and file each as a journal note
  atlas track check | smoke [--issue KEY] [--page ID] [--jql Q] [--cql Q] | issue KEY | jql Q [--fields LIST] | page ID | cql Q | snapshot ITEM | comment KEY | transition KEY --to S | edit KEY | page-update ID   project tracking: read Jira and Confluence directly with a token from the environment variable project_tracking.atlassian names; the four writes show their request and send only with --apply, behind writes.* in the config
  atlas brief --ticket KEY --out PATH   draft a builder brief from a tracker issue (project tracking): the judge header, a Ticket: line, a guessed Kind and Lane to confirm
  atlas ideas [list | show ID | file TEXT... | dismiss ID... | answer ID yes|no | convert ID ruling|queue | labels]   ideas caught from prompts, and the questions about them
  atlas worktrees [list | history PATH | backfill | gc [--apply]]   the worktree ownership ledger: open owners, one path's spans, an owner row for each worktree without one, and the cleanup of stale worktrees, their build output and atlas's Docker objects (a dry run without --apply)
  atlas trust cpp ROOT   approves the code root ROOT's compile_commands.json as it is now, so scip-clang runs on it while code.roots[].cpp.trust is \"ask\" (refused when it names a compiler inside the repository)

SHAPE is test, build, grep, listing, source, summary or generic. More: https://github.com/bloodfeast/atlas/wiki
";

enum Mode {
    Serve,
    Setup,
    Rescan,
    Recall(Vec<String>),
    #[cfg(feature = "dev")]
    Bench(usize, bench::Opts),
    /// `--token-report [--verbose | --tsv | --repeats [--since TIME]] [--transcripts DIR]`: the ledger, or with
    /// `--repeats` the targets looked up again after a compaction most.
    TokenReport {
        repeats: bool,
        since: String,
        tsv: bool,
        /// `--verbose`: the full report, not the summary.
        verbose: bool,
        transcripts: Option<PathBuf>,
    },
    /// `--calibrate [--audit FILE]`.
    Calibrate(Option<PathBuf>),
    /// `--misses-week [--since TIME]`: the weekly top-10 misses pass.
    MissesWeek(String),
    /// `--hook-report [--transcripts DIR] [--since TIME] [--rows]`.
    HookReport {
        transcripts: Option<PathBuf>,
        since: String,
        rows: bool,
        tune: Option<f64>,
    },
    CompactReport {
        transcripts: Option<PathBuf>,
        since: String,
        rows: bool,
        sweep: Vec<u64>,
    },
    CodeIndex(Vec<String>),
    Embed(usize),
    EmbedCheck(PathBuf),
    #[cfg(feature = "dev")]
    Judge(PathBuf),
    #[cfg(feature = "dev")]
    SymbolBench(PathBuf),
    MemoryCheck,
    #[cfg(feature = "dev")]
    RecallScores(PathBuf),
    MemorySnapshot,
    MemoryAsOf(String, String),
    MemoryExport(bool),
    /// `--memory-tree [DIR] [--check]`.
    MemoryTree(Option<PathBuf>, bool),
    MemoryImport(Vec<(String, PathBuf)>),
    Hook,
    /// `--statusline`: the update badge for a Claude Code status line.
    StatusLine,
    /// `atlas settings on|off update`.
    Settings(bool, String),
    /// A bare-word subcommand (`run`, `slice`, `settings`, `grammar`) and the words
    /// after it.
    Sub(String, Vec<String>),
}

/// `--memory-tree [DIR] [--check]`: rebuilds the memory index tree in DIR
/// (default: the folder of the source the tree's export syncs from) and
/// prints the churn, then checks it as a reader would walk it. `--check`
/// writes nothing and reports what a rebuild would change.
fn memory_tree(setup: &Setup, dir: Option<PathBuf>, check_only: bool) -> Result<ExitCode, String> {
    use atlas::memory::tree;
    let m = &setup.memory;
    let spec = m.tree.as_ref().ok_or("memory.tree is not configured")?;
    let export = m.exports.iter().find(|e| e.name == spec.export).ok_or_else(|| format!("no memory export named {:?}", spec.export))?;
    let dir = match dir {
        Some(d) => d,
        None => setup
            .atlas
            .sources
            .iter()
            .find(|s| s.name == spec.export)
            .map(|s| s.root.clone())
            .ok_or_else(|| format!("no source named {:?}; pass the memory folder", spec.export))?,
    };
    let t0 = std::time::Instant::now();
    let mut embed = tree::embedder(&m.model, m.embed_threads);
    let (churn, _) = tree::rebuild(&dir, &export.index, spec, &mut *embed, !check_only).map_err(|e| e.to_string())?;
    let verb = if check_only { "would change" } else { "changed" };
    println!(
        "memory tree {}: {verb}: {} ({:.0} ms)",
        atlas::paths::strip_verbatim(dir.clone()).display(),
        churn.line(),
        t0.elapsed().as_secs_f64() * 1e3
    );
    for f in &churn.written {
        println!("  write {f}");
    }
    for f in &churn.deleted {
        println!("  delete {f}");
    }
    if let Some(b) = &churn.backup {
        println!("  the hand-written index was saved to {b}");
    }
    let nav = tree::check(&dir, &export.index, spec).map_err(|e| e.to_string())?;
    let bpt = m.bytes_per_token;
    println!(
        "navigation: {} memories, {} hubs; reads 1/2/3/more: {}/{}/{}/{}; widest hub {} lines; root {} lines, {} bytes (~{:.0} tokens); root plus path mean {:.0} bytes (~{:.0} tokens), max {} bytes; {} problems",
        nav.leaves,
        nav.hubs,
        nav.reads[1],
        nav.reads[2],
        nav.reads[3],
        nav.reads[4],
        nav.fanout_max,
        nav.root_lines,
        nav.root_bytes,
        nav.root_bytes as f64 / bpt,
        nav.path_bytes_mean,
        nav.path_bytes_mean / bpt,
        nav.path_bytes_max,
        nav.problems.len()
    );
    for p in &nav.problems {
        println!("  {p}");
    }
    let clean = nav.problems.is_empty() && !(check_only && churn.changed());
    Ok(if clean { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

/// `--hook-report`: the injected keys logged by the hooks (and, with
/// `--transcripts`, those reconstructed from past transcripts), each marked
/// hit or not by [`atlas::hook_hits::Judge`]; totals by hook, and with
/// `--rows` one tab-separated row per key for `scripts/tune_inject_floor.py`.
/// The vaults and sources by name, for lines refs.
fn ref_roots(setup: &Setup) -> Vec<atlas::compact::RefRoot> {
    let mut roots: Vec<atlas::compact::RefRoot> =
        setup.vaults.iter().map(|(n, r)| atlas::compact::RefRoot::Vault(n.clone(), r.clone())).collect();
    roots.extend(setup.atlas.sources.iter().map(|s| atlas::compact::RefRoot::Source(s.clone())));
    roots
}

/// `--compact-report`: replays every compaction in the transcripts below
/// `dir` (see [`atlas::compact::replay`]) and prints numbers only; no
/// transcript text is printed.
fn compact_report(setup: &Setup, dir: &std::path::Path, since: &str, rows: bool, sweep: &[u64], bpt: f64) -> Result<(), String> {
    let s = |e: atlas::Error| e.to_string();
    let mem = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(s)?;
    let roots = ref_roots(setup);
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                // A subagent's transcript never holds the session's compactions.
                Ok(t) if t.is_dir() && p.file_name().is_some_and(|n| n != "subagents") => stack.push(p),
                Ok(t) if t.is_file() && p.extension().is_some_and(|x| x == "jsonl") => files.push(p),
                _ => {}
            }
        }
    }
    files.sort();
    let med = |mut v: Vec<f64>| -> f64 {
        v.sort_by(f64::total_cmp);
        if v.is_empty() {
            0.0
        } else {
            atlas::baseline::median(&v)
        }
    };
    let p95 = |mut v: Vec<f64>| -> f64 {
        v.sort_by(f64::total_cmp);
        if v.is_empty() {
            0.0
        } else {
            atlas::baseline::quantile(&v, 0.95)
        }
    };
    let (mut n, mut manual, mut pre, mut summ, mut refs, mut dangling, mut changed, mut bare, mut missing) =
        (0usize, 0usize, 0.0, 0.0, 0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut after, mut misses, mut named, mut facts, mut kept) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let (mut ratios, mut post_ratios, mut resume, mut check_ms, mut durations) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    if rows {
        println!("file\ttime\ttrigger\tpre\tpost\tsummary_tokens\tratio\trefs\tdangling\tchanged\tbare\tbare_missing\tlookups_after\tmisses\tmisses_named\tfacts\tfacts_in_summary\tresume_tokens\tcheck_ms");
    }
    // A resumed session copies its parent's history, compactions included.
    let mut counted = std::collections::HashSet::new();
    // The atlas arm's offline side: the checkpoint card each boundary would
    // have had, built from the segment before it and the store as of then.
    let budget = setup.memory.bytes_for(setup.memory.compact.card_tokens);
    let (mut card_toks, mut ckpt_ms, mut hook_ms, mut hook_share) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut miss_cov, mut fact_cov, mut miss_tok, mut overheads, mut summaries, mut auto_pre) =
        (0usize, 0usize, 0.0, Vec::new(), Vec::new(), Vec::new());
    for f in &files {
        let all = atlas::compact::replay(f);
        if all.is_empty() {
            continue;
        }
        let session = f.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
        let t_read = std::time::Instant::now();
        let segs = atlas::checkpoint::segments(f, &session);
        // A PreCompact hook reads the whole file once; charge each boundary the read.
        let read_ms = t_read.elapsed().as_secs_f64() * 1e3 / segs.len().max(1) as f64;
        for (i, c) in all.into_iter().enumerate() {
            if c.time.as_str() < since || c.summary.is_empty() || c.pre_tokens == 0 || !counted.insert((c.time.clone(), c.pre_tokens)) {
                continue;
            }
            let t0 = std::time::Instant::now();
            let k = atlas::compact::check(&mem, &roots, &c.summary).map_err(s)?;
            let ms = t0.elapsed().as_secs_f64() * 1e3;
            let st = c.summary.len() as f64 / bpt;
            let card = match segs.get(i) {
                Some((time, tail)) => {
                    let t1 = std::time::Instant::now();
                    let state = atlas::checkpoint::state(
                        &mem,
                        &session,
                        &tail.start,
                        time,
                        atlas::checkpoint::Lanes::for_project(setup.memory.graph.as_deref()),
                    )
                    .map_err(s)?;
                    let b = atlas::checkpoint::body(&state, tail, budget);
                    let built = t1.elapsed().as_secs_f64() * 1e3 + read_ms;
                    ckpt_ms.push(built);
                    hook_ms.push(built + ms);
                    if c.duration_ms > 0 {
                        hook_share.push((built + ms) / c.duration_ms as f64);
                    }
                    b
                }
                None => String::new(),
            };
            card_toks.push(card.len() as f64 / bpt);
            let both = format!("{}\n{}", c.summary, card).to_lowercase();
            miss_cov += c.miss_names.iter().filter(|m| !m.is_empty() && both.contains(m.as_str())).count();
            let both_raw = format!("{}\n{}", c.summary, card);
            fact_cov += c.fact_list.iter().filter(|t| both_raw.contains(t.as_str())).count();
            miss_tok += c.miss_bytes as f64 / bpt;
            summaries.push(st);
            if c.post_tokens > 0 {
                overheads.push((c.post_tokens as f64 - st).max(0.0));
            }
            if c.trigger == "auto" {
                auto_pre.push(c.pre_tokens as f64);
            }
            n += 1;
            manual += usize::from(c.trigger == "manual");
            pre += c.pre_tokens as f64;
            summ += st;
            ratios.push(c.pre_tokens as f64 / st.max(1.0));
            if c.post_tokens > 0 {
                post_ratios.push(c.pre_tokens as f64 / c.post_tokens as f64);
            }
            refs += k.refs;
            dangling += k.dangling.len();
            changed += k.changed.len();
            bare += k.bare;
            missing += k.bare_missing;
            after += c.lookups_after;
            misses += c.misses;
            named += c.misses_named;
            facts += c.facts;
            kept += c.facts_in_summary;
            if c.resumed {
                resume.push(c.resume_bytes as f64 / bpt);
            }
            check_ms.push(ms);
            if c.duration_ms > 0 {
                durations.push(c.duration_ms as f64);
            }
            if rows {
                let stem: String = f.file_stem().map(|x| x.to_string_lossy().chars().take(8).collect()).unwrap_or_default();
                println!(
                    "{stem}\t{}\t{}\t{}\t{}\t{st:.0}\t{:.1}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.0}\t{ms:.1}",
                    c.time.get(..16).unwrap_or(&c.time),
                    c.trigger,
                    c.pre_tokens,
                    c.post_tokens,
                    c.pre_tokens as f64 / st.max(1.0),
                    k.refs,
                    k.dangling.len(),
                    k.changed.len(),
                    k.bare,
                    k.bare_missing,
                    c.lookups_after,
                    c.misses,
                    c.misses_named,
                    c.facts,
                    c.facts_in_summary,
                    c.resume_bytes as f64 / bpt
                );
            }
        }
    }
    let pct = |a: usize, b: usize| if b > 0 { 100.0 * a as f64 / b as f64 } else { 0.0 };
    println!("compact report: {n} compactions ({manual} manual) in {} transcripts; tokens at {bpt} bytes per token", files.len());
    if n == 0 {
        return Ok(());
    }
    println!(
        "ratio pre/summary: {:.1}x pooled, {:.1}x median; pre/post (Claude Code's postTokens): {:.1}x median",
        pre / summ,
        med(ratios),
        med(post_ratios)
    );
    println!(
        "refs: {refs} key@hash refs, {dangling} dangling ({:.1}%), {changed} changed; bare record keys {bare}, {missing} not found ({:.1}%)",
        pct(dangling, refs),
        pct(missing, bare)
    );
    println!("post-compaction misses: {misses} of {after} lookups in the {} calls after each boundary ({:.1}%), {named} of them named in the summary", atlas::compact::MISS_WINDOW, pct(misses, after));
    println!("fidelity: {kept} of {facts} facts used after a boundary are in its summary ({:.1}%)", pct(kept, facts));
    println!(
        "resume tokens (tool results before the first edit, write or commit): median {:.0} over {} resumed compactions",
        med(resume.clone()),
        resume.len()
    );
    println!(
        "latency: ref check median {:.1} ms, p95 {:.1} ms; Claude Code's compaction median {:.0} ms",
        med(check_ms.clone()),
        p95(check_ms),
        med(durations.clone())
    );
    // The atlas arm, offline: the checkpoint card beside the same summary.
    println!(
        "checkpoint card: median {:.0} tokens, p95 {:.0}, max {:.0} (budget {}); ratio pre/(summary+card) {:.1}x pooled",
        med(card_toks.clone()),
        p95(card_toks.clone()),
        card_toks.iter().copied().fold(0.0, f64::max),
        setup.memory.compact.card_tokens,
        pre / (summ + card_toks.iter().sum::<f64>())
    );
    println!("checkpoint coverage: misses named in summary or card {miss_cov} of {misses} ({:.1}%; summary alone {named}); facts in summary or card {fact_cov} of {facts} ({:.1}%; summary alone {kept})", pct(miss_cov, misses), pct(fact_cov, facts));
    println!(
        "hook latency (checkpoint build incl. transcript read, plus ref check): median {:.1} ms, p95 {:.1} ms; checkpoint alone p95 {:.1} ms; share of compaction time median {:.3}%, max {:.3}%",
        med(hook_ms.clone()),
        p95(hook_ms),
        p95(ckpt_ms),
        100.0 * med(hook_share.clone()),
        100.0 * hook_share.iter().copied().fold(0.0, f64::max)
    );
    if !sweep.is_empty() {
        threshold_sweep(&files, sweep, med(overheads), med(summaries), med(card_toks), miss_tok / n as f64, med(auto_pre));
    }
    Ok(())
}

/// `--sweep T,T,...`: the token side of each compaction point, with and
/// without atlas (see [`atlas::checkpoint::simulate`]). At every threshold a
/// plain arm and an atlas arm replay the same sessions; each atlas row is
/// judged against plain at the same threshold. The atlas arm's summary is
/// the plain median plus the card (its steered summary needs live runs, so
/// this is its worst case). Plain at Claude Code's default point (the median
/// `preTokens` of recorded automatic compactions) is printed as a labelled
/// reference row only.
fn threshold_sweep(files: &[PathBuf], thresholds: &[u64], overhead: f64, summary: f64, card: f64, reread: f64, auto_pre: f64) {
    use atlas::checkpoint::{simulate, Arm, Cost};
    let mut seen = std::collections::HashSet::new();
    let curves: Vec<atlas::checkpoint::Curve> =
        files.iter().map(|f| atlas::checkpoint::curve(f, &mut seen)).filter(|c| c.points.len() > 1).collect();
    let requests: usize = curves.iter().map(|c| c.points.len()).sum();
    println!(
        "sweep: {} sessions, {requests} requests; overhead {overhead:.0}, summary {summary:.0}, card {card:.0}, re-read per compaction {reread:.0} tokens (both arms)",
        curves.len()
    );
    let run = |t: u64, s: f64| -> Cost {
        let arm = Arm { threshold: t, overhead: overhead as u64, summary: s as u64, reread: reread as u64 };
        curves.iter().map(|c| simulate(c, &arm)).fold(Cost::default(), |a, b| Cost {
            compactions: a.compactions + b.compactions,
            raw: a.raw + b.raw,
            weighted: a.weighted + b.weighted,
        })
    };
    let pct = |a: f64, b: f64| 100.0 * (a / b.max(1.0) - 1.0);
    println!("threshold\tarm\tcompactions\tinput_tokens\tweighted\tmisses_reread\tatlas_vs_plain_raw\tatlas_vs_plain_weighted");
    let mut wins = Vec::new();
    for &t in thresholds {
        let p = run(t, summary);
        let a = run(t, summary + card);
        println!("{t}\tplain\t{}\t{:.0}\t{:.0}\t{:.0}\t\t", p.compactions, p.raw, p.weighted, p.compactions as f64 * reread);
        println!(
            "{t}\tatlas\t{}\t{:.0}\t{:.0}\t{:.0}\t{:+.2}%\t{:+.2}%",
            a.compactions,
            a.raw,
            a.weighted,
            a.compactions as f64 * reread,
            pct(a.raw, p.raw),
            pct(a.weighted, p.weighted)
        );
        if a.raw <= p.raw && a.weighted <= p.weighted {
            wins.push(t);
        }
    }
    if auto_pre > 0.0 {
        let d = run(auto_pre as u64, summary);
        println!("reference: plain at Claude Code's default point {} (median preTokens of recorded auto compactions): {} compactions, {:.0} input, {:.0} weighted", auto_pre as u64, d.compactions, d.raw, d.weighted);
    }
    println!(
        "thresholds where atlas wins its pair on tokens: {}; the offered point is chosen among the thresholds where atlas wins its pair on tokens and on the live sample's accuracy",
        if wins.is_empty() { "none (offline the card is pure cost: the steered summary is live-only)".to_string() } else { wins.iter().map(u64::to_string).collect::<Vec<_>>().join(", ") }
    );
}

fn hook_report(setup: &Setup, transcripts: Option<&std::path::Path>, since: &str, rows: bool, tune: Option<f64>) -> Result<(), String> {
    use atlas::hook_hits::{self, Injection};
    let s = |e: atlas::Error| e.to_string();
    let conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
    let mut all = hook_hits::logged(&conn, since).map_err(s)?;
    let mem = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(s)?;
    if let Some(dir) = transcripts {
        let skip: std::collections::HashSet<String> = all.iter().map(|r| r.transcript.clone()).collect();
        let found = hook_hits::found_below(dir, since, &skip);
        eprintln!("hook report: {} injected keys reconstructed from transcripts; scoring them", found.len());
        let mut hooks = atlas::hooks::Hooks::open(setup.memory.clone()).map_err(s)?;
        hooks.set_offer_paths(None);
        let mut scored: std::collections::HashMap<String, Vec<atlas::memory::recall::Candidate>> = std::collections::HashMap::new();
        for (i, f) in found.into_iter().enumerate() {
            if !scored.contains_key(&f.prompt) {
                let c = hooks.scores(&f.prompt).map_err(s)?;
                scored.insert(f.prompt.clone(), c);
            }
            let mut inj: Injection = f.injection;
            if let Some(c) = scored[&f.prompt].iter().find(|c| c.head.key == inj.key) {
                inj.fts = Some(c.fts);
                inj.cos = c.cos;
            }
            inj.read = atlas::tokens::record_read(&mem, &inj.key);
            all.push(inj);
            if (i + 1) % 200 == 0 {
                eprintln!("hook report: scored {}", i + 1);
            }
        }
    }
    all.sort_by(|a, b| a.time.cmp(&b.time));
    let mut judge = hook_hits::Judge::new(&mem, &setup.memory.exports);
    let verdicts: Vec<(Injection, Option<&'static str>)> = all
        .into_iter()
        .map(|i| {
            let h = judge.hit(&i);
            (i, h)
        })
        .collect();
    let bpt = setup.memory.bytes_per_token;
    println!("hook\tinjected\thits\thit_rate\tby_key\tby_source\tby_quote\ttokens_injected\ttokens_on_hits");
    for (hook, t) in hook_hits::totals(&verdicts) {
        let rate = if t.injected > 0 { t.hits as f64 / t.injected as f64 } else { 0.0 };
        println!(
            "{hook}\t{}\t{}\t{:.1}%\t{}\t{}\t{}\t{:.0}\t{:.0}",
            t.injected,
            t.hits,
            rate * 100.0,
            t.by_rule[0],
            t.by_rule[1],
            t.by_rule[2],
            t.bytes as f64 / bpt,
            t.hit_bytes as f64 / bpt
        );
    }
    if let Some(scale) = tune {
        println!("floor\tkept\thits\thit_rate\ttokens_injected\thits_per_1k_tokens\tnet_tokens");
        let free = verdicts.iter().filter(|(i, _)| i.cos.is_none()).count();
        let active = setup.memory.recall.inject_floor;
        // The hook logs only what it injected: below the active floor the
        // data holds nothing, so the table and the tuner start at it.
        println!("from the active recall.inject_floor {active:.2}: rows below it were never injected, so never logged");
        for step in (0..=100u32).filter(|s| *s as f32 / 100.0 >= active - 1e-6) {
            let p = hook_hits::at_floor(&verdicts, step as f32 / 100.0, scale);
            let rate = if p.kept > 0 { p.hits as f64 / p.kept as f64 * 100.0 } else { 0.0 };
            let per = if p.bytes > 0 { p.hits as f64 / (p.bytes as f64 / bpt) * 1000.0 } else { 0.0 };
            println!("{:.2}\t{}\t{}\t{rate:.1}%\t{:.0}\t{per:.2}\t{:.0}", p.floor, p.kept, p.hits, p.bytes as f64 / bpt, p.net / bpt);
            if p.kept == free {
                break;
            }
        }
        let b = hook_hits::tune(&verdicts, scale, active);
        println!(
            "tuned recall.inject_floor {:.4} (hit scale {scale}): keeps {} of {}, {} hits, net {:.0} tokens",
            b.floor,
            b.kept,
            verdicts.len(),
            b.hits,
            b.net / bpt
        );
    }
    // Gate timing per event (#416): p50/p95/max from arrival, the queue's
    // p95, refusals, and the watchdog's answers past the budget.
    for line in atlas::hook_gate::report_lines(&atlas::hook_gate::logged(&conn, since).map_err(s)?) {
        println!("{line}");
    }
    if rows {
        println!("row\thook\ttime\tsession\tagent\tkey\tcos\tfts\tbytes\tread\thit");
        for (i, h) in &verdicts {
            let opt = |x: Option<f64>| x.map_or("-".to_string(), |v| format!("{v:.4}"));
            println!(
                "row\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                i.hook,
                i.time,
                i.session,
                i.agent,
                i.key,
                opt(i.cos.map(f64::from)),
                opt(i.fts),
                i.bytes,
                i.read,
                h.unwrap_or("-")
            );
        }
    }
    Ok(())
}

/// The bare words recognised as `argv[1]`, or after leading
/// [`LEADING_OPTIONS`].
const SUBCOMMANDS: &[&str] =
    &["run", "slice", "settings", "grammar", "ruling", "entry", "queue", "ideas", "rules", "backlog", "pr-events", "worktrees", "track", "brief", "goal", "trust"];

/// The usage of a subcommand asked for its help, `None` when it was not: only
/// the first word after it counts, so `atlas run -- cargo --help` still runs and a
/// value or a note's text is never taken for it, plus the word after a settings
/// command, which has help of its own. `help` counts only where the word
/// already means help.
fn sub_help(word: &str, rest: &[String]) -> Option<&'static str> {
    let is_help = |w: Option<&String>| w.is_some_and(|w| w == "-h" || w == "--help");
    let word_means_help = matches!(word, "settings" | "queue" | "ideas") && rest.first().is_some_and(|w| w == "help");
    if !(is_help(rest.first()) || word_means_help || (word == "settings" && is_help(rest.get(1)))) {
        return None;
    }
    Some(match word {
        "run" => atlas::run::USAGE,
        "slice" => atlas::handles::SLICE_USAGE,
        "settings" => atlas::claude_settings::HELP,
        "grammar" => atlas::grammar::USAGE,
        "ruling" | "entry" => atlas::records::USAGE,
        "queue" => atlas::queue::USAGE,
        "worktrees" => atlas::worktree_ledger::USAGE,
        "trust" => atlas::cpp_trust::USAGE,
        "ideas" => atlas::ideas::cli::USAGE,
        "rules" => atlas::memory::rules::USAGE,
        "backlog" => atlas::backlog::USAGE,
        "pr-events" => atlas::pr_listen::USAGE,
        "track" => atlas::trackers::USAGE,
        "brief" => atlas::trackers::brief::USAGE,
        "goal" => atlas::goal::USAGE,
        _ => return None,
    })
}

/// The options (each with one value) that may come before a subcommand
/// word and apply to it.
const LEADING_OPTIONS: &[&str] = &["--config", "--project"];

/// Splits a subcommand off the command line: the word after any leading
/// `--config PATH` and `--project NAME`, and everything after the word.
/// `argv` keeps the leading options for the option loop. `None` (and
/// `argv` untouched) when there is no subcommand word there.
fn split_subcommand(argv: &mut Vec<String>) -> Option<(String, Vec<String>)> {
    let mut i = 0;
    while i + 1 < argv.len() && LEADING_OPTIONS.contains(&argv[i].as_str()) {
        i += 2;
    }
    if !argv.get(i).is_some_and(|w| SUBCOMMANDS.contains(&w.as_str())) {
        return None;
    }
    let rest = argv.split_off(i + 1);
    let word = argv.pop()?;
    Some((word, rest))
}

/// What the command line resolved to.
pub(crate) struct Setup {
    pub(crate) vaults: Vec<(String, PathBuf)>,
    pub(crate) db: PathBuf,
    pub(crate) atlas: AtlasSetup,
    pub(crate) code: Option<atlas::code::CodeSetup>,
    pub(crate) semantic_model: PathBuf,
    /// Encoder threads (config `semantic.threads`).
    pub(crate) embed_threads: usize,
    /// The memory store, recall and cap settings.
    pub(crate) memory: atlas::memory::settings::Settings,
}

impl Setup {
    pub(crate) fn open(&self) -> Result<Store, String> {
        self.open_typed().map_err(|e| e.to_string())
    }

    /// As [`Setup::open`], keeping the error's kind (a store too new for this
    /// binary is served as a refusal, not a failed start).
    pub(crate) fn open_typed(&self) -> atlas::Result<Store> {
        let vaults = Vaults::new(&self.vaults)?;
        let mut store = Store::open_with(&self.db, vaults, self.atlas.clone())?;
        store.set_memory_sync(Some(self.memory.clone()));
        Ok(store)
    }
}

fn config_path(explicit: Option<PathBuf>, have_vaults: bool) -> Option<PathBuf> {
    if explicit.is_some() {
        return explicit;
    }
    if have_vaults {
        return None;
    }
    if let Some(p) = std::env::var_os("ATLAS_CONFIG").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.parent()?.join("atlas.json")));
    if let Some(b) = beside.filter(|b| b.is_file()) {
        return Some(b);
    }
    atlas::dirs::config_dir().map(|d| d.join("atlas.json"))
}

/// Writes the template configuration and its empty `notes` vault when the
/// file does not exist yet. Returns true when it wrote one.
fn ensure_config(path: &std::path::Path) -> Result<bool, String> {
    if path.exists() {
        return Ok(false);
    }
    let dir = path.parent().ok_or("the configuration path has no folder")?;
    std::fs::create_dir_all(dir.join("notes")).map_err(|e| format!("{}: {e}", dir.display()))?;
    // create_new: two first runs at once write it once.
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut f) => {
            std::io::Write::write_all(&mut f, atlas::config::TEMPLATE.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn run() -> Result<ExitCode, String> {
    let mut specs: Vec<(String, PathBuf)> = Vec::new();
    let mut db: Option<PathBuf> = None;
    let mut config: Option<PathBuf> = None;
    let mut project: Option<String> = None;
    // The served profile (`--profile`, see atlas::profile).
    let mut profile: Option<String> = None;
    let mut mode = Mode::Serve;
    // `--hook --client NAME [--event NAME]`: a hook client other than Claude Code.
    let mut hook_client = atlas::clients::Client::Claude;
    let mut hook_event = String::new();
    let mut phrases = Vec::new();
    #[cfg(feature = "dev")]
    let mut bench_opts = bench::Opts::default();
    let mut scip_file: Option<PathBuf> = None;
    #[cfg(feature = "dev")]
    let mut modes: Vec<String> = vec!["sections".into(), "semantic".into(), "hybrid".into()];
    #[cfg(feature = "dev")]
    let mut runs = 20usize;
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(feature = "dev")]
    if argv.first().is_some_and(|w| w == "taskjudge-embed") {
        return taskjudge_embed(&argv[1..]);
    }
    #[cfg(feature = "dev")]
    if argv.first().is_some_and(|w| w == "taskjudge-time") {
        return taskjudge_time(&argv[1..]);
    }
    // The prompt hook that says when this session's server is gone: no
    // configuration, no store, so it works whatever state those are in.
    if argv.first().is_some_and(|w| w == "--server-check") {
        return Ok(atlas::server_check::cli(&argv[1..]));
    }
    // A command hook goes to this session's server over its socket when one
    // runs (`atlas::hook_socket`), before any configuration is read; else
    // it runs here, on the input already read.
    let mut hook_stdin: Option<String> = None;
    if argv.len() == 1 && argv[0] == "--hook" {
        if let Some(why) = atlas::server_check::hook_refusal(atlas::clients::Client::Claude) {
            return Ok(refused(&why));
        }
        let mut input = String::new();
        std::io::Read::read_to_string(&mut io::stdin(), &mut input).map_err(|e| e.to_string())?;
        if let Some(out) = atlas::hook_socket::command_hook(&input) {
            print!("{out}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            return Ok(ExitCode::SUCCESS);
        }
        hook_stdin = Some(input);
    }
    // File tools that need no configuration, run before one is looked for.
    if argv.first().is_some_and(|w| w == "doctor") {
        // `config_path`, not `ensure_config`: the doctor writes nothing.
        return atlas::claude_settings::doctor_cli(&argv[1..], config_path(None, false).as_deref());
    }
    if let Some(w) = argv.first().filter(|w| *w == "digest" || *w == "crop").cloned() {
        let rest = argv.split_off(1);
        return if w == "digest" { atlas::digest::cli(rest) } else { atlas::crop::cli(rest) };
    }
    if let Some((word, rest)) = split_subcommand(&mut argv) {
        // Help touches nothing: no first-run configuration, no store, no
        // settings file, whatever state those are in.
        if let Some(usage) = sub_help(&word, &rest) {
            println!("{usage}");
            return Ok(ExitCode::SUCCESS);
        }
        // Everything after the word is the subcommand's own; the
        // configuration comes from `--config` or `--project` before the
        // word, else ATLAS_CONFIG or beside the binary.
        mode = Mode::Sub(word, rest);
    }
    let mut args = argv.into_iter().peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--vault" => {
                let v = args.next().ok_or("--vault needs NAME=PATH")?;
                let (name, path) = v.split_once('=').ok_or_else(|| format!("--vault {v:?}: expected NAME=PATH"))?;
                specs.push((name.to_string(), PathBuf::from(path)));
            }
            "--db" => db = Some(PathBuf::from(args.next().ok_or("--db needs a path")?)),
            "--config" => config = Some(PathBuf::from(args.next().ok_or("--config needs a path")?)),
            "--rescan" => mode = Mode::Rescan,
            "--setup" => mode = Mode::Setup,
            "--token-report" => {
                mode = Mode::TokenReport { repeats: false, since: String::new(), tsv: false, verbose: false, transcripts: None }
            }
            "--tsv" => match &mut mode {
                Mode::TokenReport { tsv, .. } => *tsv = true,
                _ => return Err("--tsv goes after --token-report".into()),
            },
            "--verbose" => match &mut mode {
                Mode::TokenReport { verbose, .. } => *verbose = true,
                _ => return Err("--verbose goes after --token-report".into()),
            },
            "--repeats" => match &mut mode {
                Mode::TokenReport { repeats, .. } => *repeats = true,
                _ => return Err("--repeats goes after --token-report".into()),
            },
            "--calibrate" => mode = Mode::Calibrate(None),
            "--audit" => match &mut mode {
                Mode::Calibrate(a) => *a = Some(PathBuf::from(args.next().ok_or("--audit needs a file")?)),
                _ => return Err("--audit goes after --calibrate".into()),
            },
            "--misses-week" => mode = Mode::MissesWeek(String::new()),
            "--hook-report" => mode = Mode::HookReport { transcripts: None, since: String::new(), rows: false, tune: None },
            "--tune-floor" => match &mut mode {
                Mode::HookReport { tune, .. } => {
                    *tune = Some(
                        args.next()
                            .and_then(|s| s.parse().ok())
                            .ok_or("--tune-floor needs the hit scale (1 for the full ledger credit)")?,
                    )
                }
                _ => return Err("--tune-floor goes after --hook-report".into()),
            },
            "--compact-report" => mode = Mode::CompactReport { transcripts: None, since: String::new(), rows: false, sweep: Vec::new() },
            "--sweep" => match &mut mode {
                Mode::CompactReport { sweep, .. } => {
                    *sweep = args
                        .next()
                        .ok_or("--sweep needs thresholds, e.g. 150000,250000,400000")?
                        .split(',')
                        .map(|t| t.trim().parse::<u64>().map_err(|_| format!("--sweep: {t:?} is not a token count")))
                        .collect::<Result<_, _>>()?
                }
                _ => return Err("--sweep goes after --compact-report".into()),
            },
            "--transcripts" => match &mut mode {
                Mode::HookReport { transcripts, .. } | Mode::CompactReport { transcripts, .. } | Mode::TokenReport { transcripts, .. } => {
                    *transcripts = Some(PathBuf::from(args.next().ok_or("--transcripts needs a folder")?))
                }
                _ => return Err("--transcripts goes after --hook-report, --compact-report or --token-report".into()),
            },
            "--since" => match &mut mode {
                Mode::HookReport { since, .. }
                | Mode::MissesWeek(since)
                | Mode::CompactReport { since, .. }
                | Mode::TokenReport { since, .. } => *since = args.next().ok_or("--since needs a time")?,
                _ => return Err("--since goes after --hook-report, --compact-report, --misses-week or --token-report --repeats".into()),
            },
            "--rows" => match &mut mode {
                Mode::HookReport { rows, .. } | Mode::CompactReport { rows, .. } => *rows = true,
                _ => return Err("--rows goes after --hook-report or --compact-report".into()),
            },
            "--code-index" => {
                let mut names = Vec::new();
                while let Some(n) = args.peek().filter(|n| !n.starts_with("--")) {
                    names.push(n.clone());
                    args.next();
                }
                mode = Mode::CodeIndex(names);
            }
            "--embed" => {
                let threads = match args.peek() {
                    Some(n) if n.parse::<usize>().is_ok() => args.next().and_then(|n| n.parse().ok()).unwrap_or(0),
                    _ => 0,
                };
                mode = Mode::Embed(threads);
            }
            "--embed-check" => mode = Mode::EmbedCheck(PathBuf::from(args.next().ok_or("--embed-check needs a folder")?)),
            #[cfg(feature = "dev")]
            "--judge" => mode = Mode::Judge(PathBuf::from(args.next().ok_or("--judge needs a file")?)),
            #[cfg(feature = "dev")]
            "--symbol-bench" => mode = Mode::SymbolBench(PathBuf::from(args.next().ok_or("--symbol-bench needs a file")?)),
            #[cfg(feature = "dev")]
            "--modes" => modes = args.next().ok_or("--modes needs a list")?.split(',').map(str::to_string).collect(),
            #[cfg(feature = "dev")]
            "--runs" => runs = args.next().and_then(|n| n.parse().ok()).ok_or("--runs needs a number")?,
            "--scip" => scip_file = Some(PathBuf::from(args.next().ok_or("--scip needs a file")?)),
            "--recall-check" => mode = Mode::Recall(Vec::new()),
            "--memory-check" => mode = Mode::MemoryCheck,
            #[cfg(feature = "dev")]
            "--recall-scores" => mode = Mode::RecallScores(PathBuf::from(args.next().ok_or("--recall-scores needs a file")?)),
            "--memory-snapshot" => mode = Mode::MemorySnapshot,
            "--memory-as-of" => {
                let key = args.next().ok_or("--memory-as-of needs KEY TIME")?;
                let time = args.next().ok_or("--memory-as-of needs KEY TIME")?;
                mode = Mode::MemoryAsOf(key, time);
            }
            "--memory-export" => mode = Mode::MemoryExport(false),
            "--memory-tree" => {
                let dir = args.peek().filter(|n| !n.starts_with("--")).map(PathBuf::from);
                if dir.is_some() {
                    args.next();
                }
                mode = Mode::MemoryTree(dir, false);
            }
            "--check" => {
                if let Mode::MemoryTree(_, c) = &mut mode {
                    *c = true;
                }
            }
            "--adopt" => {
                if let Mode::MemoryExport(a) = &mut mode {
                    *a = true;
                }
            }
            "--memory-import" => {
                let mut pairs = Vec::new();
                while let Some(n) = args.peek().filter(|n| !n.starts_with("--")) {
                    let (name, path) = n.split_once('=').ok_or_else(|| format!("--memory-import {n:?}: expected EXPORT=PATH"))?;
                    pairs.push((name.to_string(), PathBuf::from(path)));
                    args.next();
                }
                mode = Mode::MemoryImport(pairs);
            }
            "--hook" => mode = Mode::Hook,
            "--client" => {
                let n = args.next().ok_or("--client needs a name: claude, copilot, codex, gemini or opencode")?;
                hook_client = atlas::clients::Client::parse(&n)
                    .ok_or_else(|| format!("--client {n:?}: expected claude, copilot, codex, gemini or opencode"))?;
            }
            "--event" => hook_event = args.next().ok_or("--event needs an event name")?,
            "--statusline" => mode = Mode::StatusLine,
            "--project" => project = Some(args.next().ok_or("--project needs a name")?),
            "--profile" => profile = Some(args.next().ok_or("--profile needs a name: full, pull or slim")?),
            "--phrase" => phrases.push(args.next().ok_or("--phrase needs text")?),
            #[cfg(feature = "dev")]
            "--queries" => bench_opts.queries = Some(PathBuf::from(args.next().ok_or("--queries needs a file")?)),
            #[cfg(feature = "dev")]
            "--cold-runs" => {
                bench_opts.cold_runs =
                    args.next().and_then(|n| n.parse().ok()).filter(|n| *n >= 1).ok_or("--cold-runs needs a count of 1 or more")?
            }
            #[cfg(feature = "dev")]
            "--before" => {
                let exe = args.next().ok_or("--before needs EXE CONFIG")?;
                let cfg = args.next().ok_or("--before needs EXE CONFIG")?;
                bench_opts.before = Some((PathBuf::from(exe), PathBuf::from(cfg)));
            }
            #[cfg(feature = "dev")]
            "--bench" => {
                let runs = match args.peek() {
                    Some(n) if n.parse::<usize>().is_ok() => args.next().and_then(|n| n.parse().ok()).unwrap_or(200),
                    _ => 200,
                };
                mode = Mode::Bench(runs.max(10), bench::Opts::default());
            }
            "settings" => {
                let state = args.next().ok_or("settings needs on or off, then a setting (update)")?;
                let on = match state.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err(format!("settings {state:?}: expected on or off")),
                };
                let what = args.next().ok_or("settings needs a setting (update)")?;
                if what != "update" {
                    return Err(format!("settings: unknown setting {what:?} (known: update)"));
                }
                mode = Mode::Settings(on, what);
            }
            "--version" | "-V" => {
                println!("atlas {}", env!("CARGO_PKG_VERSION"));
                return Ok(ExitCode::SUCCESS);
            }
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    if let Mode::Recall(p) = &mut mode {
        *p = phrases;
    }
    let project = project.or_else(|| std::env::var(atlas::project::PROJECT_VAR).ok().filter(|p| !p.is_empty()));
    // A command hook's event names the session's folder, which picks the
    // project; it is read before the configuration for that reason.
    let hook_input = if matches!(mode, Mode::Hook) {
        let input = match hook_stdin {
            Some(i) => i,
            None => {
                if let Some(why) = atlas::server_check::hook_refusal(hook_client) {
                    return Ok(refused(&why));
                }
                let mut input = String::new();
                std::io::Read::read_to_string(&mut io::stdin(), &mut input).map_err(|e| e.to_string())?;
                input
            }
        };
        Some(atlas::json::parse(&input).map_err(|e| format!("hook input: {e}"))?)
    } else {
        None
    };
    let event_cwd =
        hook_input.as_ref().and_then(|v| v.get("cwd")).and_then(atlas::json::Value::as_str).filter(|c| !c.is_empty()).map(PathBuf::from);
    let cwd = event_cwd.or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    let mut graph = atlas::project::Graph::default();
    let mut offer_ctx: Option<atlas::claude_settings::OfferCtx> = None;
    let explicit = config.is_some() || std::env::var_os("ATLAS_CONFIG").is_some_and(|p| !p.is_empty());
    let config = config_path(config, !specs.is_empty());
    if let Some(cp) = config.as_ref().filter(|_| !explicit) {
        // The user's own configuration folder: the first run writes the
        // template there. A path given with --config or ATLAS_CONFIG is
        // never created.
        if ensure_config(cp)? {
            eprintln!("atlas: first run: wrote the configuration {} (edit it to add vaults and sources)", cp.display());
        }
    }
    let mut atlas_setup = AtlasSetup::default();
    let mut db_path = atlas::dirs::default_db();
    let mut bytes_per_token = atlas::tokens::DEFAULT_BYTES_PER_TOKEN;
    let mut code_spec: Option<atlas::config::CodeSpec> = None;
    let mut model_path: Option<PathBuf> = None;
    let mut embed_threads = atlas::config::DEFAULT_EMBED_THREADS;
    let mut loaded: Option<Config> = None;
    // The user configuration and the active project, for calibration.
    let mut calib_src: Option<(Config, Option<atlas::project::Active>)> = None;
    // Only the modes that calibrate or report it build a plan: never a hook.
    let calibrates = matches!(mode, Mode::Serve | Mode::Calibrate(_) | Mode::TokenReport { repeats: false, .. });
    if let Some(cp) = &config {
        let raw = Config::load(cp).map_err(|e| e.to_string())?;
        // The active project's own configuration over the user-level one
        // (unchanged for a configuration without projects).
        let r = atlas::project::resolve(&raw, &cwd, project.as_deref()).map_err(|e| e.to_string())?;
        // Once: the per-project offer state and routing switch move to the
        // user level (one stat when done).
        if let Err(e) = atlas::project::migrate_user_state(&raw) {
            eprintln!("atlas: moving the offer state and routing switch to the user level: {e}");
        }
        offer_ctx = Some(atlas::claude_settings::OfferCtx::new(&raw, &r.graph));
        if calibrates {
            calib_src = Some((raw.clone(), r.active.clone()));
        }
        let c = r.config;
        graph = r.graph;
        if let Some(d) = &c.db {
            db_path = d.clone();
        }
        let mut vs: Vec<(String, PathBuf)> = c.vaults.iter().map(|v| (v.name.clone(), v.path.clone())).collect();
        vs.append(&mut specs);
        specs = vs;
        atlas_setup = AtlasSetup::from_config(&c).map_err(|e| e.to_string())?;
        bytes_per_token = c.bytes_per_token.unwrap_or(bytes_per_token);
        code_spec = c.code.clone();
        model_path = c.semantic.as_ref().and_then(|s| s.model.clone());
        embed_threads = c.semantic.as_ref().and_then(|s| s.threads).unwrap_or(embed_threads).max(1);
        loaded = Some(c);
    }
    if let Some(d) = db {
        db_path = d;
    }
    if config.is_none() {
        // Watching is on unless a configuration turns it off.
        atlas_setup.watch = true;
    }
    let mut code = code_spec.as_ref().map(|c| atlas::code::CodeSetup::from_spec(c, &db_path, atlas_setup.watch));
    if let Some(c) = code.as_mut() {
        c.runq_root = loaded.as_ref().and_then(|l| l.orchestrate.as_ref()).and_then(|o| o.runq_root.clone());
    }
    let semantic_model = model_path.unwrap_or_else(|| atlas::models::semantic_model(loaded.as_ref(), &db_path));
    let models = atlas::models::Models::new(loaded.as_ref().and_then(|c| c.models.as_ref()), &db_path);
    let mut memory = atlas::memory::settings::Settings::from_config(loaded.as_ref(), &db_path).map_err(|e| e.to_string())?;
    if !graph.name.is_empty() {
        memory.graph = Some(std::sync::Arc::new(graph));
    }
    let setup = Setup { vaults: specs, db: db_path, atlas: atlas_setup, code, semantic_model, embed_threads, memory };
    let calib_plan = match (&calib_src, loaded.as_ref()) {
        (Some((raw, active)), Some(c)) => Some(atlas::calibrate::Plan::new(raw, c, active.as_ref(), &setup.db)),
        _ => None,
    };
    if profile.is_some() && !matches!(mode, Mode::Serve) {
        eprintln!("atlas: --profile only applies when serving; ignored here");
    }
    match mode {
        Mode::Setup => setup_mode(config.as_deref(), &setup, &models, loaded.as_ref()),
        Mode::Settings(on, what) => settings_mode(config.as_deref(), on, &what),
        Mode::Serve => {
            // The server's own log (atlas::serve_log): start, panics, exit.
            // Beside the database, made absolute first so that a relative
            // `--db` puts it beside that database, not in the client's cwd.
            let db = std::path::absolute(&setup.db).unwrap_or_else(|_| setup.db.clone());
            // An unknown profile name is refused before serving starts.
            let env = std::env::var("ATLAS_PROFILE").ok();
            let by_client = loaded.as_ref().and_then(|c| c.profiles.as_ref()).map(|p| p.by_client.clone()).unwrap_or_default();
            let selector = atlas::profile::Selector::new(profile.as_deref(), env.as_deref(), &by_client)?;
            if selector.slim_named() {
                eprintln!("{}", atlas::profile::SLIM_NOTE);
            }
            let log = atlas::serve_log::Log::new(atlas::serve_log::path_for(&db));
            log.start();
            log.install_panic_hook();
            // The marker `atlas --hook` finds this server's socket by, and
            // reads to tell the user when the server is gone. Logged, not
            // printed.
            // A child a hot swap started marks itself at the commit point
            // instead (#191, review M1 of #492).
            if !atlas::hot_swap::handed_over() {
                let _ = std::io::Write::write_fmt(&mut io::stderr(), format_args!("atlas live marker: {}\n", atlas::server_check::mark()));
            }
            match serve_mode(&setup, loaded.as_ref(), &models, calib_plan, selector, &log) {
                Ok((why, code)) => {
                    log.exit(why);
                    Ok(code)
                }
                // The log gets the code; the error's text goes to stderr only.
                Err(ServeFail { exit, text }) => {
                    log.exit(exit);
                    Err(text)
                }
            }
        }
        Mode::Sub(word, rest) => match word.as_str() {
            "run" => atlas::run::cli(rest, &setup.db, loaded.as_ref().and_then(|c| c.lean.as_ref())),
            "slice" => atlas::handles::cli(rest, &setup.db, loaded.as_ref().and_then(|c| c.lean.as_ref())),
            // atlas's own switch; every other form is the settings command.
            "settings" if rest.len() == 2 && matches!(rest[0].as_str(), "on" | "off") && rest[1] == "update" => {
                settings_mode(config.as_deref(), rest[0] == "on", "update")
            }
            "settings" => {
                atlas::claude_settings::cli(rest, config.as_deref(), &setup.db, setup.memory.user_state.as_deref(), project.as_deref())
            }
            "trust" => atlas::cpp_trust::cli(&rest, setup.code.as_ref()).map(|out| {
                print!("{out}");
                ExitCode::SUCCESS
            }),
            "queue" if atlas::trackers::plan::wants(&rest) => {
                // `queue plan --from-jql`: reads the tracker (#305).
                let settings = atlas::trackers::Settings::from_config(loaded.as_ref().and_then(|c| c.trackers.as_ref()))?;
                let env = |n: &str| std::env::var(n).ok();
                let ctx = atlas::trackers::Ctx {
                    settings: settings.as_ref(),
                    db: &setup.db,
                    lean: loaded.as_ref().and_then(|c| c.lean.as_ref()),
                    store: &setup.memory.store,
                    env: &env,
                };
                atlas::trackers::plan::cli(&rest[1..], &ctx, &atlas::pr_events::served(setup.memory.graph.as_deref()))
            }
            "queue" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let orch = atlas::orchestrate::resolve(loaded.as_ref().and_then(|c| c.orchestrate.as_ref()), None, None, |k| {
                    std::env::var(k).ok()
                });
                let code = atlas::queue::cli(&rest, &mut store, &orch, &atlas::pr_events::served(setup.memory.graph.as_deref()))?;
                // `queue done KEY` closes work: the tickets linked to KEY move to
                // done (project tracking sync), queued here and sent by a detached sender.
                if code == ExitCode::SUCCESS && rest.first().map(String::as_str) == Some("done") {
                    if let Some(key) = rest.get(1).filter(|k| atlas::trackers::sync::lane_of_queue_key(k).is_some()) {
                        let settings = atlas::trackers::Settings::from_config(loaded.as_ref().and_then(|c| c.trackers.as_ref()))?;
                        if let Some(s) = settings.as_ref().filter(|s| s.sync.is_some()) {
                            use atlas::trackers::sync::{lane_of_queue_key, queue_event, Event, Pending};
                            let lane = lane_of_queue_key(key).unwrap_or_default().to_string();
                            let p = Pending { lane, event: Event::Done, queue_key: Some(key.clone()), tickets: Vec::new() };
                            queue_event(s, &setup.memory.store, &p);
                        }
                    }
                }
                Ok(code)
            }
            "worktrees" => {
                let store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let orch = atlas::orchestrate::resolve(loaded.as_ref().and_then(|c| c.orchestrate.as_ref()), None, None, |k| {
                    std::env::var(k).ok()
                });
                let repos = setup.memory.graph.as_deref().map_or(&[][..], |g| &g.repos[..]);
                if rest.first().map(String::as_str) == Some("gc") {
                    print!("{}", atlas::worktree_gc::cli(&rest[1..], &store, &orch, repos, &setup.memory.worktrees)?);
                    return Ok(ExitCode::SUCCESS);
                }
                atlas::worktree_ledger::cli(&rest, &store, &orch, repos)
            }
            "ideas" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let mut ruling = |a: Vec<String>| {
                    let mut rules = setup.open()?;
                    atlas::records::cli("ruling", a, &mut rules, &setup.memory, config.as_deref())
                };
                atlas::ideas::cli::cli(&rest, &mut store, &setup.memory.store, &mut ruling)
            }
            "goal" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                atlas::goal::cli(&rest, &mut store)
            }
            "rules" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                atlas::memory::rules::cli(rest, &mut store)
            }
            "backlog" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let orch = atlas::orchestrate::resolve(loaded.as_ref().and_then(|c| c.orchestrate.as_ref()), None, None, |k| {
                    std::env::var(k).ok()
                });
                let s = atlas::backlog::Settings::from_config(loaded.as_ref().and_then(|c| c.backlog.as_ref()))?;
                atlas::backlog::cli(&rest, &mut store, Some(&setup.db), &s, &orch)
            }
            "pr-events" => {
                let mut store = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let s = atlas::pr_listen::Settings::from_config(loaded.as_ref().and_then(|c| c.pr_events.as_ref()))?;
                let graph = setup.memory.graph.as_deref();
                atlas::pr_listen::cli(
                    &rest,
                    &mut store,
                    &setup.memory.store,
                    &atlas::pr_events::served(graph),
                    &atlas::pr_events::forwarded(graph),
                    &s,
                )
            }
            "track" | "brief" => {
                let settings = atlas::trackers::Settings::from_config(loaded.as_ref().and_then(|c| c.trackers.as_ref()))?;
                let env = |n: &str| std::env::var(n).ok();
                let ctx = atlas::trackers::Ctx {
                    settings: settings.as_ref(),
                    db: &setup.db,
                    lean: loaded.as_ref().and_then(|c| c.lean.as_ref()),
                    store: &setup.memory.store,
                    env: &env,
                };
                if word == "brief" {
                    atlas::trackers::brief::cli(&rest, &ctx)
                } else {
                    atlas::trackers::cli(&rest, &ctx)
                }
            }
            "ruling" | "entry" => {
                let mut store = setup.open()?;
                atlas::records::cli(&word, rest, &mut store, &setup.memory, config.as_deref())
            }
            _ => {
                let mut store = setup.open()?;
                atlas::grammar::cli(rest, &mut store, config.as_deref(), &setup.db)
            }
        },
        Mode::Hook => {
            // A command hook: the event JSON on stdin, the answer on stdout.
            let raw = hook_input.unwrap_or(atlas::json::Value::Null);
            // Another client's event in Claude Code's shape, and every answer
            // back in the client's (`atlas::clients`).
            let v = hook_client.input(raw.clone(), &hook_event);
            let ev = atlas::hooks::HookEvent::from_value(&v);
            let shaped = std::sync::Arc::new((raw, v));
            let to_client = {
                let shaped = shaped.clone();
                move |out: String| hook_client.output(&shaped.0, &shaped.1, &out)
            };
            // A store a newer atlas made is told to the user and the model (a
            // failing command hook shows only in verbose mode). The notice
            // belongs to this process, and each `--hook` run is its own: the
            // other events come here only when no running server's socket
            // answers them (`atlas::hook_socket`), so a session is told once
            // per SessionStart, but on every event while its server has no
            // socket.
            let refuse = |e: atlas::Error| -> Result<ExitCode, String> {
                print!("{}", to_client(atlas::hooks::RefusalNotice::default().answer(&e, &ev)));
                let _ = std::io::Write::flush(&mut std::io::stdout());
                Ok(ExitCode::SUCCESS)
            };
            // The index store first, read only: the hook's token log and
            // reports write to it, and nothing may once a newer atlas made it.
            // The budget counts from the process's start; past it (and a
            // short grace) the process answers the overrun line and exits 0,
            // whatever is still running.
            // Whether the answer is out: whoever prints holds it while
            // printing, so the other never exits before the answer is
            // flushed or prints a second one (review N1 of #329).
            let answered = std::sync::Arc::new(std::sync::Mutex::new(false));
            // Its phases name what was slow in an overrun's answer (#416).
            atlas::hook_gate::begin("command", &format!("{} {}", ev.event, ev.tool_name));
            atlas::hook_gate::phase("open");
            if atlas::hook_budget::enforced() {
                let limit = atlas::hook_budget::for_event(setup.memory.hook_budget, &ev.event);
                let (done, overrun, to_client) = (answered.clone(), ev.clone(), to_client.clone());
                let due = atlas::hook_budget::process_start() + limit + std::time::Duration::from_millis(250);
                let _ = std::thread::Builder::new().name("atlas-hook-watch".into()).spawn(move || {
                    std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
                    // Answered already: the work after the answer is cut
                    // (Claude Code waits for the process, not only its answer).
                    let mut done = done.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !*done {
                        let answer = atlas::hooks::overrun_answer_for(&overrun, limit, "command", atlas::hook_budget::process_start());
                        print!("{}", to_client(answer));
                        *done = true;
                    }
                    let _ = std::io::Write::flush(&mut std::io::stdout());
                    std::process::exit(0);
                });
            }
            // Tests: a hook that stalls past its budget (the watchdog's test).
            // Only with the `test-seams` feature, never in a shipped build
            // (review N2 of #329).
            #[cfg(feature = "test-seams")]
            if let Some(ms) = std::env::var("ATLAS_TEST_HOOK_STALL_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            let timings = atlas::hook_budget::timings_on();
            let t_setup = atlas::hook_budget::ms_since(atlas::hook_budget::process_start());
            let t_open = std::time::Instant::now();
            if let Some(e) = atlas::store::index_skew(&setup.db).into_iter().next() {
                return refuse(e);
            }
            let mut h = match atlas::hooks::Hooks::open(setup.memory.clone()) {
                Ok(h) => h,
                Err(e) if e.is_store_too_new() => return refuse(e),
                Err(e) => return Err(e.to_string()),
            };
            h.detect_offer_paths();
            h.set_command_hook();
            if hook_client != atlas::clients::Client::Claude {
                h.set_other_client();
            }
            // An ignored value is named once a session, at SessionStart, not
            // on every hook event.
            let (unattended, note) = atlas::claude_settings::unattended_decision(|k| std::env::var(k).ok());
            if let Some(note) = note.filter(|_| ev.event == "SessionStart") {
                eprintln!("{note}");
            }
            h.set_unattended(unattended);
            // SessionStart's first-run project offer needs the configuration file
            // (to add to) and the folders it already indexes.
            if let Some(c) = loaded.as_ref() {
                h.set_offer_paths(atlas::claude_settings::Paths::detect_in(
                    config.as_deref(),
                    &setup.db,
                    setup.memory.user_state.as_deref(),
                ));
                h.set_project_roots(Some(atlas::claude_settings::configured_roots(c)));
                h.set_offer_ctx(offer_ctx.clone());
            }
            h.set_roots(ref_roots(&setup));
            if let Some(code) = &setup.code {
                let ask: Vec<(String, std::path::PathBuf)> =
                    code.roots.iter().filter(|r| r.cpp == atlas::config::CppTrust::Ask).map(|r| (r.name.clone(), r.root.clone())).collect();
                if !ask.is_empty() {
                    h.set_cpp_ask(code.dir.clone(), ask);
                }
            }
            if timings {
                eprintln!("atlas hook timings --hook: setup={t_setup:.1} open={:.1}", atlas::hook_budget::ms_since(t_open));
            }
            // The budget counts from the process's start.
            let mut a = h.handle_from(&ev, atlas::hook_budget::process_start());
            atlas::hook_gate::end();
            if !ev.tool_use {
                let outcome =
                    if a.deny.is_some() || a.block.is_some() { atlas::hook_gate::Outcome::Deny } else { atlas::hook_gate::Outcome::Pass };
                h.log_gate(atlas::hook_gate::row(
                    &ev.event,
                    &ev.tool_name,
                    !ev.agent_id.is_empty(),
                    atlas::hook_budget::process_start(),
                    h.budget_phases(),
                    outcome,
                ));
            }
            // The update notice (issue #190): a line the user sees, never the
            // model's context, once per version. Local files only: the
            // server's check fetched what it says. A session with no user
            // does not spend it.
            if ev.event == "SessionStart" && !unattended {
                let p = atlas::update::policy(loaded.as_ref().and_then(|c| c.update.as_ref()));
                if let Some(b) = atlas::update::banner_once(&update_state_dir(&setup), &p) {
                    a.system_message = b;
                }
            }
            let t_out = std::time::Instant::now();
            {
                let mut done = answered.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if *done {
                    // The watchdog answered; it exits the process.
                    drop(done);
                    loop {
                        std::thread::park();
                    }
                }
                print!("{}", to_client(a.to_json(&ev.event)));
                let _ = std::io::Write::flush(&mut std::io::stdout());
                *done = true;
            }
            if timings {
                let answered = atlas::hook_budget::ms_since(atlas::hook_budget::process_start());
                eprintln!("atlas hook timings --hook: output={:.1} answered={answered:.1}", atlas::hook_budget::ms_since(t_out));
            }
            h.after_command_hook();
            h.file_ideas();
            h.index_transcripts();
            Ok(ExitCode::SUCCESS)
        }
        Mode::StatusLine => {
            // Claude Code's status line JSON on stdin is read and not used.
            // The state file only: no network, no store.
            // Its `session_id` names the session, so the reconnect notice
            // shows only while that session's own server is older than the
            // binary on disk.
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut io::stdin(), &mut sink);
            let session = atlas::json::parse_bytes(&sink)
                .ok()
                .and_then(|v| v.get("session_id").and_then(atlas::json::Value::as_str).map(str::to_string));
            let p = atlas::update::policy(loaded.as_ref().and_then(|c| c.update.as_ref()));
            if let Some(b) = atlas::update::badge(&update_state_dir(&setup), &p, session.as_deref()) {
                println!("{b}");
            }
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "dev")]
        Mode::RecallScores(file) => {
            measure::recall_scores(&setup, &file, runs)?;
            Ok(ExitCode::SUCCESS)
        }
        Mode::MemoryCheck => {
            let m = &setup.memory;
            let store = atlas::memory::MemoryStore::open(&m.store).map_err(|e| e.to_string())?;
            let t0 = std::time::Instant::now();
            let r = atlas::memory::check::check(&store, &m.exports, m.export_dir.as_deref(), true).map_err(|e| e.to_string())?;
            println!(
                "memory check: {} records, {} versions, {} copy lines, {} export files compared, {} problems ({:.0} ms)",
                r.records,
                r.versions,
                r.copy_lines,
                r.files,
                r.problems.len(),
                t0.elapsed().as_secs_f64() * 1e3
            );
            for p in &r.problems {
                println!("{p}");
            }
            for w in &r.warnings {
                println!("warning: {w}");
            }
            Ok(if r.ok() { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Mode::MemorySnapshot => {
            let m = &setup.memory;
            let store = atlas::memory::MemoryStore::open(&m.store).map_err(|e| e.to_string())?;
            let Some(s) = atlas::memory::check::snapshot(&store, &m.snapshot_dir, m.snapshot_cap).map_err(|e| e.to_string())? else {
                println!("snapshot skipped: another session kept writing during three tries; run it again");
                return Ok(ExitCode::from(1));
            };
            println!(
                "snapshot {} ({} bytes, {} records verified); {} older folded into the archive",
                s.path.display(),
                s.bytes,
                s.records,
                s.rolled.len()
            );
            for f in &s.rolled {
                println!("folded {}: {} versions, {} new to the archive", f.snapshot.display(), f.versions, f.added);
            }
            Ok(ExitCode::SUCCESS)
        }
        Mode::MemoryAsOf(key, time) => {
            let m = &setup.memory;
            let store = m.store.exists().then_some(m.store.as_path());
            let sources = atlas::memory::archive::sources(&m.snapshot_dir, store).map_err(|e| e.to_string())?;
            match atlas::memory::archive::as_of(&sources, &key, &time).map_err(|e| e.to_string())? {
                None => {
                    println!("{key}: no version at or before {time} in {} sources", sources.len());
                    Ok(ExitCode::from(1))
                }
                Some(a) => {
                    let sup = a.superseded.as_ref().map_or(String::new(), |(by, t)| format!(", superseded {t} by {by}"));
                    println!(
                        "{} v{} written {} ({} {}{sup})\nsha {}\n{}\n{}{}",
                        a.key, a.seq, a.time, a.kind, a.scope, a.sha, a.title, a.meta, a.body
                    );
                    Ok(ExitCode::SUCCESS)
                }
            }
        }
        Mode::MemoryExport(adopt) => {
            let m = &setup.memory;
            let dir = m.export_dir.as_ref().ok_or("memory.export_dir is not configured")?;
            let store = atlas::memory::MemoryStore::open(&m.store).map_err(|e| e.to_string())?;
            let mut refused = 0;
            for spec in &m.exports {
                let t0 = std::time::Instant::now();
                let r = atlas::memory::export::write(&store, spec, dir, adopt).map_err(|e| e.to_string())?;
                println!(
                    "{}: {} written, {} unchanged, {} refused ({:.1} ms)",
                    spec.name,
                    r.written.len(),
                    r.unchanged,
                    r.refused.len(),
                    t0.elapsed().as_secs_f64() * 1e3
                );
                for (p, why) in &r.refused {
                    println!("refused {}: {why}", p.display());
                }
                refused += r.refused.len();
            }
            Ok(if refused == 0 { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Mode::MemoryTree(dir, check_only) => memory_tree(&setup, dir, check_only),
        Mode::MemoryImport(pairs) => {
            let m = &setup.memory;
            let mut store = atlas::memory::MemoryStore::open(&m.store).map_err(|e| e.to_string())?;
            let existing: i64 = store.counts().map_err(|e| e.to_string())?.iter().map(|(_, n)| n).sum();
            if existing > 0 {
                return Err(format!("the store {} already holds {existing} records; import only into an empty store", m.store.display()));
            }
            let t0 = std::time::Instant::now();
            let mut w = store.writer().map_err(|e| e.to_string())?;
            let mut reports = Vec::new();
            for (name, path) in &pairs {
                let spec =
                    m.exports.iter().find(|e| &e.name == name).ok_or_else(|| format!("no export named {name:?} in memory.exports"))?;
                reports
                    .push(atlas::memory::import::import(&mut w, spec, path, "atlas --memory-import").map_err(|e| format!("{name}: {e}"))?);
            }
            w.commit().map_err(|e| e.to_string())?;
            for r in &reports {
                let kinds: Vec<String> = r.kinds.iter().map(|(k, n)| format!("{k} {n}")).collect();
                println!("{}: {} bytes, {} lines: {}", r.export, r.bytes, r.lines, kinds.join(", "));
            }
            println!("imported in {:.0} ms", t0.elapsed().as_secs_f64() * 1e3);
            Ok(ExitCode::SUCCESS)
        }
        Mode::Rescan => {
            let mut store = setup.open()?;
            let v = store.rescan().map_err(|e| e.to_string())?;
            let s = store.rescan_sources(None).map_err(|e| e.to_string())?;
            let m = store.take_memory_sync_reports();
            println!("{}", atlas::json!({"vaults": v, "sources": s, "memory": m}));
            Ok(ExitCode::SUCCESS)
        }
        Mode::Recall(extra) => {
            let mut store = setup.open()?;
            store.rescan().map_err(|e| e.to_string())?;
            store.rescan_sources(None).map_err(|e| e.to_string())?;
            let r = atlas::recall::check(&store, &extra).map_err(|e| e.to_string())?;
            println!(
                "recall: {} documents, {} identifier occurrences ({} distinct), {} phrases ({} document hits)",
                r.docs, r.id_occurrences, r.ids, r.phrases, r.phrase_hits
            );
            for m in &r.id_misses {
                println!("id miss ({}): {} at {}:{}:{}", m.stage, m.id, m.source, m.path, m.line);
            }
            for m in &r.phrase_misses {
                println!("phrase miss: {:?} in {}:{}", m.phrase, m.source, m.path);
            }
            println!("misses: {} identifier, {} phrase", r.id_misses.len(), r.phrase_misses.len());
            let mut complete = r.complete();
            // The whole-corpus check: id-shaped tokens in a defining
            // position that no configured pattern indexes.
            let grammar = atlas::grammar::recall_check(&store).map_err(|e| e.to_string())?;
            for line in &grammar {
                println!("grammar: {line}");
            }
            complete &= grammar.is_empty();
            // The memory store against the files it was imported from: every
            // item or memory file it does not hold as the source has it.
            let roots: Vec<(String, PathBuf)> = store.sources().iter().map(|s| (s.name.clone(), s.root.clone())).collect();
            let targets = atlas::memory::sync::targets(&setup.memory, &roots);
            if !targets.is_empty() {
                let mem = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let drift = atlas::memory::sync::drift(&mem, &targets).map_err(|e| e.to_string())?;
                for d in &drift {
                    println!("memory drift: {d}");
                }
                println!("memory drift: {} source items not in the store as the source has them", drift.len());
                complete &= drift.is_empty();
            }
            if let Some(code) = &setup.code {
                let c = atlas::recall::code_check(store.conn(), &code.roots).map_err(|e| e.to_string())?;
                println!(
                    "code recall: {} rust and {} wgsl files, {} definitions by grep ({} more in comments or strings): {} indexed, {} from the line scan only, {} missing",
                    c.files.0,
                    c.files.1,
                    c.truth,
                    c.excluded,
                    c.indexed,
                    c.scan_only,
                    c.misses.iter().filter(|m| m.lang == "rust" || m.lang == "wgsl").count()
                );
                for l in &c.langs {
                    // The share a language server gave, when one did.
                    let lsp = if l.lsp > 0 { format!(" ({} by a language server)", l.lsp) } else { String::new() };
                    println!(
                        "code recall {}: {} files, {} definitions by grep ({} more in comments or strings): {} indexed{lsp}, {} from the scanner only, {} missing",
                        l.lang, l.files, l.truth, l.excluded, l.indexed, l.scan_only, l.missing
                    );
                }
                for m in &c.misses {
                    println!("code miss: {} {} at {}:{}:{}", m.keyword, m.name, m.root, m.path, m.line);
                }
                if !c.unindexed.is_empty() {
                    println!("code recall: not indexed yet, not checked: {} (run atlas --code-index)", c.unindexed.join(", "));
                }
                complete &= c.misses.is_empty();
            }
            Ok(if complete { ExitCode::SUCCESS } else { ExitCode::from(1) })
        }
        Mode::HookReport { transcripts, since, rows, tune } => {
            hook_report(&setup, transcripts.as_deref(), &since, rows, tune)?;
            Ok(ExitCode::SUCCESS)
        }
        Mode::CompactReport { transcripts, since, rows, sweep } => {
            let dir = transcripts.ok_or("--compact-report needs --transcripts DIR")?;
            compact_report(&setup, &dir, &since, rows, &sweep, bytes_per_token)?;
            Ok(ExitCode::SUCCESS)
        }
        Mode::Calibrate(audit) => {
            let plan = calib_plan.ok_or("atlas --calibrate needs a configuration")??;
            let _lock = atlas::fsio::FileLock::acquire_within(&plan.lock_target(), std::time::Duration::ZERO)
                .map_err(|_| "another atlas process is calibrating this store; run it again when that has finished".to_string())?;
            let conn = atlas::calibrate::open(&plan.db)?;
            let why = atlas::calibrate::stale(&conn, &plan)?.unwrap_or_else(|| "by hand".into());
            match &plan.projects {
                Some(p) => {
                    eprintln!("calibrating ({why}): transcripts in {}, skipping folders that match {}", p.display(), plan.skips.join(", "))
                }
                None => eprintln!("calibrating ({why}): no home folder, so no Claude Code transcripts to read"),
            }
            let mut file = match &audit {
                Some(p) => Some(std::io::BufWriter::new(std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?)),
                None => None,
            };
            let o = atlas::calibrate::run(&plan, &conn, &mut |m| eprintln!("{m}"), file.as_mut().map(|f| f as &mut dyn std::io::Write))?;
            drop(file);
            println!("{}", atlas::calibrate::summary(&o));
            let side = atlas::baseline::AtlasSide::read(&conn).map_err(|e| e.to_string())?;
            print_measured(o.kept.as_ref().unwrap_or(&o.baseline), None, &side, Some(&plan));
            println!("ledger ratio per answer (rule-based, not a bound; grep + read counterfactual / returned): {:.1}x", side.ledger());
            Ok(ExitCode::SUCCESS)
        }
        Mode::TokenReport { repeats: true, since, .. } => {
            let conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
            let rows = atlas::compact::repeats(&conn, &since, 20).map_err(|e| e.to_string())?;
            let when = if since.is_empty() { "ever".to_string() } else { format!("since {since}") };
            if rows.is_empty() {
                println!("post-compaction repeats {when}: none logged");
            } else {
                println!("post-compaction repeats {when}, most first (misses / changed / unstamped)");
                for r in &rows {
                    println!("{}\t{}\t{}\t{}", r.misses, r.changed, r.unstamped, r.sig);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Mode::TokenReport { tsv, verbose, transcripts, .. } => {
            let conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
            // A background calibration may be writing; its first read may add
            // columns, and open_raw's handler waits for it.
            let (mut by_tool, mut by_day) = atlas::tokens::report(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            let mut by_day_net =
                atlas::tokens::report_days_without(&conn, bytes_per_token, &atlas::token_report::NOT_IN_DAYS).map_err(|e| e.to_string())?;
            // Hook rows are credited by hit (#217), by the verdict
            // --hook-report gives, bounded to the ledger's last row. A
            // settled transcript's verdicts are stored (#348), so they hold
            // memory as it was when they were judged, not as it is now;
            // they are judged again when the judge or the transcript changes.
            // The credits not in token_log's columns, with where each was
            // put into context: their re-read is priced as the cost's (#294).
            let mut credits = atlas::token_cost::Credits::default();
            let hook_hits = if setup.memory.store.is_file() {
                let mem = atlas::memory::MemoryStore::open(&setup.memory.store).map_err(|e| e.to_string())?;
                let until: String =
                    conn.query_row("SELECT ifnull(MAX(time), '') FROM token_log", [], |r| r.get(0)).map_err(|e| e.to_string())?;
                let mut judge = atlas::hook_hits::Judge::new(&mem, &setup.memory.exports).until(&until);
                let credit = atlas::hook_hits::hit_credit(&conn, &mut judge).map_err(|e| e.to_string())?;
                atlas::tokens::add_hook_credit(&mut by_tool, &credit.by, false, bytes_per_token);
                atlas::tokens::add_hook_credit(&mut by_day, &credit.by, true, bytes_per_token);
                atlas::tokens::add_hook_credit(&mut by_day_net, &credit.by, true, bytes_per_token);
                credits.hits = credit.at;
                Some((credit.injected, credit.hits))
            } else {
                None
            };
            // Routed Reads are credited as judged (E4): the output each
            // replaced less the later Reads of the file in its transcript
            // (read only); a row logged before that is credited 0.
            let read_credit = atlas::tokens::read_credit(&conn).map_err(|e| e.to_string())?;
            atlas::tokens::add_hook_credit(&mut by_tool, &read_credit.by, false, bytes_per_token);
            atlas::tokens::add_hook_credit(&mut by_day, &read_credit.by, true, bytes_per_token);
            atlas::tokens::add_hook_credit(&mut by_day_net, &read_credit.by, true, bytes_per_token);
            let side = atlas::baseline::AtlasSide::read(&conn).map_err(|e| e.to_string())?;
            let latest = atlas::baseline::latest(&conn).map_err(|e| e.to_string())?;
            let brief = atlas::tokens::brief_report(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            // The brief as read before atlas (#219): the rulebook's path
            // text in the pre-atlas transcripts' reads; the file is not opened.
            let measured = match &setup.memory.brief_reference {
                Some(p) => atlas::tokens::brief_measured(&conn, p, bytes_per_token).map_err(|e| e.to_string())?,
                None => None,
            };
            // What the recall hooks inject, judged against the brief row.
            let inject = atlas::tokens::inject_report(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            let matched = atlas::tokens::brief_vs_inject(&conn, bytes_per_token, measured.as_ref()).map_err(|e| e.to_string())?;
            let select = atlas::tokens::select_report(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            // Compactions, as SessionStart(compact) saw them, and the
            // lookups made again after one.
            let compact = atlas::compact::totals(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            // What atlas itself costs (#227): the store, and the
            // transcripts when given (read only).
            credits.reads = read_credit.rows.clone();
            // Net counts the rulebook only as measured, never its file size,
            // and less the recall-by-record credit that may read the same
            // rulebook windows; the counterfactual compaction counts it alike.
            let recall_records = atlas::tokens::recall_records_credit(&conn, bytes_per_token).map_err(|e| e.to_string())?;
            credits.rulebook = atlas::token_cost::rulebook_net(matched.as_ref(), recall_records);
            let mut cost =
                atlas::token_cost::measure_with(&conn, bytes_per_token, transcripts.as_deref(), &credits).map_err(|e| e.to_string())?;
            cost.credit_rulebook(matched.as_ref(), recall_records);
            let inputs = atlas::token_report::Inputs {
                bytes_per_token,
                baseline: latest.as_ref().map(|(when, b)| (when.as_str(), b)),
                side: &side,
                fingerprint: calib_plan.as_ref().and_then(|p| p.as_ref().ok()).map(|p| p.fingerprint.as_str()),
                by_tool: &by_tool,
                by_day: &by_day,
                by_day_net: &by_day_net,
                brief: brief.as_ref(),
                measured: measured.as_ref(),
                inject: inject.as_ref(),
                matched: matched.as_ref(),
                select: &select,
                compact: compact.as_ref(),
                hook_hits,
                read_credit: Some(&read_credit),
                cost: Some(&cost),
            };
            print!(
                "{}",
                if tsv {
                    atlas::token_report::tsv(&inputs)
                } else if verbose {
                    atlas::token_report::human(&inputs)
                } else {
                    atlas::token_report::summary(&inputs)
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        Mode::MissesWeek(since) => {
            let since = if since.is_empty() {
                atlas::store::utc(std::time::SystemTime::now() - std::time::Duration::from_secs(7 * 86_400))
            } else {
                since
            };
            let conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
            let (misses, keys) = atlas::tokens::weekly_misses(&conn, &since, bytes_per_token).map_err(|e| e.to_string())?;
            println!("weekly misses pass since {since}: the open misses seen most, then the injected keys that cost the most");
            for (title, rows) in [("missed (report_miss, open)", misses), ("injected (hook_inject)", keys)] {
                println!("{title}\ttimes\ttokens\tlast\tquery or key");
                if rows.is_empty() {
                    println!("none");
                }
                for r in rows {
                    println!(
                        "{}\t{}\t{:.0}\t{}\t{}",
                        r.what,
                        r.count,
                        r.tokens,
                        r.last.get(..16).unwrap_or(&r.last),
                        r.query.replace(['\t', '\n'], " ")
                    );
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Mode::EmbedCheck(dir) => {
            measure::embed_check(&setup, &dir, &setup.semantic_model)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "dev")]
        Mode::Judge(file) => {
            measure::judge(&setup, &file, &modes, runs)?;
            Ok(ExitCode::SUCCESS)
        }
        #[cfg(feature = "dev")]
        Mode::SymbolBench(file) => {
            measure::symbol_bench(&setup, &file, runs)?;
            Ok(ExitCode::SUCCESS)
        }
        Mode::Embed(threads) => {
            let mut store = setup.open()?;
            store.rescan().map_err(|e| e.to_string())?;
            store.rescan_sources(None).map_err(|e| e.to_string())?;
            drop(store);
            let t0 = std::time::Instant::now();
            let model = atlas::embed::Model::load(&setup.semantic_model).map_err(|e| e.to_string())?;
            let load_ms = t0.elapsed().as_secs_f64() * 1e3;
            let threads = if threads == 0 { setup.embed_threads } else { threads };
            let mut conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
            let pending = atlas::semantic::missing(&conn, &model.id).map_err(|e| e.to_string())?;
            let (unsplit, _) = atlas::semantic::windows_pending(&conn, &model.id).map_err(|e| e.to_string())?;
            let t1 = std::time::Instant::now();
            let mut done = atlas::semantic::Progress::default();
            let mut sections_s = None;
            loop {
                let p = atlas::semantic::embed_pending(&mut conn, &model, 512, threads).map_err(|e| e.to_string())?;
                if p.total() == 0 {
                    break;
                }
                if p.sections == 0 && sections_s.is_none() {
                    sections_s = Some(t1.elapsed().as_secs_f64());
                }
                done.sections += p.sections;
                done.split += p.split;
                done.windows += p.windows;
            }
            let all_s = t1.elapsed().as_secs_f64();
            let pruned = atlas::semantic::prune(&conn, &model.id).map_err(|e| e.to_string())?;
            let (left, wleft) = atlas::semantic::windows_pending(&conn, &model.id).map_err(|e| e.to_string())?;
            let missing = atlas::semantic::missing(&conn, &model.id).map_err(|e| e.to_string())?;
            println!(
                "model {} ({:?}, {} MB of weights) loaded in {load_ms:.0} ms; {pending} sections pending, {} embedded on {threads} threads in {:.1} s; {unsplit} sections to split, {} split, {} windows embedded, {all_s:.1} s in all; {pruned} stale vectors pruned; now {missing} missing, {} windows pending (sections not yet split counted as one)",
                model.id,
                model.isa,
                model.weight_bytes() >> 20,
                done.sections,
                sections_s.unwrap_or(all_s),
                done.split,
                done.windows,
                left + wleft
            );
            Ok(ExitCode::SUCCESS)
        }
        Mode::CodeIndex(names) => {
            let code = setup.code.as_ref().ok_or("no code roots are configured (config key \"code\")")?;
            let rust = match &scip_file {
                Some(f) => atlas::code_index::RustSource::File(f.clone()),
                None => match atlas::code_index::find_rust_analyzer(code.rust_analyzer.as_deref()) {
                    Ok(p) => atlas::code_index::RustSource::Analyzer(p),
                    Err(why) => atlas::code_index::RustSource::ScanOnly(why),
                },
            };
            // Opening the store brings the schema up to date first.
            drop(setup.open()?);
            let mut conn = atlas::store::open_raw(&setup.db).map_err(|e| e.to_string())?;
            let holder = format!("pid {} (--code-index)", std::process::id());
            if !atlas::code_index::take_lease(&mut conn, &holder, code.timeout * 2).map_err(|e| e.to_string())? {
                return Err("another atlas process is indexing code now".into());
            }
            let mut result = Ok(ExitCode::SUCCESS);
            for r in code.roots.iter().filter(|r| names.is_empty() || names.contains(&r.name)) {
                match atlas::code_index::index_root(code, &mut conn, r, &rust) {
                    Ok(rep) => {
                        println!(
                        "{}: {} | ra {} | scip {} bytes, decode {:.1} ms, {} bytes in memory, {} docs {} occurrences {} symbols | rows: {} | wrote {} in {:.0} ms | total {:.0} ms",
                        rep.root,
                        rep.rust,
                        rep.ra.as_ref().map_or("-".to_string(), |x| format!("{:.1} s exit {}{}", x.seconds, x.code.map_or_else(|| "none".to_string(), |c| c.to_string()), if x.timed_out { " timed out" } else { "" })),
                        rep.scip_bytes,
                        rep.decode_ms,
                        rep.decode_mem,
                        rep.scip_counts.0,
                        rep.scip_counts.1,
                        rep.scip_counts.2,
                        rep.rows,
                        rep.write,
                        rep.write_ms,
                        rep.total_ms
                        );
                        for (unit, x) in &rep.runs {
                            println!(
                                "{}: {unit}: indexer {:.1} s exit {}{}",
                                rep.root,
                                x.seconds,
                                x.code.map_or_else(|| "none".to_string(), |c| c.to_string()),
                                if x.timed_out { " timed out" } else { "" }
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("{}: {e}", r.name);
                        result = Ok(ExitCode::FAILURE);
                    }
                }
            }
            let _ = atlas::code_index::release_lease(&conn, &holder);
            result
        }
        #[cfg(feature = "dev")]
        Mode::Bench(runs, _opts) => {
            bench_opts.bytes_per_token = bytes_per_token;
            bench::run(&setup, runs, &bench_opts)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The measured-ratio line of a baseline: the ratio with what it was
/// measured from, or, with too little history, why there is none and when it
/// runs again; then, judged against `plan`, whether it is stale.
fn print_measured(
    b: &atlas::baseline::Baseline,
    when: Option<&str>,
    side: &atlas::baseline::AtlasSide,
    plan: Option<&atlas::calibrate::Plan>,
) {
    print!("{}", atlas::token_report::measured_tsv(b, when, side, plan.map(|p| p.fingerprint.as_str())));
}

/// The release check before the server starts: see [`atlas::update`].
/// `Some(code)` when a newer release was swapped in and has served the
/// session (its exit code is this process's); `None` to serve from this
/// binary.
fn update_at_start(c: Option<&Config>, setup: &Setup, models: &atlas::models::Models, gate: &atlas::update::SwapGate) -> Option<ExitCode> {
    use atlas::update::{self, Outcome};
    if std::env::var_os(update::UPDATED_ENV).is_some() {
        return None;
    }
    let u = updater(c, setup, models, gate)?;
    let (state_dir, notify) = (u.state_dir.clone(), u.notify);
    let exe = u.exe.clone();
    // A check that installs nothing (pinned, or updates off: only the
    // notice) never holds up the start.
    let cap = if u.install && u.pin.is_none() { update::DEFAULT_CAP } else { std::time::Duration::ZERO };
    // A refusal or failure is a miss, recorded through its own store
    // connection (the server's is not open yet, or is busy).
    let (vaults, db, atlas_setup) = (setup.vaults.clone(), setup.db.clone(), setup.atlas.clone());
    let url = u.url.clone();
    let record = move |o: &Outcome| {
        let Some(m) = o.miss() else { return };
        eprintln!("atlas: update: {m} (starting the installed version)");
        let logged = Vaults::new(&vaults)
            .map_err(|e| e.to_string())
            .and_then(|v| Store::open_with(&db, v, atlas_setup.clone()).map_err(|e| e.to_string()))
            .and_then(|mut s| {
                s.report_miss("update", &url, m, "", "release check at session start (fail open)", "atlas-update")
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = logged {
            eprintln!("atlas: update: could not record the miss: {e}");
        }
    };
    let record_late = record.clone();
    // A swap past the cap: this server keeps running the old binary, so
    // its user is told to reconnect, as after a live check's swap.
    let plugin = update::installed_plugin_version(&exe);
    let late = move |o: Outcome| match &o {
        Outcome::Swapped { to, .. } if notify => update::tell_reconnect(&state_dir, to, plugin.as_deref()),
        _ => record_late(&o),
    };
    match update::run_capped(u, cap, late) {
        Some(Outcome::Swapped { from, to }) => {
            eprintln!("atlas: updated {from} -> {to}");
            match update::reexec(&exe) {
                Ok(st) => return Some(ExitCode::from(st.code().unwrap_or(1).clamp(0, 255) as u8)),
                Err(e) => eprintln!("atlas: update: cannot start {to}: {e}; serving {from} this session"),
            }
        }
        Some(o) => record(&o),
        None if cap.is_zero() => {}
        None => eprintln!(
            "atlas: update: the release check is still running; starting the installed version (a newer one takes effect next start)"
        ),
    }
    None
}

/// Where the release check keeps its state ([`atlas::update::STATE_FILE`]).
fn update_state_dir(setup: &Setup) -> PathBuf {
    atlas::dirs::data_dir().map(|d| d.join("update")).unwrap_or_else(|| setup.db.with_file_name("update"))
}

/// The release check for this binary and configuration, or `None` when
/// none runs: a build from source (it never replaces itself and makes no
/// network call), a platform releases do not cover, or updates and the
/// notice both off (`update.enabled: false` or a pin, with
/// `update.notify: false`).
fn updater(
    c: Option<&Config>,
    setup: &Setup,
    models: &atlas::models::Models,
    gate: &atlas::update::SwapGate,
) -> Option<atlas::update::Updater> {
    use atlas::update;
    if !update::release_build() {
        return None;
    }
    let spec = c.and_then(|c| c.update.as_ref());
    let p = update::policy(spec);
    if !(p.install && p.pin.is_none()) && !p.notify {
        return None;
    }
    Some(update::Updater {
        url: spec.and_then(|s| s.url.clone()).unwrap_or_else(|| update::DEFAULT_URL.into()),
        exe: std::env::current_exe().ok()?,
        state_dir: update_state_dir(setup),
        curl: models.curl.clone(),
        key: update::trusted_key(),
        current: update::version().into(),
        target: update::target()?.into(),
        pin: p.pin,
        check_every: update::CHECK_EVERY,
        max_time: 60,
        install: p.install,
        notify: p.notify,
        live: false,
        gate: gate.clone(),
    })
}

/// `atlas settings on|off update`: sets `update.enabled` in the
/// configuration file (rewritten as formatted JSON).
fn settings_mode(config: Option<&std::path::Path>, on: bool, what: &str) -> Result<ExitCode, String> {
    let cp = config.ok_or("no configuration file to change (pass --config PATH)")?;
    // The whole file is rewritten from this read. No backup here, as before.
    let _held = atlas::fsio::FileLock::acquire(cp)?;
    let text = std::fs::read_to_string(cp).map_err(|e| format!("{}: {e}", cp.display()))?;
    let mut v = atlas::json::parse(&text).map_err(|e| format!("{}: {e}", cp.display()))?;
    let top = v.as_object_mut().ok_or_else(|| format!("{}: not a JSON object", cp.display()))?;
    let entry = top.entry_or_null(what);
    if !entry.is_object() {
        *entry = atlas::json::Value::Object(atlas::json::Map::new());
    }
    entry.as_object_mut().expect("just made an object").insert("enabled".into(), atlas::json::Value::Bool(on));
    let out = atlas::json::to_string_pretty(&v) + "\n";
    // Checked before writing: the result must still load.
    atlas::fsio::replace_atomic(cp, out.as_bytes()).map_err(|e| format!("{}: {e}", cp.display()))?;
    Config::load(cp).map_err(|e| format!("{}: {e}", cp.display()))?;
    println!("{what}: {} ({})", if on { "on" } else { "off" }, cp.display());
    Ok(ExitCode::SUCCESS)
}

/// `--setup`: the configuration, the data folder and the models.
fn setup_mode(
    config: Option<&std::path::Path>,
    setup: &Setup,
    models: &atlas::models::Models,
    c: Option<&Config>,
) -> Result<ExitCode, String> {
    match config {
        Some(c) => println!("config   {}", c.display()),
        None => println!("config   (none: --vault flags only)"),
    }
    if let Some(dir) = setup.db.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    println!("database {}", setup.db.display());
    println!("memory   {}", setup.memory.store.display());
    println!("models   {}", models.dir.display());
    let mut failed = 0;
    for f in &models.files {
        println!("model {} ({}, {:.1} MB) from {}", f.id, f.file, f.size as f64 / 1e6, f.url);
        match models.fetch(f, true, false) {
            Ok(atlas::models::Fetched::Present) => println!("  present, sha256 verified"),
            Ok(atlas::models::Fetched::Downloaded { resumed_from, secs }) => {
                let resumed = if resumed_from > 0 { format!(" (resumed at {resumed_from} bytes)") } else { String::new() };
                println!("  downloaded and verified in {secs:.1} s{resumed}");
            }
            Err(e) => {
                println!("  {e}");
                failed += 1;
            }
        }
    }
    if models.files.is_empty() {
        println!("no models are listed (config key models.files): semantic search is off and recall is lexical");
    }
    if setup.semantic_model.is_file() {
        println!("semantic model {}", setup.semantic_model.display());
    } else {
        println!("semantic model {} is absent: recall stays lexical until it is in place", setup.semantic_model.display());
    }
    let up = c.and_then(|c| c.update.as_ref());
    let state = if !atlas::update::release_build() {
        "off (a build from source never replaces itself)".to_string()
    } else if let Some(p) = up.and_then(|u| u.pin.as_deref()) {
        format!("off (pinned to {p}: config update.pin)")
    } else if up.and_then(|u| u.enabled) == Some(false) {
        "off (atlas settings on update turns it on)".to_string()
    } else {
        "on".to_string()
    };
    println!("updates  {state}");
    println!("  At session start atlas checks for a newer release (at most once an hour), verifies its signature against");
    println!("  the key built into atlas, downloads it, checks its SHA-256 and swaps it in. The check waits at most 10 s,");
    println!("  then finishes in the background for the next start; offline or on any error, the installed version starts.");
    println!("  Turn it off with `atlas settings off update`, or pin a version with update.pin in the configuration.");
    println!("  A running server checks again every hour and stages a newer release on disk (`/mcp` reconnects onto it).");
    println!("  Off or pinned, atlas still reads the signed manifest (at most hourly, never the binary) to tell you a newer");
    println!("  release exists: a line at session start and `atlas --statusline` for a status line. update.notify: false");
    println!("  turns the notice off, and with it every update network call of an off or pinned setup.");
    // The Claude Code settings atlas offers, each an opt-in (after the model step).
    atlas::claude_settings::offer_interactive(config, &setup.db, setup.memory.user_state.as_deref())?;
    // Whether to add the folder setup runs in as a source (once per folder).
    if let (Some(c), Ok(cwd)) = (c, std::env::current_dir()) {
        atlas::claude_settings::offer_project_interactive(
            config,
            &setup.db,
            setup.memory.user_state.as_deref(),
            &cwd,
            &atlas::claude_settings::configured_roots(c),
        )?;
    }
    // Whether to write the rules template into the folder (only where it has no rules).
    if let Ok(cwd) = std::env::current_dir() {
        atlas::claude_settings::offer_rules_template_interactive(config, &setup.db, setup.memory.user_state.as_deref(), &cwd)?;
    }
    println!("next: add vaults and sources to the configuration, then restart Claude Code (or run /mcp and reconnect atlas) so the server reloads it");
    Ok(if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Closes the update swap's gate when dropped (see
/// [`atlas::update::SwapGate`]).
struct CloseGate(atlas::update::SwapGate);

impl Drop for CloseGate {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Why the serve arm failed: the log's code, and the text for stderr.
struct ServeFail {
    exit: atlas::serve_log::Exit,
    text: String,
}

impl ServeFail {
    /// An io error at `site`: the log gets its kind and the caller's line.
    #[track_caller]
    fn io(site: atlas::serve_log::Site, e: io::Error) -> ServeFail {
        ServeFail { exit: atlas::serve_log::Exit::io(site, e.kind()), text: e.to_string() }
    }

    /// Any other error at `site`: the log gets the site and the caller's line.
    #[track_caller]
    fn failed(site: atlas::serve_log::Site, e: impl std::fmt::Display) -> ServeFail {
        ServeFail { exit: atlas::serve_log::Exit::failed(site), text: e.to_string() }
    }
}

/// The serve arm: why it stopped (`Eof`, `Refused` or `Reexec`, when an
/// updated binary served the session) and the exit code, or the failure.
fn serve_mode(
    setup: &Setup,
    loaded: Option<&Config>,
    models: &atlas::models::Models,
    calib_plan: Option<Result<atlas::calibrate::Plan, String>>,
    profiles: atlas::profile::Selector,
    log: &atlas::serve_log::Log,
) -> Result<(atlas::serve_log::Exit, ExitCode), ServeFail> {
    use atlas::serve_log::{Exit, Site};
    // Closed when serving ends, however it ends (dropped after `_live`): a
    // swap in progress finishes its two renames and no later one starts,
    // so the binary on disk is never left renamed aside.
    let gate = atlas::update::SwapGate::default();
    let _closing = CloseGate(gate.clone());
    // Started by a hot swap's handover from a binary whose handover
    // protocol differs: refused before anything is read (#191).
    if let Some(code) = atlas::hot_swap::child_refusal() {
        eprintln!("atlas: hot swap: this binary speaks another handover protocol; the session stays on the old binary");
        return Ok((Exit::Refused, ExitCode::from(code)));
    }
    if let Some(code) = update_at_start(loaded, setup, models, &gate) {
        return Ok((Exit::Reexec, code));
    }
    // This server runs what is installed, and records that version for each
    // session it answers a hook for (the status line's reconnect notice is
    // per server). A session can keep one server for days, so the check
    // repeats hourly and stages a newer release on disk for the next start
    // (issue #190). Dropped when serving ends, which stops it without
    // waiting for a download.
    // A release it stages is hot swapped in between two requests (#191). A
    // server a handover started asks its relay, which does every later swap
    // of the session (ruling b of 2026-12-03).
    let mut swap = None;
    let mut live = updater(loaded, setup, models, &gate).map(|u| {
        atlas::update::register_server(&u.state_dir, atlas::update::version());
        let plugin = atlas::update::installed_plugin_version(&u.exe);
        let s = if atlas::hot_swap::handed_over() {
            atlas::hot_swap::Swap::relayed(Some(u.state_dir.clone()), plugin, u.notify)
        } else {
            let target = atlas::hot_swap::Target::this_process(u.exe.clone());
            atlas::hot_swap::Swap::new(target, Some(u.state_dir.clone()), plugin, u.notify)
        };
        swap = Some(s);
        atlas::update::spawn_live_swapping(u, atlas::update::CHECK_EVERY, swap.clone())
    });
    // A child with no live check still takes its relay's control lines.
    if swap.is_none() && atlas::hot_swap::handed_over() {
        swap = Some(atlas::hot_swap::Swap::relayed(None, None, false));
    }
    // The startup jobs: with a swap possible, held until the first live
    // check, so a swap it asks for leaves them to the child and none runs
    // on in the relay (review S4 of #492).
    let mut jobs: Vec<atlas::hot_swap::Job> = Vec::new();
    if models.auto_download && !models.missing().is_empty() {
        // In the background: the first answer is not delayed, and
        // until the files are in place recall is lexical.
        let m = models.clone();
        jobs.push(Box::new(move || {
            std::thread::spawn(move || match m.fetch_missing(true) {
                Ok(done) => {
                    for (id, r) in done {
                        match r {
                            Ok(_) => eprintln!("atlas: model {id} downloaded and verified"),
                            Err(e) => eprintln!("atlas: model {id}: {e}"),
                        }
                    }
                }
                Err(e) => eprintln!("atlas: models: {e}"),
            });
        }));
    }
    // No scan at startup: every tool brings what it touches up to date
    // (vault tools rescan the vaults, atlas tools check the sources
    // their answer draws on), so the first answer is not delayed.
    // As `Setup::open_typed`, split so that each failure has its own code.
    let vaults = Vaults::new(&setup.vaults).map_err(|e| ServeFail::failed(Site::VaultsNew, e))?;
    let store = match Store::open_with(&setup.db, vaults, setup.atlas.clone()) {
        Ok(mut s) => {
            s.set_memory_sync(Some(setup.memory.clone()));
            s
        }
        // A newer atlas's index store: refused, but never as a failed
        // start (Claude Code would then hold the server off for 15
        // minutes and show nothing). The server comes up and answers
        // every call with the refusal; nothing else is started.
        Err(e) if e.is_store_too_new() => {
            eprintln!("atlas: {e}");
            // No swap from here: the jobs start now.
            jobs.into_iter().for_each(|j| j());
            atlas::protocol::serve_refused(&e, BufReader::new(io::stdin()), io::stdout())
                .map_err(|e| ServeFail::io(Site::ServeRefused, e))?;
            return Ok((Exit::Refused, ExitCode::SUCCESS));
        }
        Err(e) => return Err(ServeFail::failed(Site::StoreOpen, e)),
    };
    // The whole-corpus recall test, once per configuration, on its own connection.
    // A second open: a store a newer atlas upgraded since the one
    // above (or any other failure) skips the check, never the start.
    match setup.open() {
        Ok(s) => {
            let db = setup.db.clone();
            jobs.push(Box::new(move || atlas::grammar::spawn_first_index_check(s, db)));
        }
        Err(e) => eprintln!("atlas: the first index check is skipped: {e}"),
    }
    // The baseline of the measured ratio, when missing or stale: its
    // own thread and connection, never a hook's path.
    match calib_plan {
        Some(Ok(p)) => jobs.push(Box::new(move || atlas::calibrate::spawn(p))),
        Some(Err(e)) => eprintln!("atlas calibrate: {e}"),
        None => {}
    }
    // Held only where a live check will start them.
    match (&swap, &live) {
        (Some(s), Some(_)) => s.defer_start(jobs),
        _ => jobs.into_iter().for_each(|j| j()),
    }
    let roots: Vec<(String, PathBuf)> = store
        .vaults()
        .all()
        .iter()
        .map(|v| (v.name.clone(), v.root.clone()))
        .chain(store.sources().iter().map(|s| (s.name.clone(), s.root.clone())))
        .collect();
    let mut server = Server::new(store);
    server.set_profiles(profiles);
    server.set_serve_log(log.clone());
    // Nothing is loaded until the first semantic or hybrid search.
    server.set_semantic(atlas::tools::SemState::new(setup.semantic_model.clone(), setup.db.clone(), setup.embed_threads));
    if let Some(code) = &setup.code {
        // The indexer runs on its own thread with its own connection;
        // it starts rust-analyzer only when a root is stale.
        let indexer = atlas::code_index::Indexer::start(code.clone(), setup.db.clone(), None);
        server.set_code(atlas::tools::CodeState { setup: code.clone(), indexer: Some(indexer) });
    }
    match atlas::tokens::Ledger::start(&setup.db, roots) {
        Ok(l) => {
            if let Some(code) = &setup.code {
                l.set_code_roots(code.roots.iter().map(|r| (r.name.clone(), r.root.clone())).collect());
            }
            l.set_memory(atlas::tokens::MemoryPaths { store: setup.memory.store.clone(), export_dir: setup.memory.export_dir.clone() });
            server.set_ledger(l)
        }
        Err(e) => eprintln!("atlas: token ledger off: {e}"),
    }
    server.set_memory(setup.memory.clone());
    // The hook worker opens its own store connection on its first call,
    // and the index store when an edited note needs re-indexing (R7).
    let (vaults, db, mut atlas_setup, mem) = (setup.vaults.clone(), setup.db.clone(), setup.atlas.clone(), setup.memory.clone());
    // The server watches the files; the worker only rescans on an edit.
    atlas_setup.watch = false;
    let index: atlas::hooks::StoreOpener = Box::new(move || {
        let mut s = Store::open_with(&db, Vaults::new(&vaults)?, atlas_setup.clone())?;
        s.set_memory_sync(Some(mem.clone()));
        Ok(s)
    });
    // The restart point's catch: shutdown, logoff, a closed terminal (#221).
    // Written, not printed: a closed stderr must not stop the server.
    let armed = atlas::restart::arm(&setup.memory.store);
    // Tests: a restart point prepared before any hook, for the test that
    // closes the real server's stdin (#221). Only in a test build: the
    // `test-seams` feature, which only the tests' dev-dependency turns on
    // (linux-test runs them in release), so a shipped build never reads it.
    #[cfg(feature = "test-seams")]
    if let Some(p) = std::env::var("ATLAS_TEST_RESTART_SEED").ok().and_then(|t| atlas::restart::Point::parse(&t)) {
        atlas::restart::prepare(&p);
        atlas::restart::note("test seed prepared");
    }
    let _ = std::io::Write::write_fmt(&mut io::stderr(), format_args!("atlas restart point: {armed}\n"));
    let served = atlas::protocol::serve_with_hooks_swap(
        &mut server,
        Some(setup.memory.clone()),
        Some(index),
        BufReader::new(io::stdin()),
        io::stdout(),
        atlas::restart::REFRESH_EVERY,
        atlas::server_check::own_socket(),
        swap.clone(),
    );
    if let Some(relay) = swap.as_ref().and_then(|s| s.take_relay()) {
        // Handed over: the new binary serves the session through this
        // process. Its server (store, code indexer, ledger) and its checks
        // go now; it relays, and does the session's later swaps, until the
        // last child exits, with its code.
        drop(server);
        // The child keeps the restart point now: this process's catch is
        // left nothing to write, so it cannot write a stale one (#221).
        atlas::restart::prepare(&atlas::restart::Point::default());
        if let Some(l) = live.take() {
            l.stop();
        }
        gate.close();
        let st = relay.wait().map_err(|e| ServeFail::io(Site::Serve, e))?;
        return Ok((Exit::Reexec, ExitCode::from(st.code().unwrap_or(1).clamp(0, 255) as u8)));
    }
    // A shutdown signal that came with the end of input: its catch finishes
    // before the process exits (#221, S2).
    atlas::restart::before_exit();
    served.map_err(|e| ServeFail::io(Site::Serve, e))?;
    Ok((Exit::Eof, ExitCode::SUCCESS))
}

/// `atlas taskjudge-embed MODEL IN.jsonl OUT [THREADS]` (dev): the task
/// judge's input vector for each `{"id", "text"}` line of IN, written as
/// `OUT.f32` (little-endian rows of `dim` floats, in input order) and
/// `OUT.json` (model id, dim, recipe, ids). Then 20 rows are embedded again
/// one at a time with the run-time function and compared bit for bit.
/// Needs no configuration and opens no store.
#[cfg(feature = "dev")]
fn taskjudge_embed(args: &[String]) -> Result<ExitCode, String> {
    use atlas::json::{self, Value};
    use atlas::taskjudge;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let [model, input, out, rest @ ..] = args else { return Err("usage: atlas taskjudge-embed MODEL IN.jsonl OUT [THREADS]".into()) };
    let threads = rest.first().and_then(|t| t.parse().ok()).unwrap_or(1usize);
    let model = atlas::embed::Model::load(std::path::Path::new(model)).map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(input).map_err(|e| format!("{input}: {e}"))?;
    let t0 = std::time::Instant::now();
    let step = AtomicUsize::new(0);
    let rows = taskjudge::embed_jsonl(&model, &text, threads, &|done, total| {
        let tenth = done * 10 / total.max(1);
        if step.fetch_max(tenth, Ordering::Relaxed) < tenth {
            println!("progress embed {done}/{total}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
    })
    .map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(rows.len() * model.dim * 4);
    for (_, v) in &rows {
        for x in v {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
    }
    std::fs::write(format!("{out}.f32"), &bytes).map_err(|e| e.to_string())?;
    let ids = Value::Array(rows.iter().map(|(i, _)| Value::String(i.clone())).collect());
    let isa = format!("{:?}", model.isa);
    let head = json::object(256 + rows.len() * 24, |w| {
        w.field("model", model.id.as_str())
            .field("dim", &model.dim)
            .field("isa", isa.as_str())
            .field("recipe", taskjudge::RECIPE)
            .field("n", &rows.len())
            .field("ids", &ids);
    });
    std::fs::write(format!("{out}.json"), head).map_err(|e| e.to_string())?;
    // The run-time check: 20 rows spread over the file, one at a time.
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let n = rows.len().min(20);
    let stride = (rows.len() / n.max(1)).max(1);
    let mut s = atlas::embed::bert::Scratch::default();
    let mut same = 0usize;
    for k in 0..n {
        let at = k * stride;
        let v = json::parse(lines[at]).map_err(|e| format!("{e:?}"))?;
        let t = v.get("text").and_then(Value::as_str).unwrap_or_default();
        let one = taskjudge::input_vector(&model, t, &mut s);
        same += usize::from(one.len() == rows[at].1.len() && one.iter().zip(&rows[at].1).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
    println!(
        "taskjudge-embed: {} rows, dim {}, model {}, isa {isa}, {:.1} s; run-time check {same}/{n} bit-identical",
        rows.len(),
        model.dim,
        model.id,
        t0.elapsed().as_secs_f64()
    );
    Ok(if same == n { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// `atlas taskjudge-time MODEL WEIGHTS BRIEF.md [RUNS]` (dev): the work
/// classifier's latency for one brief: cold (encoder and weights load, then
/// one embed and head) and warm (RUNS embeds and heads, default 20), as
/// p50 and p95 in ms. Prints the score too.
#[cfg(feature = "dev")]
fn taskjudge_time(args: &[String]) -> Result<ExitCode, String> {
    use atlas::taskjudge;
    let [model, weights, brief, rest @ ..] = args else { return Err("usage: atlas taskjudge-time MODEL WEIGHTS BRIEF.md [RUNS]".into()) };
    let runs = rest.first().and_then(|t| t.parse().ok()).unwrap_or(20usize).max(1);
    let text = std::fs::read_to_string(brief).map_err(|e| format!("{brief}: {e}"))?;
    let t0 = std::time::Instant::now();
    let model = atlas::embed::Model::load(std::path::Path::new(model)).map_err(|e| e.to_string())?;
    let head = taskjudge::Head::load(std::path::Path::new(weights), None).ok_or("weights do not load")?;
    let mut s = atlas::embed::bert::Scratch::default();
    let score = head.score(&taskjudge::input_vector(&model, &text, &mut s), "builder");
    let cold = t0.elapsed().as_secs_f64() * 1000.0;
    let mut warm = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = std::time::Instant::now();
        let _ = head.score(&taskjudge::input_vector(&model, &text, &mut s), "builder");
        warm.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    warm.sort_by(f64::total_cmp);
    let at = |q: f64| warm[((warm.len() - 1) as f64 * q).round() as usize];
    println!(
        "taskjudge-time: model {}, cold {cold:.1} ms, warm p50 {:.1} ms p95 {:.1} ms over {runs} runs, score {score} (as builder)",
        model.id,
        at(0.5),
        at(0.95)
    );
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    atlas::hook_budget::mark_process_start();
    // Tests: a scripted language server for the code index's LSP driver
    // (tests/code_lsp.rs), run as `atlas --stdio` with the script in
    // ATLAS_TEST_LSP_FAKE. Only with the `test-seams` feature, never in a
    // shipped build.
    #[cfg(feature = "test-seams")]
    if let Ok(script) = std::env::var("ATLAS_TEST_LSP_FAKE") {
        // Version probes: one that answers and one that never does
        // (tests/code_lsp_kill.rs).
        match std::env::args().nth(1).as_deref() {
            Some("--say") => {
                println!("fake v1.2.3");
                return ExitCode::SUCCESS;
            }
            Some("--stall") => {
                std::thread::sleep(std::time::Duration::from_secs(60));
                return ExitCode::SUCCESS;
            }
            _ => {}
        }
        // `--stdio`, or clangd's first argument (a C++ unit's server).
        if std::env::args().nth(1).is_some_and(|a| a == "--stdio" || a.starts_with("--compile-commands-dir")) {
            atlas::lsp::fake::serve(std::io::stdin(), std::io::stdout(), &atlas::lsp::fake::Script::parse(&script));
            return ExitCode::SUCCESS;
        }
    }
    match run() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("atlas: {e}");
            if other_client_hook(std::env::args().skip(1)) {
                // Copilot denies a tool call whose PreToolUse hook exits
                // non-zero: atlas's own failure must not stop the session's
                // tools, so the event passes through.
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

/// What a dropped hook says: on stderr, and as a `systemMessage` on stdout
/// with exit 0, which Claude Code shows the user (stderr of a failing hook is
/// shown only in verbose mode, so a false positive would kill every hook
/// unseen).
fn refused(why: &str) -> ExitCode {
    eprintln!("{why}");
    print!("{}", atlas::server_check::refusal_output(why));
    let _ = std::io::Write::flush(&mut std::io::stdout());
    ExitCode::SUCCESS
}

/// Whether `args` run a command hook for a client other than Claude Code
/// (`--hook --client NAME`), whose failure passes the event through.
fn other_client_hook(args: impl Iterator<Item = String>) -> bool {
    let args: Vec<String> = args.collect();
    let client = args.iter().position(|a| a == "--client").and_then(|i| args.get(i + 1));
    args.iter().any(|a| a == "--hook") && client.is_some_and(|c| c != "claude")
}

#[cfg(test)]
mod tests {
    use super::split_subcommand;

    #[test]
    fn another_client_s_hook_fails_open() {
        let a = |v: &[&str]| super::other_client_hook(v.iter().map(|s| s.to_string()));
        assert!(a(&["--hook", "--client", "copilot"]));
        assert!(a(&["--hook", "--client", "opencode", "--event", "x"]));
        // Claude Code's hooks keep their exit code, and so does everything else.
        assert!(!a(&["--hook"]));
        assert!(!a(&["--hook", "--client", "claude"]));
        assert!(!a(&["--rescan", "--client", "copilot"]));
        assert!(!a(&["--hook", "--client"]));
    }

    fn split(args: &[&str]) -> (Vec<String>, Option<(String, Vec<String>)>) {
        let mut v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let sub = split_subcommand(&mut v);
        (v, sub)
    }

    #[test]
    fn a_subcommand_takes_the_leading_config_and_project() {
        let (lead, sub) = split(&["--config", "c.json", "settings", "migrate-projects", "alpha"]);
        assert_eq!(lead, vec!["--config", "c.json"]);
        assert_eq!(sub, Some(("settings".into(), vec!["migrate-projects".into(), "alpha".into()])));
        let (lead, sub) = split(&["--project", "p", "--config", "c.json", "run", "--", "x"]);
        assert_eq!(lead, vec!["--project", "p", "--config", "c.json"]);
        assert_eq!(sub.unwrap().0, "run");
        let (lead, sub) = split(&["settings", "list"]);
        assert!(lead.is_empty());
        assert_eq!(sub, Some(("settings".into(), vec!["list".into()])));
        // Not a subcommand: the option loop sees every argument.
        for args in
            [&["--config", "c.json", "--rescan"][..], &["--config"], &["--rescan", "settings", "off", "update"], &["--config", "settings"]]
        {
            let (lead, sub) = split(args);
            assert!(sub.is_none(), "{args:?}");
            assert_eq!(lead.len(), args.len());
        }
    }
}
