//! The listed tool surface: what `tools/list` sends.
//!
//! Every byte of `tools/list` is sent each time a client loads the tools, so
//! the list is a few tools with an `op` argument, each schema naming only
//! the arguments most calls use, without descriptions. Each op runs one of
//! the full tools ([`super::TOOLS`] and the rest), whose names stay callable
//! as aliases and whose schemas still check every argument; the whole
//! reference, every argument described, is one fetched help text
//! ([`help`]: the resource `atlas://help`, or `note` with `op: "help"`).
//! The pull profile ([`crate::profile`]) lists the same tools minus `hook`,
//! with three steering descriptions ([`PULL_DESCRIPTIONS`]).
//! A child module of `tools`, so it shares the tool definitions.

use crate::json;
use crate::json::{Map, Value};

use super::{all_tools, input_schema, ToolDef};
use crate::error::{Error, Result};

/// The help resource's URI.
pub const HELP_URI: &str = "atlas://help";

/// The habits paragraph of the `initialize` instructions, sent in every
/// session: what atlas is, the habits, and where the full guide is. Its
/// token budget is a test (`xtask/src/skill.rs`).
pub const GUIDE: &str = "atlas is project memory across sessions: decisions, journals, work queue. Habits: `recall` before asking what is decided; `journal` decisions, measures to your lane; `handoff` before your final answer whenever work is left for later; name planned work by its queue key; `Kind:`, `Lane:` lines in briefs. Load the `atlas` skill before your first journal or handoff; ops: atlas://help or `note op=help`. `lookup` finds identifiers, `symbol` code symbols.";

/// The style rule for what agents write into atlas and for their replies
/// (#274): telegraphic, keys kept, modelled on the compact instructions
/// ([`crate::claude_settings::COMPACT_INSTRUCTIONS`]). One const, sent in
/// three places: a line of the `initialize` instructions, the bundled
/// skill's `SKILL.md` (a test in `xtask/src/skill.rs`), and the first
/// `journal` or `handoff` answer of a session.
pub const STYLE: &str = "Style for what you write into atlas and your replies: telegraphic, keys kept. Drop filler, preamble and restatement; fragments are fine. Keep every key, number, path, commit, error line and quoted ruling exact; a key stands in for its text.";

/// One op of a merged tool: the tool, the op, the full tool it runs.
struct Op {
    tool: &'static str,
    op: &'static str,
    runs: &'static str,
}

const fn op(tool: &'static str, op: &'static str, runs: &'static str) -> Op {
    Op { tool, op, runs }
}

/// Every op of the merged tools, the first of each tool its default where
/// [`DEFAULT_OP`] names one.
const OPS: &[Op] = &[
    op("note", "read", "read_note"),
    op("note", "list", "list_notes"),
    op("note", "find", "find_by_frontmatter"),
    op("note", "backlinks", "backlinks"),
    op("note", "outlinks", "outlinks"),
    op("note", "broken", "broken_links"),
    op("note", "link", "make_link"),
    op("note", "log", "write_log"),
    op("note", "vaults", "list_vaults"),
    op("note", "sources", "list_sources"),
    op("note", "judge", "judge_task"),
    op("note", "goal", "goal"),
    op("edit", "create", "create_note"),
    op("edit", "append", "append_to_note"),
    op("edit", "history", "append_history"),
    op("edit", "frontmatter", "set_frontmatter"),
    op("edit", "section", "replace_section"),
    op("edit", "link", "link_notes"),
    op("edit", "next_id", "next_id"),
    op("edit", "index", "build_index"),
    op("edit", "refresh", "refresh_index"),
    op("edit", "refresh_all", "refresh_all_indices"),
    op("discuss", "open", "open_discussion"),
    op("discuss", "post", "post"),
    op("discuss", "read", "read_discussion"),
    op("discuss", "status", "discussion_status"),
    op("discuss", "awaiting", "awaiting"),
    op("discuss", "list", "list_discussions"),
    op("discuss", "queue", "decision_queue"),
    op("discuss", "conclude", "conclude_discussion"),
    op("discuss", "unresolved", "mark_unresolved"),
    op("discuss", "decide", "record_decision"),
    op("miss", "report", "report_miss"),
    op("miss", "list", "misses"),
    op("miss", "resolve", "resolve_miss"),
    op("recall", "status", "journal_status"),
    op("recall", "log", "memory_log"),
    op("recall", "sweep", "question_sweep"),
    op("recall", "deferred", "deferred_questions"),
];

/// The op a merged tool runs when the call names none.
const DEFAULT_OP: &[(&str, &str)] = &[("note", "read"), ("miss", "list")];

fn ops_of(tool: &str) -> Vec<&'static str> {
    OPS.iter().filter(|o| o.tool == tool).map(|o| o.op).collect()
}

fn s() -> Value {
    json!({"type": "string"})
}
fn n() -> Value {
    json!({"type": "integer"})
}
fn b() -> Value {
    json!({"type": "boolean"})
}
fn arr() -> Value {
    json!({"type": "array"})
}
fn o() -> Value {
    json!({"type": "object"})
}
/// Properties from a list of (name, schema).
fn props(p: &[(&str, Value)]) -> Map {
    let mut m = Map::new();
    for (k, v) in p {
        m.insert((*k).to_string(), v.clone());
    }
    m
}
fn schema(p: &[(&str, Value)], required: &[&str]) -> Value {
    let mut v = json!({"type": "object", "properties": Value::Object(props(p))});
    if !required.is_empty() {
        v["required"] = json!(required);
    }
    v
}
fn op_enum(tool: &str) -> Value {
    json!({"type": "string", "enum": ops_of(tool)})
}
fn reason() -> Value {
    s()
}

/// The listed tools. Arguments left out of a schema here are still taken
/// (see the help text).
pub(super) const LISTED: &[ToolDef] = &[
    ToolDef {
        name: "lookup",
        description: "Where an identifier is defined and mentioned; without id, list identifiers.",
        read_only: true,
        schema: || schema(&[("id", s()), ("prefix", s()), ("pattern", s()), ("limit", n()), ("full", b())], &[]),
    },
    ToolDef {
        name: "search",
        description: "Lines in vaults, or ranked sections of every vault and source (sections, semantic, hybrid).",
        read_only: true,
        schema: || {
            schema(
                &[
                    ("query", s()),
                    ("mode", json!({"type": "string", "enum": ["substring", "regex", "fts", "sections", "semantic", "hybrid"]})),
                    ("vault", s()),
                    ("source", s()),
                    ("folder", s()),
                    ("full", b()),
                    ("limit", n()),
                ],
                &["query"],
            )
        },
    },
    ToolDef {
        name: "section",
        description: "One section's exact text by heading or id, with file and lines.",
        read_only: true,
        schema: || schema(&[("heading", s()), ("id", s()), ("source", s()), ("path", s())], &[]),
    },
    ToolDef {
        name: "grep",
        description: "Regex over the indexed vaults and sources, with context lines.",
        read_only: true,
        schema: || schema(&[("pattern", s()), ("source", s()), ("path", s()), ("context", n())], &["pattern"]),
    },
    ToolDef {
        name: "symbol",
        description: "Code symbol: definitions, references with their caller, impls.",
        read_only: true,
        schema: || schema(&[("name", s()), ("limit", n())], &["name"]),
    },
    ToolDef {
        name: "recall",
        description: "Memory by key (or h:ID), query or lane; op status: lanes, op log: versions.",
        read_only: true,
        schema: || {
            schema(
                &[
                    ("key", s()),
                    ("query", s()),
                    ("lane", s()),
                    ("op", op_enum("recall")),
                    ("history", b()),
                    ("limit", n()),
                    ("budget_tokens", n()),
                ],
                &[],
            )
        },
    },
    ToolDef {
        name: "remember",
        description: "Store a memory, rule or decision; revising needs expected_sha; old: supersede.",
        read_only: false,
        schema: || {
            schema(
                &[
                    ("kind", json!({"type": "string", "enum": ["memory", "rule", "decision"]})),
                    ("key", s()),
                    ("title", s()),
                    ("body", s()),
                    ("sub", s()),
                    ("scope", s()),
                    ("refs", arr()),
                    ("expected_sha", s()),
                    ("old", arr()),
                    ("reason", reason()),
                ],
                &["kind", "body", "reason"],
            )
        },
    },
    ToolDef {
        name: "journal",
        description: "Append a lane journal entry: lane, entry, text. Review meta: role:, pr:, head:, verdict:.",
        read_only: false,
        schema: || {
            schema(
                &[("lane", s()), ("entry", json!({"type": "string", "enum": crate::memory::ENTRIES})), ("text", s()), ("meta", s()), ("refs", arr())],
                &["lane", "entry", "text"],
            )
        },
    },
    ToolDef {
        name: "handoff",
        description: "Write a lane handoff (allowed past the context cap).",
        read_only: false,
        schema: || schema(&[("lane", s()), ("title", s()), ("text", s()), ("refs", arr())], &["lane", "text"]),
    },
    ToolDef {
        name: "note",
        description: "Vault notes, read only. op read: the whole note; section is cheaper for one heading. op help: every op and argument.",
        read_only: true,
        schema: || {
            let mut ops = ops_of("note");
            ops.push("help");
            schema(
                &[
                    ("op", json!({"type": "string", "enum": ops})),
                    ("vault", s()),
                    ("path", s()),
                    ("folder", s()),
                    ("key", s()),
                    ("value", s()),
                    ("lines", s()),
                    ("budget_tokens", n()),
                    ("limit", n()),
                ],
                &[],
            )
        },
    },
    ToolDef {
        name: "edit",
        description: "Write vault notes; never deletes.",
        read_only: false,
        schema: || {
            schema(
                &[
                    ("op", op_enum("edit")),
                    ("vault", s()),
                    ("path", s()),
                    ("content", s()),
                    ("text", s()),
                    ("heading", s()),
                    ("values", o()),
                    ("expected_sha256", s()),
                    ("to_vault", s()),
                    ("to_path", s()),
                    ("folder", s()),
                    ("prefix", s()),
                    ("reason", reason()),
                ],
                &["op"],
            )
        },
    },
    ToolDef {
        name: "discuss",
        description: "Discussion threads and the decision queue. conclude, unresolved, decide: see note op=help.",
        read_only: false,
        schema: || {
            schema(
                &[
                    ("op", op_enum("discuss")),
                    ("thread", s()),
                    ("vault", s()),
                    ("author", s()),
                    ("kind", s()),
                    ("body", s()),
                    ("re", n()),
                    ("topic", s()),
                    ("subjects", arr()),
                    ("participants", arr()),
                    ("opening_post", o()),
                    ("reason", reason()),
                ],
                &["op"],
            )
        },
    },
    ToolDef {
        name: "track_write",
        description: "Jira or Confluence write; dry-run unless apply. Arguments: note op=help.",
        read_only: false,
        schema: || {
            schema(
                &[("verb", json!({"type": "string", "enum": ["comment", "transition", "edit", "page_update"]})), ("target", s()), ("body", s()), ("apply", b()), ("reason", reason())],
                &["verb", "target", "reason"],
            )
        },
    },
    ToolDef {
        name: "miss",
        description: "Misses: report what atlas did not return, list them, resolve one.",
        read_only: false,
        schema: || schema(&[("op", op_enum("miss")), ("tool", s()), ("query", s()), ("found", s()), ("id", n()), ("reason", reason())], &[]),
    },
    ToolDef {
        name: "hook",
        description: "Claude Code hook entry point; not for models.",
        read_only: false,
        schema: || schema(&[("event", s())], &["event"]),
    },
];

/// The pull profile's steering descriptions (HOOKLESS_DESIGN 2.1): with no
/// hook to steer, these three carry it; every other description stays terse.
pub(super) const PULL_DESCRIPTIONS: &[(&str, &str)] = &[
    (
        "recall",
        "Project memory. Call it first in every conversation (no arguments: where the work stands), and before answering anything about this project's past decisions, rules, people or open work. query: words; key: one record whole.",
    ),
    (
        "remember",
        "File a decision, rule or preference the user states, or a correction to what atlas said, as it happens: one call, one line title, a short body. Pass old:[KEY] when it replaces a record you were shown.",
    ),
    ("journal", "Log finished work or an open question for later sessions. lane is optional in this client."),
];

/// A listed tool's pull description, when it has one.
pub(super) fn pull_description(name: &str) -> Option<&'static str> {
    PULL_DESCRIPTIONS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

/// A listed tool's pull schema: its own, except that `journal` does not
/// require `lane` (a call without one files to `inbox:<client>`).
pub(super) fn pull_schema(t: &ToolDef) -> Value {
    let mut v = (t.schema)();
    if t.name == "journal" {
        if let Some(r) = v.get("required").and_then(Value::as_array) {
            let kept: Vec<Value> = r.iter().filter(|x| x.as_str() != Some("lane")).cloned().collect();
            v["required"] = Value::Array(kept);
        }
    }
    v
}

/// Where a call goes: the full tool that runs it and its arguments, or
/// `None` for the help text. A full tool's own name (an alias) runs as is.
///
/// # Errors
///
/// [`Error::InvalidArgument`] for an op the tool does not have, or a merged
/// tool called without one where it has no default.
pub(super) fn route(name: &str, args: &Value) -> Result<Option<(String, Value)>> {
    let Some(m) = args.as_object() else {
        return Ok(Some((name.to_string(), args.clone())));
    };
    let op = m.get("op").and_then(Value::as_str).map(str::to_string);
    let rest = || {
        let mut r = m.clone();
        r.remove("op");
        r
    };
    let runs = match name {
        "lookup" if op.is_none() && !m.contains_key("id") => "ids",
        "remember" if op.is_none() && m.contains_key("old") => "supersede",
        "note" if op.as_deref() == Some("help") => return Ok(None),
        "note" | "edit" | "discuss" | "miss" | "recall" => {
            let op = match (op, DEFAULT_OP.iter().find(|d| d.0 == name)) {
                (Some(o), _) => o,
                (None, Some(d)) => d.1.to_string(),
                (None, None) if name == "recall" => return Ok(Some((name.to_string(), args.clone()))),
                (None, None) => return Err(Error::InvalidArgument(format!("{name} needs op: {}", ops_of(name).join(", ")))),
            };
            match OPS.iter().find(|o| o.tool == name && o.op == op) {
                Some(o) => o.runs,
                None => return Err(Error::InvalidArgument(format!("{name} has no op {op:?}; use {}", ops_of(name).join(", ")))),
            }
        }
        _ => return Ok(Some((name.to_string(), args.clone()))),
    };
    let mut a = rest();
    // `edit` link writes from vault and path, as every other edit names its note.
    if runs == "link_notes" {
        for (from, to) in [("vault", "from_vault"), ("path", "from_path")] {
            if let Some(v) = a.remove(from) {
                a.insert(to.to_string(), v);
            }
        }
    }
    // `note` link takes the note's vault as the link's source vault by default.
    if runs == "make_link" {
        if let Some(v) = a.remove("vault") {
            if !a.contains_key("from_vault") {
                a.insert("from_vault".to_string(), v.clone());
            }
            if !a.contains_key("to_vault") {
                a.insert("to_vault".to_string(), v);
            }
        }
    }
    Ok(Some((runs.to_string(), Value::Object(a))))
}

/// The help text: every listed tool with its ops, then every full tool with
/// its description and every argument described.
pub fn help() -> String {
    let mut out = String::from(
        "# atlas tools\n\nAnswers are plain text; `format: \"json\"` gives JSON. A repeated read answers `unchanged since ... #N`, or only the lines that changed: per agent with the hooks on, per conversation (a Codex session) or per process (Claude Code) without them, and never for a client that sends no such key; `fresh: true` gives the whole answer. `read_note` takes `lines` (`A-B`) or `budget_tokens`, on a vault or a source. Each op runs the full tool named after it, \
         and every argument of that tool is accepted (the listed schemas name the common ones). The full tool names also \
         work as tool names, for one release.\n\n## Listed tools\n\n",
    );
    for t in LISTED {
        out.push_str(&format!("- `{}`: {}\n", t.name, t.description));
        for o in OPS.iter().filter(|o| o.tool == t.name) {
            out.push_str(&format!("  - op `{}` runs `{}`\n", o.op, o.runs));
        }
        match t.name {
            "lookup" => out.push_str("  - without `id` runs `ids`\n"),
            "remember" => out.push_str("  - with `old` runs `supersede`\n"),
            "recall" => out.push_str(
                "  - `key` `h:ID` (a digest's handle) reads that stored output: its first page, or one of `lines` (A-B), `item`, `failures`, `grep` (with `context`), `head`, `tail`, `page`, `digest`; a hint line `recall h:ID lines=A-B` is those arguments, and they may also follow the id in `key`; `key` `h:` lists the newest\n  - `key` `memory:SLUG` (or `memory:SLUG.md`) reads the memory record `SLUG`\n",
            ),
            "edit" => out.push_str("  - op `link`: `vault` and `path` are the note the link is written into\n"),
            "journal" => out.push_str(
                "  - entry `queued` files planned work, as `atlas queue plan` does: the text's first line is the title, the rest its scope; `meta` lines `kind:`, `priority:`, `uses:`, `after:` (queue keys or free text) and `order:` are checked, other lines kept\n  - entry `review` files a review for the merge gate (`orchestrate.reviews`): `meta` lines `role:`, `pr:`, `head:` (the sha read), `verdict:` (pass, merge, merge with follow-ups, request changes) and `report:`\n  - `amend: KEY` with `expected_sha` (the head's sha) rewrites that entry's title and body as a new version; its lane, entry, meta lines and refs stay (pass the same `lane` and `entry`, no `meta` or `refs`)\n  - a `note` or `commit` whose first line is `queue: KEY done` (more words may follow, but `queue: KEY done when X`, or with once, after, if, until or unless, is a condition and closes nothing), or any entry with ref `closes:KEY`, closes queued KEY: the queue and the resume card stop offering it\n  - a hold: an entry with `meta` lines `held: A, B` (what waits) and `until: TEXT`; once a later entry's key is TEXT or its first line names TEXT whole, as words (any case; a one-word TEXT only from the hold's own lane), the resume card lists it as owed now, until an entry with ref `closes:` the hold's key\n",
            ),
            _ => {}
        }
    }
    out.push_str("\n## Full tools\n");
    for t in all_tools() {
        out.push_str(&format!("\n### {}\n\n{}{}\n\n", t.name, t.description, if t.read_only { "" } else { " (writes)" }));
        let sc = input_schema(t);
        let req: Vec<&str> = sc["required"].as_array().map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        if let Some(p) = sc["properties"].as_object() {
            for (k, v) in p.iter() {
                let ty = v["type"].as_str().unwrap_or("any");
                let en = v["enum"].as_array().map(|e| format!(" ({})", e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))).unwrap_or_default();
                let d = v["description"].as_str().map(|d| format!(": {d}")).unwrap_or_default();
                let r = if req.contains(&k.as_str()) { ", required" } else { "" };
                out.push_str(&format!("- `{k}` {ty}{en}{r}{d}\n"));
            }
        }
    }
    out
}

/// Every op of the merged tools: (tool, op, the full tool it runs).
pub fn ops() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    OPS.iter().map(|o| (o.tool, o.op, o.runs))
}

#[cfg(test)]
mod tests {
    use super::LISTED;

    /// #225: a deferred client sees only the listed description until it
    /// loads the schema, so the description names the required arguments
    /// and a review entry's meta lines, on one short line.
    #[test]
    fn the_listed_journal_description_names_its_arguments() {
        let d = LISTED.iter().find(|t| t.name == "journal").unwrap().description;
        for w in ["lane", "entry", "text", "role:", "pr:", "head:", "verdict:"] {
            assert!(d.contains(w), "{w} missing from {d:?}");
        }
        assert!(!d.contains('\n') && d.len() < 300, "{} bytes: {d:?}", d.len());
    }

    use crate::profile::Profile;
    use crate::tools::tool_list_for;

    fn bytes(p: Profile) -> String {
        crate::json!({ "tools": tool_list_for(p) }).to_string()
    }

    /// The golden is origin/main's `tools/list` result (594fd288), captured
    /// before the profiles were written.
    #[test]
    fn the_full_profile_lists_exactly_todays_bytes() {
        assert_eq!(bytes(Profile::Full), include_str!("tools_list_full.golden.json").trim_end());
        assert_eq!(crate::tools::tool_list(), tool_list_for(Profile::Full));
    }

    #[test]
    fn the_pull_list_hides_hook_and_grows_at_most_600_bytes() {
        let pull = tool_list_for(Profile::Pull);
        assert!(pull.iter().all(|t| t["name"].as_str() != Some("hook")));
        assert_eq!(pull.len() + 1, tool_list_for(Profile::Full).len());
        let (full, pull) = (bytes(Profile::Full).len(), bytes(Profile::Pull).len());
        assert!(pull <= full + 600, "pull {pull} bytes, full {full}");
        // The journal schema takes no lane in pull; full still requires it.
        let req = |p: Profile| {
            tool_list_for(p).into_iter().find(|t| t["name"].as_str() == Some("journal")).unwrap()["inputSchema"]["required"].to_string()
        };
        assert_eq!(req(Profile::Pull), r#"["entry","text"]"#);
        assert_eq!(req(Profile::Full), r#"["lane","entry","text"]"#);
    }

    #[test]
    fn pull_descriptions_are_the_design_text() {
        let desc = |p: Profile, n: &str| {
            tool_list_for(p).into_iter().find(|t| t["name"].as_str() == Some(n)).unwrap()["description"].as_str().unwrap().to_string()
        };
        assert_eq!(
            desc(Profile::Pull, "recall"),
            "Project memory. Call it first in every conversation (no arguments: where the work stands), and before answering anything about this project's past decisions, rules, people or open work. query: words; key: one record whole."
        );
        assert_eq!(
            desc(Profile::Pull, "remember"),
            "File a decision, rule or preference the user states, or a correction to what atlas said, as it happens: one call, one line title, a short body. Pass old:[KEY] when it replaces a record you were shown."
        );
        assert_eq!(
            desc(Profile::Pull, "journal"),
            "Log finished work or an open question for later sessions. lane is optional in this client."
        );
        // The rest stay terse, as full's.
        for t in LISTED.iter().filter(|t| !["recall", "remember", "journal", "hook"].contains(&t.name)) {
            assert_eq!(desc(Profile::Pull, t.name), t.description);
        }
        for t in LISTED {
            assert_eq!(desc(Profile::Full, t.name), t.description);
        }
    }
}
