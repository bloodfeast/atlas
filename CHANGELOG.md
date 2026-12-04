# Changelog

Every release has a section here, `## vX.Y.Z`, written for users: what changed for them, not how the work
was organised. It is the source of the release notes (through `scripts/release-notes.md.in`) and of the
wiki's Changelog page. A section has these parts, in this order, and leaves out any that would be empty:

- `### Highlights`: what a user notices, with measured numbers where there are any. Required.
- `### Breaking changes` and `### Upgrade notes`: what a user must do when updating.
- `### Features`, `### Fixes`, `### Security hardening`, `### Known limits`: everything else.

`cargo xtask release` refuses to release a version whose section is missing, empty or has no highlights.

Sections are not written here by hand. Each pull request adds a fragment, `changes/<pr>.md`, naming its bump
and section, and `cargo xtask version` folds the pending fragments into one section for the next release, in
the order above, and sets the version by replaying them in merge order (`changes/README.md`).

## v0.16.0

### Highlights

- **A subagent starts with the Binding, and `recall {query}` answers with the ruling that holds.** A subagent in a declared lane is given its Binding by default; a hit on a replaced record is answered by its live successor, tagged with the title it replaced, and a subagent's recall puts its own lane's records first. On the 108-question lane eval, a small local reader given the Binding and these hits answered 79 correctly against 54 with the earlier hits (sign test p .0001), and 29 of 30 trap questions against 5 of 30. `recall.subagent_context = "recall"` and `memory.rules: false` each restore the old behaviour. See Binding and live recall on the wiki.
- **A resumed subagent is sent only the Binding lines it has not seen.** A replay of 15 days of Binding rows put the subagent PreToolUse injection at 24,705 tokens instead of 264,445 (-90.7%), and the delta's state survives a Stop.
- **Jira status follows the lane's journal.** A launch, a pull request and a merge move the linked issues, as a dry run until you turn it on.

### Upgrade notes

- **`recall {query}` hits change with `memory.rules` unset.** A hit on a replaced record now shows its successor
  with a `[replaces KEY: "TITLE"]` tag instead of the replaced record, and `lane` with `query` ranks that lane's
  records first instead of returning the lane view. A subagent's `recall {query}` gets its own lane added by the
  hook when it passes none. Setting `memory.rules: false` restores the old answer, the lane view included. The
  hooks and the sync are unchanged.
- **`recall.subagent_context` now defaults to `"binding"`.** A subagent that used to get the recall view (lane
  views and pointers) now gets its lane's Binding block, or the keys its brief names when it declares no lane. When
  there is no Binding to give (no lane and no keys, no Binding compiler, or an empty block), it gets the old recall
  view instead. Set `"subagent_context": "recall"` under `recall` for the old behaviour. The warning about a missing
  Binding compiler now shows only when `"binding"` is set in the config and no compiler runs.

### Features

- **Jira status follows the lane's journal.** A `Ticket: PROJ-123` line in a brief's header links the lane to its
  issues; with `project_tracking.atlassian.sync` set, a launch moves them to your in-progress status, a `pr:` commit
  entry to in review, and a merged-PR entry (`pr:REF merged`) or `queue: KEY done` (the issues linked to KEY only) to
  done, through the same allow-list as `atlas track transition`. It journals what it would do and sends nothing until
  you set `sync.dry_run` to false; an issue already at or past the target is left alone. A hook or journal call only
  queues the event (one small spool file, about 0.35 ms); a detached `atlas track sync --drain`, started
  from a server thread, makes the two reads and one POST per issue and journals the outcome, so a slow Jira never
  holds a launch or a journal answer.
- **A subagent-sized atlas skill.** `cargo xtask skill` now also writes `skills/atlas-agent/SKILL.md`, 4,090 bytes against the full skill's 9,976: the habits, journal kinds, handoff and refs an agent in a lane needs, without the lanes, queue and compaction matter. A subagent loads it instead of `atlas`, about 1,470 fewer tokens per load. The server instructions and the orchestrate skill's brief name it.
- **`recall {query}` answers with the ruling that holds.** A hit on a replaced record is answered by its live
  successor, tagged `[replaces KEY: "TITLE"]` with the replaced record's title, and a call that passes `lane` beside
  `query` puts that lane's records (and its sub-lanes') first. On the 108-question lane eval, the Binding with these
  hits answers 79 correctly against 54 for the Binding with today's hits (a small local reader; sign test p .0001;
  the Binding is the default for a subagent in a declared lane), and 18 of 20 against 14 with a Claude reader. Set `memory.rules` to `false` for the answer as it was.
- **The task judge spreads its explore launches over task kinds by rate, and routes fix rounds a class lower.** A due explore falls on a kind of task (fix round, fresh build, continuation, research, release ship) explored at or below the overall rate, so common and rare kinds are explored alike. A fix round runs at or below its parent launch's cell, the parent being its PR's base launch, found by PR number, then brief name, then lane, so a second round is never capped from the first. Briefs named `FINISH` count as continuations. Each dogfood row records its task kind, the fix round's parent and how it was matched (`parent_match`).
- **Brief writers are their own kind for the task judge.** A brief-writer launch runs at haiku/high without scoring a brief that does not exist yet, is never explored, and logs `brief-writer` rather than research.
- **A long session picks up a staged update without `/mcp` reconnect.** When the hourly check stages a newer atlas, the running server hands the session to it between two requests: the conversation, its profile and any input already sent carry over, and the client is told the tool list may have changed. Until then the status line badge shows the staged version, then the version now serving; only when the swap cannot happen (it failed three times, or the new release speaks another handover protocol) does it say `/mcp to reconnect`, as before. A busy moment is no failure: the swap waits for a pause between calls. This works from the first release with this change onward, for every release a session sees: the first server stays as the session's relay and does each later swap itself, ending the process it replaces.
- **Orchestrating is guided by default, with nudges that never block.** A session's first agent launch gets a
  short card on the loop the orchestrate skill teaches (brief, judge, launch, review at hand-back, merge). A
  builder launch with no brief is pointed to the brief template, a builder that hands back an unreviewed pull
  request gets a ready reviewer launch, and merging a head no review has read gets a warning; each is said once a
  session. The agent caps and every gate stay off until you turn them on. Set `orchestrate.guided: false` to
  turn the nudges off.
- **`atlas brief --ticket KEY --out PATH` drafts a brief from a tracker issue.** With project tracking
  configured, it writes a compact builder brief (at most 3 KB) with the judge header, acceptance taken from the
  ticket's acceptance criteria or description, a `Ticket:` line, and a guessed kind and lane for you to confirm.

### Fixes

- **A resumed subagent is sent only the Binding lines it has not seen.** With `recall.subagent_context = "binding"`, a resumed agent's first tool call used to re-send the whole block each time. It now gets only the records whose `key@hash` it was not already sent, nothing when its lane has not moved, and the full block once after the agent's own compaction, including one that happened before the hook process restarted. Only the lines an answer actually delivers count as sent: a line the 9000-character cap cuts comes at the next resume, and the cut is counted on the block's `+N more` line. An answer that never arrived (past the hook's time budget, or given up on by its connection) counts none of its lines as sent, and a single line longer than the cap goes alone, cut, with its key. A fresh agent still gets the whole block. On a 15-day replay of the Binding rows, with the cap, the subagent PreToolUse injection fell 90.7% (264k to 25k tokens); the replayed log has no subagent compaction, so the resends after one are not in that figure.
- **A resumed subagent keeps its Binding delta across a Stop, and idle agents no longer hold state for the process.** A compaction before a Stop is no longer hidden by a late token-log row; per-agent compaction state is dropped after 24 hours idle; a Binding record that fits alone is no longer cut because its header took the room.
- **The handle listing and eviction follow last use on a clock tie.** A handle read or stored again in the same second as a newer one now lists first and is evicted last.
- **Subagent recall with a lane is faster**: answers unchanged, p50 54.1 -> 32.2 ms
- **The task judge's outcome writer now scores every hand-back, once.** A subagent that finishes while a sibling's background work runs is scored when its completion notice arrives, a second finish of the same run leaves the log alone, a resumed agent is scored again, an early stop is read from the report handed back through SubagentHandback, and "gates: 1 fail (fixed, rerun green)" counts as a pass.
- **The task judge answers a brief writer without its brief.** `note op=judge` now gives a brief-writer launch
  its fixed haiku/high pick, without reading the brief it has not written yet, where it used to fail on the
  missing file. It also accepts `kind: "brief-writer"`. A fix brief whose name carries a date
  (`BRIEF_123_FIX1_2026-01-15.md`) no longer counts the date as PR numbers.
- **Guided mode checks a merge's head only once a session.** Running the same `gh pr merge` again no longer looks
  up the PR's head with `gh` each time. The unreviewed-merge warning is still said once a session.
- **Guided mode's memory stays bounded.** It keeps at most 256 lines it has said, and when a new session starts it
  drops the old session's lines and queued reminders, so a long-running server does not grow.
- **The review-owed reminder names the PR a builder opened.** A hand-back that mentions an older PR ("Rebased on
  PR #487") is owed a review only for the PR it opened. A PR link is matched by its repo, so a review of another
  repo's PR with the same number no longer counts.

## v0.15.0

### Highlights

- **Agent launches no longer fail on a new brief, and a slow gate no longer stalls other hooks.** The task judge's brief scoring moved off the hook path: a brief saved with Write or Edit is encoded in the background and the launch reads the result, so launches that used to be refused as "gate check did not finish within its budget" go through.
- **The Binding says which handoff holds.** A launched agent's Binding tags the lane's newest handoff with the handoffs it replaces; on a 108-question lane eval, answers about an older handoff's state went from 1 to 5 of 30.
- **The dogfood log scores its own rows at hand-back,** filling outcome, review and merged from the agent's own journal and transcript.

### Features

- **The dogfood log scores its own rows at hand-back.** At a builder, reviewer or research agent's stop atlas fills the row's `outcome`: gates and PR from the journal entries that agent itself filed (read from its own transcript, so a sibling in the same lane never leaks in), early stop, tokens and list-price cost from its transcript, and fix rounds from later launches on the same brief or the same PR. It later fills `review` and `merged` from a journal review entry or a merged-PR note for the row's PR (repo and number both match). A row whose journal names no PR gets an `outcome_note` saying review and merged cannot be filled. Hand-scored rows and every line the writer does not change are left byte for byte, line endings included. Hooks wait at most 200 ms for the log's lock: a stop past it is skipped with a stderr note and retried at the next stops, at most 8 times (in memory, so a restart loses it and the row stays owed), while a launch row or an agent id is held in its own `.pending-...` file beside the log (made whole, then renamed into place) and lands at the next locked write, never lost and never doubled (a drain that died leaves its files for the next drain, and landing skips a row already in the log); a transcript that cannot be read is noted as such, not as "no PR named"; the review and merge sweep reads only entries since the oldest row still owed one, and rewrites the log only when a row changed. Writes replace the file by rename, so concurrent stops lose no row.
- **The Binding says which handoff holds.** A launched agent's Binding tags the lane's newest handoff with the
  handoffs it replaces, in the room its title had, so the block is no longer; on a 108-question lane eval this took
  answers about an older handoff's state from 1 to 5 of 30. On by default; `recall.richer_binding: false` gives the
  Binding as it was.

### Fixes

- **An agent launch no longer overruns its hook budget on a new brief, and a slow gate no longer holds up the other hooks (closes #473).** The enforced judge scored a launch's brief with the encoder inside the hook, 1.5 s per 512-token window on one core (2-6.5 s with a Builds-on brief), so about every other launch was refused ("gate check did not finish within its budget") and its retry, served from the score cache, passed; the one hook worker ran the gate to the end, so every other hook queued behind it. With the enforced judge on, a brief written with Write, Edit or MultiEdit is now encoded on a background thread when it is saved (one encode per brief text, at most two at once; nothing runs with the judge off or advisory, or in the command-hook fallback), and the launch reads the vector from memory. A brief that was not (written by a shell, or edited after) is encoded with its windows on parallel threads, summed in window order, so the vector, the score and every pick are bit-identical to before; the gate waits for it only as long as its budget allows, then answers "still being scored, retry" while the encode goes on, so the worker is free at the budget and the retry finds the vector. A launch past its budget with every cap counted and under its limit now goes ahead with a warning instead of being refused (it never exceeds a counted cap; an uncounted one is still refused). Admission skips agents whose meta says `finished` without a file call after the first read, so a session's finished agents cost a launch nothing. `atlas doctor` says when `hooks.budget_ms` is above its 10,000 ms maximum. `ATLAS_HOOK_TIMINGS=1` now splits the gates phase (`enforce`, `enforce.model`, `enforce.score`, `enforce.decide`, `admit`, `launch_judge`, `ledger`).
- **The launch gate's encodes share one limit and a panicking encode no longer switches scoring off; admission skips agents that ended.** Gate encodes now count under the same cap of two as the background encodes of a written brief (a third waits for a place within its budget), and an encode that panics frees its place and marks that brief failed, so a retry encodes again and two panics no longer leave a brief refused until the server restarts. An agent ended by a release record (`SubagentStop`), or idle past its stale window, is left out of a launch's count with no file call for 30 seconds at a time, so a long session's history costs a launch a folder listing and no per-agent file time. A release record is cleared by an interim stop, by a write the agent made after it that a scan sees (a skipped agent is not scanned for 30 seconds), or by an allowed SendMessage to the agent (which also drops it from that skip list), so a resumed agent counts again at once; nothing else clears it. Part of #473.
- **The stored-outputs listing names the right "newest".** Two outputs stored within the same clock tick used to list in an arbitrary order, so `recall key=h: limit=1` could name the older one. The one stored last now comes first, and the size cap drops the older of two tied outputs first (#483).

## v0.14.0

### Highlights

- **Atlas can create Jira issues and read their comments and attachments.** `atlas track create`, `atlas track comments` and `atlas track attachments` join the existing comment writes, which now take mentions, bold, code, links and bullet lists. Writes stay dry-run until `--apply`, and two writes sent at the same moment make one.
- **Reads in a linked git worktree get the code index's help, and cost less.** A file in a worktree now gets its outline and item annotations, and git's files are read once per checkout.
- **Subagents start sooner, and a per-score explore cadence is available for the task judge.** The SubagentStart hook reads the lane list once, and `orchestrate.judge.explore_every_by_score` sets how often a given demand score is routed to explore.

### Features

- **Reads in a git worktree now get the code index's help.** A file in a linked worktree of an indexed
  repository, such as Claude Code's `.claude/worktrees/` or a worktree beside the checkout, used to get no
  outline or item annotations. It is now scanned from its own bytes and mapped to the root it belongs to,
  with that root's walk rules, `exclude` globs and size limit. Nothing is written to the index.
  Thanks to @serkankose (#27).
- **Answers to clients without hooks can end with related records, off by default.** With `pull.footer` set to `on` (or `auto`, which goes off once a hook is seen), a read answer to a pull client that has a conversation key gets up to 150 tokens of pointers to related records, 1500 tokens a conversation (`pull.footer_session_tokens`), shown once each and never journal entries. It ships off because the new pull arm of the memory eval (`cargo xtask memory-eval --pull`) found it changed no answer and saved no follow-up call for about 1,429 tokens per 100 conversations; it is turned on by default only once a harder question set shows payback.
- **`atlas track create` makes a Jira issue.** `atlas track create PROJ --summary S` with an optional type, parent,
  labels, assignee, sprint and description. It is dry-run until `--apply`, allowed per project by the new `create`
  verb in `writes.jira`, and prints the new key.
- **Comments and descriptions take mentions, bold, code, links and bullet lists.** On Cloud,
  `@[ACCOUNT_ID|Name]` notifies that person, `**bold**` and `` `code` `` are formatted, a bare URL is a link, and
  lines starting `- ` make a list. Plain text is sent exactly as before.
- **`atlas track comments KEY` and `atlas track attachments KEY [--out DIR]`.** The first prints every comment as
  text, with mentions as `@Name`. The second lists an issue's attachments and, with `--out`, saves the files. A file
  name that would leave the folder, or that Windows treats as a drive, stream or device (`C:x`, `NUL.txt`, a trailing
  dot), is refused; a second attachment with the same name is saved as `ID-NAME`, not over the first. Terminal escape
  characters are stripped from what is printed. `create --sprint none` is refused, and a repeat create is caught
  across lanes (same project, summary and parent). A URL keeps a balanced `)`.
- **A score can have its own explore cadence.** `orchestrate.judge.explore_every_by_score` (for example `{"4": {"every": 2, "launches": 30}}`) makes every Nth routed launch at a demand score the explore launch for that score's first M launches, then `explore_every` applies again. The counters persist beside the explore counter, and the denial and context lines name the cadence and the launches left. Bad scores or counts are config errors naming the key (#468).

### Fixes

- **A memory hub keeps its file name when a sibling hub is deleted.** After a hand-deleted hub, the rebuild no longer hands a surviving hub's name to a different topic, so links to it from notes and briefs still point at the same memories.
- **Two `atlas track` comments or creates sent at the same moment make one.** The second waits for the first and is then
  refused as a repeat. A journal that cannot be read now stops an applied comment or create (`--again` sends it
  anyway) instead of switching the repeat check off.
- **Reads of files in a linked git worktree cost less.** Git's files are read once per checkout, not on every read.
- **`atlas track comment` and `track create` say how the body will be built, and warn when markup would post
  literally.** The dry run names the builder (`body: adf-rich` or `body: adf-plain`); `track check` reports whether
  rich bodies are supported; a build on the plain builder (none ships today) would warn before `--apply` when the body has `**bold**`, `` `code` ``, a
  `- ` list or a link.
- **A subagent starts sooner.** The SubagentStart hook used to read the store's lane list twice for every agent it
  started. It now reads it once, and reads it again only after the store changes. On a copy of a real store, a
  6 KB launch brief now answers in about 125 ms at p50 instead of 150 to 160 ms, and real launch briefs in about
  70 ms instead of 100 ms. The cost stays flat as the brief grows from 1 KB to 24 KB.
- **A handle store commits without waiting on the disk.** It opens the index database in WAL with synchronous NORMAL, as
  the store does, so a 120-file PR digest no longer costs 3 or 4 disk syncs per file: its route test fell from 9.5 s to 2.4 s
  on Windows and from 33 s on a Linux container. The serve-log property tests send the same random texts through the text
  each exit and panic line is built from, and keep a sample through real files: 17 minutes became 8 seconds.
- **Track writes check for repeats more carefully.** A dry run of a tracker comment or create now says so when it could not read the journal to look for a repeat, instead of saying nothing. The lock that makes two simultaneous writes one no longer depends on the store file already existing. A worktree's git link rewritten to the same length within one clock tick is now noticed by the checkout cache.

## v0.13.0

### Highlights

- **atlas works in more clients.** Clients without hooks (Claude Desktop, claude.ai, Zed) get a `pull` profile, and
  atlas's hooks now run in GitHub Copilot, OpenCode, Codex and Gemini CLI. `recall` with no arguments answers where
  the work stands.
- **C++ joins the code index,** from atlas's own scanner, scip-clang or clangd, with a trust gate on anything that
  runs a compiler.
- **The enforced task judge covers reviewers, research and other launches,** and a new memory no longer stalls
  every hook for 30-47 s.

### Features

- **atlas's hooks run in GitHub Copilot, OpenCode, Codex and Gemini CLI, with any model.** `atlas --hook
  --client NAME` answers each client in its own hook format. Long tool results become digests, each prompt
  gets its recall, and the session card and the merge gate work there as in Claude Code. The files under
  `clients/` are ready to copy: Copilot's hooks file (CLI, VS Code and the app), an OpenCode plugin, and the
  Codex and Gemini CLI hook settings. The wiki page Other MCP clients shows what works where. Copilot's
  payloads are replayed by tests and Codex's SessionStart and UserPromptSubmit are verified; the rest follow
  each client's documentation and are marked untested.
  Thanks to @serkankose (#29).
- **C++ in the code index.** C++ files get definitions, kinds and item ranges from atlas's own scanner, with
  nothing installed. With scip-clang on `PATH` and a `compile_commands.json`, `symbol` gives references and
  callers too. scip-clang runs the compilers that file names, so it runs only where you allow it:
  `code.roots[].cpp.trust` is off by default, `"ask"` runs it once you approve the file with
  `atlas trust cpp ROOT` (asked once at session start, again after it changes), and `"always"` runs it
  anyway. A compiler inside the repository, or an argument outside what indexing needs, is always refused.
  Thanks to @serkankose (#30).
- **atlas's questions come first.** The project, orchestrated-mode and C++ questions now open the first
  reply, before the task, rather than after a long first turn.
  Thanks to @serkankose (#30).
- **atlas tells you when it has stopped.** If every atlas server of a Claude Code session has exited, or a `/clear` after a plugin update dropped it, the next prompt says so once: run `/mcp`, or restart with `claude --continue`. Before, every hook failed silently.
  Thanks to @serkankose (#32).
- **Hooks other than the per-call ones are command hooks that hand their event to the session's own server.** PreToolUse and PostToolUse, which fire on every tool call, stay `mcp_tool` hooks: no process per tool call (a command hook costs about 90 ms an event on Windows). The other events are `atlas --hook`. A subagent's brief, the caps, a launch's dogfood row, a compaction card and what was already said stay in one process across the two, on Linux, macOS and Windows (a Unix socket, a named pipe on Windows that only the user's own account can open). When the server cannot be reached, the hook runs in its own process. Only atlas processes started below the session's own Claude Code may send events to the server. Where how Claude Code starts a hook was measured (Linux and Windows), `atlas --hook` run through a shell below it, such as from the Bash tool, does nothing and says so, and the server drops its event; other clients' hooks (Copilot, Gemini CLI, opencode, Codex) are never judged that way. This stops an accidental run; a deliberate `exec atlas --hook` from the Bash tool looks like a hook on both, an exposure the `mcp_tool` hooks did not have. On Windows the hook writes only to a pipe its own account owns. A hand-installed setup whose hooks are all `mcp_tool` or all command hooks is named per event by `atlas doctor` and the session's first prompt, not rewritten.
  Thanks to @serkankose (#32).
- **On macOS a hook reads its Claude Code by process, not by a `ps` of the whole table.** The lineage walk reads each ancestor by pid (the parent from `sysctl(KERN_PROC_PID)`, the name from argv[0] via `KERN_PROCARGS2`), so a warm command hook costs about 4 ms an event instead of about 110 ms.
  Thanks to @serkankose (#32).
- **A pull profile for clients without hooks.** Claude Desktop, claude.ai, Zed and any client atlas does not know
  now get the `pull` profile: `recall`, `remember` and `journal` describe when to call them, `hook` is left out of
  the tool list (a model's call of it is refused), `journal` files to `inbox:<client>` without a lane, and the
  project card comes with a conversation's first answer where atlas can tell conversations apart (a Codex
  session, or a Claude Code process); Claude Desktop, claude.ai and Zed send no such key, so they get a one-line
  pointer to `recall` at the end of every answer instead of the card. Claude Code and Codex keep today's surface (`full`)
  byte for byte. Choose with `atlas --profile full|pull|slim`, `ATLAS_PROFILE`, or `profiles.by_client` in
  atlas.json; `atlas doctor` and the server log say which was chosen.
- **`recall` with no arguments answers where the work stands.** The project card (live lanes, open questions,
  the queue, the newest handoffs) in every profile, instead of an error.
- **Repeat answers are never compared across conversations.** A client that runs one server for many chats no
  longer gets `unchanged since call #N` pointing at another chat's answer: repeats are compared per hooked agent,
  per `_meta` session (Codex), per process for Claude Code and Codex, and not at all otherwise.
- **C++ definitions from clangd when scip-clang does not run.** A C++ unit is indexed by scip-clang when it is
  found and the root's `cpp.trust` allows it; otherwise by clangd, when installed, for definitions, kinds and
  item ranges; otherwise by atlas's scanner. clangd reads the same `compile_commands.json`, so the same
  `cpp.trust` gate holds it back, and it is started with no `.clangd` config, no background index and no
  `--query-driver`, so it starts no compiler. The gate refuses a database that names a network or device
  path before any filesystem call (one classifier: only a relative path, a drive path or a `/` path that is
  no `//`, `/\` or `/??/` is plain, so `\\host\share`, `\??\`, `\Device\`, `//host` and every other spelling
  are refused, in any value of a flag, `=`-nested ones included; the gate covers the database, not source
  text, so a `#include "//host/share/x.h"` in a source file can still reach the network when clangd on
  Windows opens it; a `command` entry is split by the host's rules, the ones clangd and scip-clang use
  there (readers built natively for the host, LLVM 15 to 19; a Cygwin-built reader on Windows uses the GNU
  rules): LLVM's `TokenizeWindowsCommandLine` on Windows (backslashes literal except a run before `"`: 2n give
  n and the `"` quotes, 2n+1 give n and a literal `"`; `""` inside quotes is one `"`), clang's GNU-style
  parser elsewhere (a backslash escapes the next character, inside double quotes too), so CMake's native
  Windows paths are read; a control character, an unterminated quote, a trailing lone backslash off Windows
  or an empty word refuses the entry, and the refusal names which), and one whose flags write a file at a
  path the database chooses (`-gsplit-dwarf`, `-gen-reproducer`, `-MF`, `-MD`, `-MMD`, `-MJ`, `-fmodules-cache-path=`, `-ftime-trace`, profile and
  dump flags; `-o` only as a relative path below the entry's folder). clangd was exercised only with a
  scripted language server, not a real one. The unit's note names the one that served it.
- **The enforced task judge covers every agent kind.** The launch hook now scores, checks and logs reviewer,
  research and other launches as well as builders, with a `kind` field on every dogfood row (a row without one
  reads as a builder's). A reviewer or research launch is held to its pick; an `other` launch is logged and never
  denied for its pair; a launch with no pick is admitted and logged with the reason. The explore cadence, the
  climb and the counter stay builders' (a non-builder row never counts, on every path, including a row held
  until the answer is sent and a launch with no log), and an owed outcome on the compaction card names the kind
  (an `other` row has no outcome and is never owed). `note op=judge` takes an optional `isolation` and reports
  the pick the hook enforces for every kind.
- **A reviewer whose brief is `BRIEF_REVIEW_*.md` is scored.** The judge no longer answers "the prompt names no
  brief file" for it. The brief is chosen by kind: a reviewer prefers its `BRIEF_REVIEW*.md`, a builder is scored
  on a non-review brief only (naming only a review brief fails `require_brief`), other kinds prefer a non-review
  brief.
- **Launches with no pick are held to Brandon's-call tiers; guessed kinds are gone.** A reviewer, research or
  other launch with no pick at `xhigh` or `max` effort needs `Judge: brandon-named`. A fork, an Explore or Plan
  agent with no `Kind:` line, and a launch whose description says "review" are `other` and never denied for a
  pair; the description is no longer read as a kind.
- **A launch at its pick prints nothing.** The enforced judge says nothing when a launch matches its pick, for every
  kind (the builder's match line is gone too); the dogfood row is still logged. Denies, explore, climb, continue and
  Brandon's-call notices keep their text. A reviewer, research or other launch at `xhigh` or `max` effort that passes
  no model is now held to the Brandon's-call check too.

### Fixes

- **`atlas` started through a link now finds its binary.** A link to the plugin's `bin/atlas`, such as
  `~/.local/bin/atlas`, said the release had no prebuilt binary for the machine: the launcher looked beside the
  link. It now follows the link first.
  Thanks to @serkankose (#29).
- **A new memory no longer stalls every hook for 30-47 s.** Writing a memory file rescanned its source and
  rebuilt the memory tree on the one thread that answers hooks, so each event queued behind it and the gate
  refused launches on its budget. The re-index of an edited note now runs on its own thread with its own index
  store, started with the server (it opens its store and loads the tree encoder at start-up, and finishes what is
  queued when the server shuts down). Paths sent twice are indexed once; a failure still lands in the miss log.
  The tree's text vectors are cached in the memory store by text hash, under the key of the encoder that made
  them (a failed model load is never cached under the model's key), and rows for edited or removed memories are
  pruned, so a rebuild after one new memory embeds that memory only. A queued event's `hook_gate` reason names
  the worker's step (`after/reindex`). A launch the gate refuses on its budget no longer leaves a dogfood row
  or moves the explore counter.
- **A memory tree never mixes two encoders' vectors, and a hook panic no longer stalls the hooks behind it.**
  When the configured model failed to load (a lock, low memory) while its cached vectors were still on file,
  a rebuild placed new memories with lexical vectors against cached model ones; the tree now uses one encoder's
  vectors throughout. A panic in hook code no longer waits for queued note re-indexes before the next hook is
  answered, and notes written after the panic are re-indexed again. A fresh server no longer rebuilds a memory
  tree an earlier run left settled on its first read, unless the tree's hub files changed since (a deleted or
  edited hub is rebuilt).

## v0.12.0

### Highlights

- **`atlas track` can write to Jira and Confluence.** Comments, transitions, edits and page updates, each a dry-run
  until `--apply`, behind a write token and an allow-list of its own. Replies are one line: on the synthetic
  fixtures in the wiki, a comment as dry-run then apply costs the model 350 tokens against 1470 for the Atlassian
  MCP (a comment row of `cargo xtask write-cost`; the transition and edit MCP replies are assumed, not measured).
- **Goals are atlas records with gates that are checked.** A goal's gates and aims are evaluated from `metric:`
  lines in measurement journal entries, and a gate with no measurement reads "not measured", never met.
- **The task judge is tunable and follows a fix round.** `orchestrate.judge.explore_every` sets the explore
  cadence, a fix-round climb goes up one rung from the run that failed, and a continuation is re-judged on the
  work that is left.
- **Python and Go get definitions from their language servers** where no SCIP indexer runs, and the session
  budget now binds command-hook clients too, with set-up for Codex (verified), Zed and Claude Desktop.

### Features

- **The task judge never drops its classifier silently.** When the classifier is on but cannot score a launch,
  `note op=judge` and the launch hook say `classifier unavailable: <reason>` (no brief named, a missing brief,
  the weights or the encoder), and rule A's pick is labelled as the fallback. When it scores, its pick is the
  answer. The judge scores the brief file a launch prompt names (and any brief on its `Builds on:` line), not the
  prompt; a missing brief is an error.
- **Builder launches name their brief.** With the classifier on, a builder launch whose prompt names no
  `BRIEF*.md` file, or a missing one, is denied with how to fix it (`orchestrate.judge.require_brief`);
  `orchestrate.judge.require_header` also asks for the judge header (`Acceptance:`, `Deliverables:`,
  `Captures:`, `Art:`), and `orchestrate.judge.speculative` routes a brief that names no acceptance tests to its
  own pick. `require_header` and `speculative` are off by default.
- **The enforced judge follows the speculative rule and named explores.** In enforced mode a speculative brief
  is admitted at the speculative pick (logged, not counted); `Judge: explore <model>/<effort>` admits any valid
  pair but the pick when the explore launch is due, and `Judge: climb <model>/<effort>` admits a fix-round
  climb only above the pick (model, then effort), after the speculative and no-pick rules, logged as a climb
  and not counted, so a due explore stays due. A malformed explore or climb line is
  denied with the expected form, and string explores in the dogfood log seed the explore counter (legacy `"climb ..."` strings are skipped). The brief rule and the enforced judge hold only launches that are
  builders by a `Kind:` line, agent type or worktree, so forks and web fetches are not denied. The judge's
  answer line is a pasteable `Judge:` line, the advisory note compares with the classifier's pick, and a
  Brandon-named launch logs why the classifier could not score.
- **Goals are atlas records.** A goal is a record `goal:<slug>` (kind `goal`) in the lane that carries its
  journal: the text verbatim, each `AMENDED` paragraph verbatim, and a ```` ```goal ```` spec block of `gate`,
  `aim`, `report`, `lane`, `step`, `cadence` and `stall` lines that atlas checks for grammar and stores as sent,
  never deriving one from the text. `note op=goal action=show|set|amend|pause|resume|drop` reads and writes it
  (one active goal per project; `done` is refused until the met check lands); a spec write also appends a
  `goal` journal entry with the version's sha. `atlas goal seed --from-memory KEY [--spec FILE]` copies a
  memory's quoted goal text and its amendments into the record once. A goal's issued met token reads `issued`
  on every store read.
- **The task judge's explore cadence is a setting.** `orchestrate.judge.explore_every` (default 5, at least 2)
  sets how many routed builder launches pass between explore launches; a value below 2 is a config error that
  names the key.
- **A fix-round climb goes up one rung from the run that failed.** `Judge: climb <model>/<effort>` is admitted
  only at the next rung above the lane's last dogfood row on the ladder haiku/medium < sonnet/medium <
  sonnet/high < opus/medium < opus/high < fable/medium < fable/high (after a failed explore below the pick, or a
  failed continue of one: back at the pick, at most fable/high). A `Judge: brandon-named` row is a climb base like any
  row: the climb goes one rung above the pair the user named. fable/high is the top rung. Any other climb, or a climb with no prior row for the lane, is denied
  and the denial names the allowed pair.
- **fable/max and any xhigh or max effort are the user's call.** The judge may suggest one (`note op=judge` says
  to ask, and its answer carries `needs_brandon: true`). A launch at one is admitted only with
  `Judge: brandon-named`, and without it the launch may run at the top rung under it.
- **`Judge: continue` resumes a lane after a context-cap or infra stop** at exactly its last row's pair. It is
  logged with `continue` true and never counted toward the explore.
- **`atlas track` writes to Jira and Confluence: a comment, a transition, an edit (assignee, labels, sprint) and a
  page update**, also as the MCP tool `track_write` (its own tool, marked as a write; `note` stays read only). Every
  write is a dry-run that shows the exact request until `--apply`; it needs a write token of its own
  (`jira_write_token_env`, `confluence_write_token_env`, `pat_write_env`) and a per-project or per-space verb
  allow-list (`writes`), checked for Jira against the issue's real project (one read before each write, so a moved
  issue's old key is not trusted); an applied write is journaled once. A comment is not sent twice within ten minutes
  without `--again`, a transition to the current status sends nothing, and a page update reads the version first,
  never overwrites, and with `--section HEADING` edits only that section, scoped to its layout column or table cell;
  the model sends only the section. Replies are one line. `cargo xtask write-cost` measures them against the
  Atlassian MCP's replies (`wiki/Project-tracking.md`).
- **Goals are evaluated from metric lines.** A `measurement` journal entry may carry lines
  `metric: <metric> <value> <unit> [arm <arm>] @<commit> <quiet|contended>`; the journal tool refuses a
  malformed one with the reason, and warns when another entry kind carries them (they feed nothing there).
  `goal::evaluate` reads them for a goal's gates and aims: a `quiet` gate skips contended lines, a gate over
  arms takes the newest commit with every arm and its worst (or median) arm, a newer partial set is reported, not
  used, a gate never fed is "not measured" and never met, and aims never decide met. It also gives the met
  counts, the work-order step, each serving lane's last entry time and deltas against the goal's last
  checkpoint. The journal tool no longer writes `entry=goal` (only a goal version does), and the goal seed reads
  CRLF memory bodies and applies `set`'s checks to what it copies.
- **Language servers index definitions where no SCIP indexer runs.** When a unit's SCIP indexer is missing or
  fails, the code index asks the language's server, when one is found, for each file's definitions
  (`textDocument/documentSymbol`) at index time, never at query time: Python's basedpyright-langserver then
  pyright-langserver, Go's gopls. The order per unit is a prebuilt `index.scip`, the SCIP indexer, the server,
  the scanner, which still fills what the server leaves out. A server gives definitions and item ranges, no
  references. Answers are cached per file in the code dir, so a later run asks only the files that changed; the
  edit hook never starts a server. One server runs at a time, at below-normal priority, at most 8 requests in
  flight, killed at `code.timeout_s` (a watchdog kills one that stops reading its input 5 s later); with `orchestrate.runq_root` set, indexing waits while runq holds a heavy
  compile. `code.indexers` names a server by its tool name (a path, or `false` to turn it off), the unit note
  reads `basedpyright 1.40.2 (lsp)`, `atlas --recall-check` counts the definitions a server gave, and `atlas doctor`
  says per language which indexer wins or what it looked for. On Windows, Python is no longer scanner-only
  when basedpyright or pyright is installed.
- **A `Judge: continue` launch is re-judged on the leftover work.** The continuation brief is scored by the
  classifier like a routed launch and the launch is admitted at that pick, below, at or above the run it
  continues (fable/high is the cap; a user-tier pick still needs `Judge: brandon-named`). It still needs a prior
  row for the lane, accepts `after <run>` (the word `after` in any case), is never an explore and never counted.
  A failed continuation climbs one rung from its own pair, except when it continues an explore below the pick
  and also ran below the pick: then the climb goes back to the pick, as after the explore itself. With the
  classifier unavailable a continuation is admitted only at the continued run's pair, as before. Its dogfood
  row logs `continue` true, `continued_pair` and `continued_run`.

### Fixes

- **The code index no longer serves a file's old item ranges as current.** A file edited while the index runs
  is no longer reported as indexed by that run, and it is indexed again as soon as the run ends, not at the next
  safety-net walk or after a restart. Servers that share one index no longer take turns re-indexing a root, and
  one change costs one run, not one per server.
  Thanks to @serkankose (#21).
- **A code root whose folder is missing or was removed now shows Failed, not Idle.**
  Thanks to @serkankose (#21).
- **No test points the developer's own status line at a test binary.** The hook and update tests no longer touch
  the developer's status-line setting.
  Thanks to @serkankose (#26).
- **The resume card no longer trusts a handoff over what came after it.** For each live lane it names the entries
  written after the lane's newest handoff first, then at most one recent ruling of another lane that names it (by
  ref, a `lanes:` meta, or the lane's name as a whole word; a key such as `GOAL:0034` cites a record and does not
  count), with the line's room split between the lanes. It marks a next step a later merge, commit or approving
  review finished as superseded (a review asking for changes does not), shows the active goal record's newest
  amendment beside an active `/goal`, and lists held launches whose release came as owed now. In a new session it
  flags the previous session's agents that never finished, read from its subagent transcripts, as "orphaned by
  restart?" (the journal's launches with nothing after them when the transcripts are gone). The work queue line
  comes before these lines, so they no longer push it off the card.
- **`recall lane=X` shows every entry newer than the lane's handoff first**, whole or by title, and the recent
  rulings of other lanes that name the lane or supersede its records after the lane's own state.
- **A note or commit whose first line is `queue: KEY done`, or a `closes:KEY` ref, closes a queued key**;
  `queue: KEY done when X` is a condition and closes nothing.
- **A hold's `until:` must be met whole, as words**; a one-word condition only from the hold's own lane.
- **`recall key=memory:SLUG` reads the memory record `SLUG`**, also as `memory:SLUG@hash`.
- **The session budget binds command hooks too.** `recall.session_budget_tokens` now counts what earlier
  `atlas --hook` processes of the same session injected, so a client that runs a process per event (Codex, any
  command-hook setup) is capped per session as the plugin's hooks are, not per prompt. Each logged injection now
  holds every byte its answer sent (the pointer header and "+N more" line too), and the server re-reads a session's
  injections at every prompt, so a server and command hooks sharing a session dedupe and charge alike. The SessionStart and
  UserPromptSubmit hook contract for clients other than Claude Code is pinned by tests and documented on the new
  wiki page Other MCP clients, with set-up for Codex (verified), Zed and Claude Desktop (from their documentation,
  not yet run against atlas).

## v0.11.0

### Highlights

- **Open questions close themselves.** A decision or answer that names a lane's open question now closes it,
  `recall op=status` shows each question's age and flags the stale ones, `recall op=sweep` lists those that look
  settled with their evidence, and a question can be deferred to a date or the next session.
- **A slow hook queue no longer stalls a subagent.** When a gate check overruns its budget, only launches,
  resumes and merges are still refused; every other call goes ahead with a one-line note, and the refusal names
  the slow phase.
- **The task judge has an enforced mode.** With `orchestrate.judge.mode: "enforced"`, the launch hook scores each
  builder brief itself, denies a launch off the pick, keeps the explore counter and logs every launch.
- **`pr_events.autostart` keeps the PR listener running**, started with each session and held to one by a lock,
  and `pr_events.repos` picks which repositories it serves.

### Upgrade notes

- **Restart running Claude Code sessions after this update.** The plugin's MCP server entry moved into
  `plugin.json`. A session started before the update, on a plugin folder updated in place, loses atlas's tools
  at its next `/clear`; a new session connects as before.
  Thanks to @serkankose (#24).

### Features

- **`pr_events.repos` picks the repositories `atlas pr-events serve` serves.** An optional list of `OWNER/NAME`
  (github.com) or `HOST/OWNER/NAME` entries; the listener forwards and files events for those only, so a project
  with many repositories no longer has to drop `remote` from the ones it does not want served. Empty by default,
  which serves every repository with a remote, as before. An entry that names no repository of the project is
  reported at start.
- **`pr_events.autostart` starts the listener with the session.** With it on, each session's start runs
  `atlas pr-events serve` in the background when no listener runs for the memory store, so the listener no longer
  dies with the shell it was started from. No OS service is installed. A lock beside the store, held by the
  listener for its life, keeps it to one, even when two sessions start at once, and a listener that exits is
  started again by the next session. The listener gets none of the session hook's own stdio, so the hook's
  output ends when the hook does. When the last listener ended on an error, the next start line quotes it. Off
  by default; it needs `pr_events.port`.
- **Context limits can differ by model within an agent kind.** `orchestrate.kinds.<kind>.models` maps a model id
  or family alias (`haiku`, `sonnet`, `opus`, `fable`) to its own `limit`, `handoff`, `handoff_pct` and `window`,
  so a Haiku builder can hand off near 90,000 tokens while an Opus builder keeps 285,000. The model and the
  matching are those of `compact.model_windows` (an exact id beats an alias); unset keys fall back to the kind's
  values, and a model with no entry behaves as before. The handoff and hard-limit messages name the entry that
  applied, for example `haiku builder: 90,000 (orchestrate.kinds.builder.models.haiku)`.
- **Haiku 5.5's built-in window is now the inferred one (1,000,000), not 200,000.** Claude Code runs Haiku 5.5
  subagents past 200,000 context tokens, so the compaction guard no longer treats them as 200,000-token models.
  Haiku 4.5 and older keep 200,000; `compact.model_windows` still overrides either.
- **Open questions keep up with themselves.** A `decision` or `answered` journal entry that answers an open
  question of its lane (or a numbered sub-lane) now closes it: a line or bullet leading with its Q-id such as
  `Q-RIVER-3`, `answers <key>`, or a ref to its key. A passing mention ("Q-X-1 settled; Q-X-2 still open") closes
  only the leading one, and a question's own Q-id is the one leading its title, so a follow-up titled
  "Q-X-2: follow-up to Q-X-1" stays open. atlas adds the `answers` ref, says so in the reply, and lists the
  lane's questions still open with their age and how to close one. No writer has to remember the ref.
- **A wrong close has an undo.** `journal entry=reopen` with `refs: ["reopens:<key>"]` opens the question again;
  a later answer closes it as before.
- **Stale questions show their age.** `recall op=status` lists each open question with its age in days, flagging
  those past `memory.question_stale_days` (default 3) as `stale`; the resume card marks a stale one as
  `KEY (5d, stale)`. A card with nothing stale is byte for byte as before.
- **`recall op=sweep` finds questions that look settled.** Each comes with its evidence: a later decision, answered
  entry or ruling naming it or sharing its key terms, a merged PR recorded in the lane after it, or the lane idle
  past the stale age. It closes nothing on its own and prints the one `journal entry=answered` call that closes
  the ones you choose. The resume card says `N questions look settled: recall op=sweep` when there are any.
- **Questions can be deferred.** `journal entry=defer` with `refs: ["defers:<key>"]` and `until: <time>` or
  `until: next-session` (the owner's next session start, never a subagent's), plus an optional
  `proceeding_with: <option>`, parks a question: it stays open but leaves the stale flag and the sweep's idle
  signal. When it comes due, the resume card lists the due ones together with their `A) ... B) ...` options and
  the option work went ahead on, ready to ask as multiple choice; `recall op=deferred` lists them all. An answer,
  or a decision naming it, still closes it.
- **An enforced mode for the task judge's dogfood phase (#412).** With `orchestrate.judge.mode: "enforced"`, the
  launch hook scores each builder brief with the work classifier itself, the same scoring `note op=judge` does
  (the two share a score cache, so a brief judged first is not embedded again). It denies a builder launch whose
  `model` or `effort` is off the pick, or that passes no `effort`, and names the pick in the denial. A
  `Judge: brandon-named <model>/<effort>` line allows the named pair. The hook keeps the every-5th explore
  counter beside the memory store, seeded from the log: while the explore launch is due, only a launch one rung
  below the pick with a `Judge: explore` line is allowed. Each admitted builder launch appends one row to
  `orchestrate.judge.log` with `outcome` null, and the agent id is filled in when the agent starts. A row whose
  outcome is still null shows as an owed step on the compaction card. `enabled: true` alone keeps meaning
  advisory.

### Fixes

- **Opening the atlas repository in Claude Code no longer warns about `CLAUDE_PLUGIN_ROOT`.** The plugin's MCP
  server entry now lives in `plugin.json`, so the repository's root no longer holds a `.mcp.json` that Claude
  Code also reads as a project server.
  Thanks to @serkankose (#24).
- **A subagent that compacts keeps its atlas continuity.** Its compaction writes a checkpoint on the agent's own
  lane (`agent:<id>`), the summary gets atlas's compaction instructions, and the checkpoint card is given on the
  agent's next tool call, also when Claude Code ran no PreCompact for it (seen from the transcript). Chain keys
  of a subagent's transcript now resolve.
- **PreCompact, SessionStart and SessionEnd have a longer hook budget.** At least 8 s, so a slow first store
  open no longer loses the compaction instructions or the session card. Other hooks keep `hooks.budget_ms`.
- **The review merge gate sees more merges.** `gh api -X PUT .../pulls/N/merge`, a merge inside a shell's `-c`
  or `-Command` string, and a merge split over a line continuation are checked like `gh pr merge`.
- **Work after a hook's answer no longer drops or stalls.** An edit's re-index refused by another writer's lock
  is retried later, and opening the index store stops at the hook's deadline.
- **The card's live-agent line reads merge notes more exactly**, and a launch the watchdog refused leaves no
  open worktree ledger row.
- **The server log keeps a line written while two rotations pass.** An appender paused between opening
  `atlas-server.log` and writing its line, while other servers rotated the log twice, lost the line with the
  replaced file; it now checks the file it wrote to is still the log or `.1`, and writes the line again if not.
- **The agent cap names the right Claude Code process as an agent's owner.** A `node` or `npx` shim between
  Claude Code and the server is no longer taken for it, and a parent process id reused by an unrelated
  process (it started after its child) is not climbed to, so live agents are no longer listed as released
  when a shim exits.
- **A rejected agent launch leaves `atlas queue list` and `recall op=status` at once.** A launch the harness
  refused and that was never relaunched showed as `[launched, not started]` for up to two minutes; the
  listing now reads the session transcript for its refusal.
- **`code.roots[].exclude` leaves excluded files out of the index report too.** A whole-workspace index's
  excluded documents no longer count in the stats line, as packages the root defines, or as a language unit.
- **`atlas slice` takes a selector value as the shell gave it.** `--grep ' '` searches for a space and
  `--grep '"x"'` for the quotes; `recall`'s arguments still drop one pair of quotes and outer spaces.
- **What 0.8.0 changed in `atlas slice` errors, now noted.** Since 0.8.0 an unknown flag no longer takes the next
  word as its value (it is named in the error), two selectors at once are refused, and an error names a
  selector without its leading `--`.
- **The gh user's login is matched on its own host only.** When the listener serves repositories on github.com
  and on a GitHub Enterprise host, a comment by someone on one host who shares the gh user's login on the other
  is now heard instead of dropped: the host is read from each delivery's repository URL. The listener also asks
  every host for its gh user at once, so an unreachable host delays the start by one timeout, not one per host.
- **A slow hook queue no longer refuses every call of a subagent.** When a gate check runs past its budget,
  only a launch, a resume (`SendMessage`) or a merge is still refused. A subagent's other calls go ahead, with
  one line saying the check was skipped, and the next call is checked again. A refusal's reason now names the
  slow phase and its milliseconds, or the queue wait and the hook ahead of it. A call the watchdog already
  answered is not worked, so a backed-up queue clears instead of refusing every retry.
- **`atlas --hook-report` shows gate timing.** Per event (a subagent's listed apart): p50, p95 and max time
  from arrival, the queue's p95, refusals, overruns, and the slowest phase.

### Security hardening

- **Registry logins are on the deny-list.** podman's `containers/auth.json` and Docker's
  `.docker/config.json` hold registry credentials; atlas now refuses to read them or keep their output
  as a handle, judged by the folder that holds them, since their names alone are too common to deny.

## v0.10.0

### Highlights

- **Copilot and other bot reviews no longer end a PR wait, and your own agents' comments no longer wake you.**
  `atlas pr-events serve` drops events from bots and comments by the gh user it runs as, while a person's
  review, yours included, still meets the wait. The new `pr_events.ignore_logins` key silences other chosen
  reviewers.
- **An agent that died in a reboot, or with its Claude Code session, is no longer listed as holding a cap
  slot** in `atlas queue list`, `atlas queue next` and `recall op=status` (worktree gc still waits for its
  finish or `stale_minutes`), and `atlas queue release` now takes the slot number shown in the listing, an
  agent id or a lane.

### Features

- **`pr_events.ignore_logins` silences chosen reviewers.** An optional list of GitHub logins, compared without
  case, whose reviews, review comments and PR comments `atlas pr-events serve` drops: they meet no wait and
  surface no notice. Empty by default.
- **`atlas queue release` takes a slot number or a lane, as well as an agent id.** Each launch gets a slot
  number when its agent starts, and keeps it: the held-slot listing shows it (`#2`) the same way with or
  without `--lane`, and after other agents start or finish. `atlas queue release 2` (or `#2`), `atlas queue
  release ID` or `atlas queue release LANE` frees that slot and prints the agent it released; a row listed
  released can be named too. A number no held slot carries is refused, and so is a lane held by more than
  one agent, which lists each of them. With `--transcript PATH` the selector is an agent id in that session.
  An agent launched before this release has no slot number (it shows as `--`) and is released by its agent
  id or lane.

### Fixes

- **Bot reviews and comments no longer end a PR wait or wake the orchestrator.** `atlas pr-events serve` now
  drops a review, review comment or PR comment whose GitHub user or sender type is `Bot`, so a Copilot review
  (login `Copilot`, no `[bot]` suffix) no longer meets a `review pr#N` wait, and bot review comments and PR
  comments no longer surface notices. A login ending in `[bot]` is still dropped. A person's review still meets
  the wait.
- **Your own agents' replies no longer wake you.** The listener reads the gh user once at start (`gh api user`,
  asked of each host served, so a GitHub Enterprise repository asks its own host) and drops review comments
  and PR comments by that user, so builders replying as the same user stay quiet. A review by that user still
  meets the wait, since the gh user is also the person reviewing. Enterprise Managed User logins (`jdoe_acme`)
  are read too. When gh is not logged in it says so at start and only the other rules apply.
- **A cap slot held by an agent that died in a reboot, or with its Claude Code session, is no longer listed
  as held.** Its transcript never ended, so `atlas queue list`, `atlas queue next` and `recall op=status`
  counted it until `stale_minutes`. They now count an unfinished agent as released when the machine booted
  after its last write, or when the process that ran it is gone (the resident server names it as `owner:` on
  each launch entry, only when the first process above it, past any shell or launcher, is `claude`, `node` or
  `bun`). Without such evidence the agent still counts. Worktree gc does not use this evidence: it keeps a dead
  agent's worktree until its finish is recorded or `stale_minutes` passes. The listing shows such an agent as
  `released: boot after last write` (or `owning Claude Code process gone`), and the json `held_slots` rows
  carry `agent`, `slot` and `released` (a released row is not `running`).

## v0.9.0

### Highlights

- **A quoted `|`, `$`, `;` or `(` in a shell command no longer crashes the atlas server.** A routed command such
  as `grep -n "a\|b\|c" file` could overflow the hook thread's stack and take atlas's tools and hooks out of the
  session; the check now always ends.
- **`code.roots[].exclude` keeps a package out of the code index.** A package that hangs its indexer is skipped
  outright instead of costing the indexer's whole timeout on every reindex.
- **An agent launch Claude Code rejects no longer holds its cap slot**, and `recall op=status` and `atlas queue
  list` show which agents hold the slots.
- **This release also carries everything listed under v0.8.0, which was never published on its own:** Jira and
  Confluence tracking with queue items from a JQL search, `atlas worktrees gc`, a fast and short
  `--token-report`, and the owned SQLite build.

### Features

- **Leave a package out of the code index with `code.roots[].exclude`.** Globs relative to a code root name
  folders and files the index leaves out: `["OctoPrint-Slow", "tools/gen"]`. Nothing below a match is walked,
  so a package that is its own unit gets no indexer run at all, instead of costing `code.timeout_s` on every
  reindex, and nothing in it is scanned. An indexer that reads a wider folder anyway (rust-analyzer over the
  Cargo workspace) has its rows for excluded files dropped.

### Fixes

- **A quoted `|`, `$`, `;` or `(` in a shell command no longer crashes the atlas server.** The hook check for
  git writes in a routed command (`grep -n "a\|b\|c" file`, `git log --format="%h|%s"`) recursed forever on
  the unclosed quote that splitting at those characters leaves. The hook thread overflowed its stack and the
  server aborted, taking atlas's tools and hooks out of the session. The check now always ends, still finds a
  git write after such a quote, and the hook thread has a larger stack as a backstop.
- **An Agent launch the tool rejected no longer holds its slot under the agent cap.** A refused launch kept
  counting against its lane until its timeout, so the next launches were refused or numbered past the cap. The
  cap now frees a slot as soon as the launch's error answer is in the transcript. `atlas queue list` and
  `recall op=status` (text and the json `held_slots` key) list the slots still held, so a stuck lane shows why.

## v0.8.0

### Highlights

- **atlas reads your Jira and Confluence, and turns a JQL search into queue items in one command.** `atlas track`
  reads issues, searches and pages with a token atlas never holds and prints a digest (a Jira issue about 17x
  smaller than its raw response on the test fixture, 30x on a live site). `atlas queue plan --from-jql` makes one
  queue item per ticket, and an item can wait on a ticket's status.
- **`atlas worktrees gc` cleans up stale worktrees, their build output and atlas's own Docker objects, and never
  loses work.** A dry run with sizes by default. Anything with uncommitted, unpushed or recent work is left alone.
- **`atlas --token-report` is fast and short.** On a 237 MB store a repeat report takes a median 1.71 s, down from
  133 s, and the default view is about 15 lines; `--verbose` prints the full report.
- **An owned SQLite binding, behind the `owned-sqlite` build feature.** It builds atlas over the vendored SQLite
  3.53.2 with ed25519-compact as its only crate dependency, and gives byte-identical answers to the default build.

### Features

- **An owned SQLite binding, behind a build feature.** `cargo build --no-default-features --features
  owned-sqlite` builds atlas on its own binding over the vendored SQLite 3.53.2 amalgamation, compiled by
  atlas's own build script with no build dependency: that build's only crate is ed25519-compact. The default
  build is unchanged (rusqlite, the same SQLite version). The two give byte-identical answers and open each
  other's databases. A source build with the feature needs a C compiler (MSVC, gcc or clang).
- **Project tracking: read Jira and Confluence directly, read-only, with a token atlas never holds.** Name the site and the environment variables in `project_tracking.atlassian` (Cloud API token or Data Center PAT); `atlas track issue|jql|page|cql` prints a digest (a Jira issue about 17x smaller than its raw response on the test fixture, 30x on a live site) and keeps the full response as a handle, `atlas track snapshot` writes a queue item's ticket status, and `atlas track check` and `smoke` confirm a setup while printing only shapes and sizes. Writes stay with the Atlassian MCP connector. See the Project tracking wiki page, which also lists the pieces not yet verified against a real site (the Confluence write probe, Confluence through the API gateway, Data Center `mypermissions` and the Cloud CQL next link).
- **`ATLAS_UNATTENDED` tells atlas there is no user, whatever client runs it.** A wrapper or SDK harness that is
  not Claude Code can set `ATLAS_UNATTENDED=1` so that no SessionStart offer is asked, or `0` to say a user is
  there. It comes before Claude Code's own `CLAUDE_CODE_SESSION_ATTENDED` and `CLAUDE_CODE_ENTRYPOINT`, covers
  every offer atlas makes now and any added later, and a value other than `0` or `1` is ignored with one line
  on stderr. See the Configuration reference.
- **A JQL search becomes queue items in one command, snapshots refresh, and items can wait on a ticket's status.**
  `atlas queue plan --from-jql QUERY [--kind K --priority P --order-from N --lane-from key|fixed:LANE --limit N]`
  makes one item per issue, with its lane and ticket the issue key, its title the summary and its snapshot taken from
  the same search, and skips an issue that already has an open item, so a backlog of N tickets takes one command
  rather than 2N. `atlas track snapshot --all [--older-than DUR]` fetches every open item's ticket again, once per
  ticket, and each ticket a waiting item's unmet ticket condition names (a failed fetch keeps the old snapshot and is
  reported), and snapshots now record the status category. An `--after`
  condition `ticket KEY STATUS` (a status name, or To Do, In Progress or Done) is met from the ticket's latest
  snapshot, with no `atlas queue met`. Every call is a read.
- **`atlas worktrees gc` cleans up stale worktrees, their build output and atlas's own Docker objects, and never
  loses work.** A ledger worktree whose branch is merged (or whose PR was merged or closed), with no running agent
  and no waiting queue item, is removed with `git worktree remove` (never `--force`), with its linked build
  folder and its `atlas-linux-target-*` volume and stopped `atlas-linux-test-*` container. A worktree in use is
  never stale: a running agent or waiting item holds it, the running agents cannot all be read, it has no commits
  of its own (new, not done, however far main moves), or it or its linked build folder changed within
  `worktrees.quiet_minutes` (2 hours by default; files are walked last, only for a worktree gc would touch, and
  the hourly notify-only run makes no quiet-period or guard walk; it only sums sizes, up to
  `worktrees.notify_gb`); the check runs again before each removal. A worktree holding any work
  (changed, staged or untracked files, ignored files outside its build folders and `worktrees.disposable`
  (default `target/`), unpushed commits, an operation under way, a lock, a stash on its branch, or a
  check git could not answer) is never removed; `worktrees.dirty` reports it (the default), deletes
  only its build output, or commits, pushes and verifies the work before removing it (refused for an untracked
  file over 10 MB, a denied name or a line that looks secret, in untracked files or added to tracked ones). Every
  delete goes through one guard that walks what it deletes immediately before (links and junctions never entered)
  and refuses on a checkout (`.git`, `.hg`, `.jj`, `.svn` or a bare repository, at any depth), a secret (a denied
  name, `.envrc`, a name that is not UTF-8) or a folder it cannot read: a worktree's whole tree (its ignored and
  build folders included, its tracked files passed over), the in-tree `target/` and the linked build folder. The
  plan makes the same walk only for a worktree it would delete from, and reports a refusal as work. A build
  folder that lies inside any git checkout (save a `CACHEDIR.TAG`-tagged one the repository tracks nothing in),
  or is, holds or lies in a checkout is never deleted, and one run goes at a time (an operating-system file lock). Other Docker containers and
  volumes are reported with their verified activity, never touched. Without `--apply` it is a dry run with sizes;
  `worktrees.auto_gc` runs it from the hook at most hourly and after a merged PR, and with it off session start
  says one line once the stale space passes `worktrees.notify_gb`.
- **Agents work lean by default.** The `orchestrate` skill's brief gains a "Work lean" step that an
  orchestrator puts in every brief: find with atlas's `symbol`, `lookup`, `grep` and `section` before reading,
  small edits, logs read by their tail, images downscaled before reading, briefs read once, shared scratch
  files prefixed with the lane, and `pr:N head:SHA` journaled when a PR opens. The `atlas` skill states the
  atlas side beside its context limits. An agent waiting on its own background job journals `waiting: <job>`,
  and the orchestrator leaves such a parked agent alone until its next notification (#327).
- **Review entries take GitHub's words.** `journal entry=review` reads `approve` and `approved` as `pass`, and
  `request_changes`, `changes_requested` and `changes` as `request changes`, in any case, and files the
  canonical verdict; any other word is still refused with the list (#325).
- **No built-in runq folder.** The restart point reads runq holders only when `RUNQ_ROOT` or
  `orchestrate.runq_root` names runq's state folder; no machine path is assumed.
- **The compaction card names the PR each live agent is working on.** A new `agents:` line lists each live agent
  with `PR #N @head7 (ready|draft)`. atlas finds the PR without the agent's help. It checks the lane's newest
  `pr:N head:SHA` journal entry of its own since the launch, then the declared worktree's branch, then a PR event
  filed for its head. As a last step it runs one `gh pr list` per repo and branch, all within 1.5 s together. A
  merged or closed PR is not shown. A failed lookup is named on one `prs:` line. The line names at most six agents,
  running ones first, then `+N more`, after the card's open, owed, rulings and files lines. The PreCompact
  instructions end with the same list, so the summary can copy exact numbers.
- **A parked builder is no longer shown as finished.** An agent the host no longer lists stays on the line as
  `parked (own job running)` while its own newest entry is a `waiting: <job> (<worktree or branch>)` note. On a
  shared lane an entry is an agent's own only when it names that agent's worktree or branch (#327). On a worktree
  reused by a later agent, the earlier agent no longer takes the later one's entries, and the worktree is named
  once. `pr:` entries are read in the `owner/repo#N` and `repo#N` forms too. A PR counts as merged or closed only
  when that word follows the `pr:` value (past any `head:SHA` words, as in `pr:N head:SHA -- merged as abc`) or
  is the `state:`/`verdict:` value, so a hand-back saying "Not merged." keeps its PR on the line. The gh lookup never runs past the hook's own time budget.
- **A checkpoint journaled to a work lane is found.** The card's `model:` line now accepts the model's checkpoint
  entry from an orchestrator's own lane when this session's transcript shows it wrote it, preferring the session
  lane (#324).
- **linux-test uses the CPUs it is given.** `cargo xtask linux-test --cpus N`, or `ATLAS_LINUX_TEST_CPUS=N` when the
  flag is not given, sets the container's CPUs and cargo's jobs to N (default 4); nextest runs max(N, 16) test
  threads, as `test-gate` does, since the tests mostly wait on processes of their own. N is a whole number of 1 or
  more, lowered with a note to the Docker VM's CPU count when above it; the startup line prints the count and where
  it came from. A scheduler that grants the run cores should pass the same number (#334).
- **`atlas --token-report` prints a short summary; `--verbose` prints the full report.** The bare report is about 15 lines: the calibration date and the answers the ratio is measured over, the measured ratio (mean and median), credit / cost / net, the "Where the savings live" rows under short labels (two or more sources under 1% of both the total credit and the total cost folded into one "small sources" row), the answers and ledger ratio of the 7 days to the newest logged day, and a pointer to `--verbose`. Every line fits 80 columns. Its figures are the full report's, computed once. `--token-report --verbose` is the report as it was, byte for byte; `--tsv`, `--repeats` and `--transcripts` are unchanged.
- **Dependencies are built once, locally and in the development checks.** `cargo xtask linux-test` runs rustc
  through sccache (pinned, checksum-verified in the image) in its test steps, with its cache on one shared volume,
  `atlas-linux-sccache` (capped at 80 MiB, 0.08 GiB, about twice the 0.04 GiB it was seen to hold), so a new worktree
  reuses the dependencies another checkout already compiled; the run ends with the hit and miss counts per step.
  `--no-cache` or `ATLAS_LINUX_TEST_NO_CACHE` runs without it, and `--clean --all` removes the volume. The
  development repository's pull request check caches dependencies with `Swatinem/rust-cache`, which helps that pull
  request's later pushes and re-runs only; the public CI and the release workflow build uncached (#354).

### Fixes

- **The token report prices re-reads on both sides of the ledger.** With `--transcripts`, atlas's answers, tool output and routed digests stay in context and are re-read, and so would the grep output, files and raw output they replaced. Each credited counterfactual is now carried by the same priced multiplier as its answer, to the next compaction, or earlier where the counterfactual's larger context would have compacted first; a hook hit's from when it was used, and a repeated lookup's Read as Claude Code's "file unchanged" stub. Tool definitions are re-read by every request, through compactions. Routed digests no longer end with a newline, so the ledger logs the bytes the session receives and the report matches them by size (older rows one byte over still match; pairs are taken nearest in time first, so a row one byte over that is nearer than an answer's own row can still win, tracked in #303). The headline net says it counts re-reads on both sides (45.7M on the maintainer's store, against 4.14M when re-reads were priced on the cost side only; the largest overstatement, different lookups reading the same file, up to 30.3M of lookup credit re-read, is unpriced and tracked in #300), keeps the once-only net (17.8M) beside it, names the share of answers with no transcript, and says why it may be too high or too low, each reason sized where it can be, naming the larger side only when the other holds nothing unweighed.
- **The restart point and the compaction card name exactly the agents that are live.** An agent waiting on its
  own background work (a CI monitor) stays in the restart point after its stop, after the interim notification
  and after the atlas server restarts mid-session. Its lane and launch key are read from its launch entry when
  the server did not see it start. A finish seen only in the agent's task notification is now recorded in the
  store, so the next session's offer no longer lists that agent. A session resumed after Claude Code restarts
  is offered its own agents that died with the old process. The card's `lanes:` line lists the live agents'
  lanes first and ends with `+N more` past its cap instead of dropping lanes silently.
- **The token report no longer pairs a routed answer with the wrong ledger row.** Atlas now records where
  rows with trimmed digests begin in the ledger. Only rows logged before that point may be one byte over their
  answer, so a stray row one byte over can no longer take an answer away from its own row.
- **Reviewer and research subagents start lean.** In the default `recall.subagent_context = "recall"` mode, a
  reviewer or research start gets no lane view and no recall pointers (the sub-lane line stays). Its kind is read as
  the agent caps read it: a `Kind: reviewer`, `Kind: review`, `Kind: research`, `Kind: researcher` or `Kind: design`
  line, else a launch type mapped in `orchestrate.types` or built in (`Explore`, `Plan`, `claude-code-guide` and
  `research` launches are research, `reviewer` launches are reviewers). On eight real briefs the reviewer and research starts went from 2313 bytes to none. Any subagent's start also leaves
  out the records its brief already names (a `recall key=`, a `Queue:` key, a Gherkin tag) and their near-duplicates,
  so the room goes to the next record, and a lane whose every entry the brief names shows no lane view at all (#275).
- **Project tracking works with scoped Atlassian Cloud tokens, and its handles are lossless.** Confluence can have its own token (`confluence_token_env`, since a scoped token holds one product), read only when a Confluence request is made, so Jira reads and ticket snapshots never need it; a Jira gateway `site` with no `confluence_site` refuses Confluence reads with the fix rather than sending them to Jira's gateway; `atlas track check` names the `api.atlassian.com` gateway URL when a scoped token is refused on the site URL, says "unknown (auth failed)" for write permissions after a failed login, reports a 200 that the site answered anonymously as a failed login rather than an empty result, and counts any Confluence operation it does not know as a possible write. An issue handle's JSON item now equals the raw response as a JSON value (pretty-printed) with only the auth material redacted (the account email stays), its JSON and its markdown are separate items (`item=json`, `item=description-md`), `atlas track jql --fields LIST|*all` asks for more fields, and `atlas slice --out FILE` writes a whole handle past the 8 KB slice cap (saying "replaced" when the file existed). Credential scrubbing also matches unpadded and URL-safe base64. The Project tracking wiki page lists the token scopes to tick for Jira and for Confluence.
- **`atlas queue next` counts the agents already running.** Run from a shell without `--transcript`, it used to
  count no running agents, so it proposed 8 starts while 7 builders ran under a cap of 8. It now finds them from
  the launch records atlas files at each agent's start (every session with a launch in the last
  `orchestrate.stale_minutes`), keeps the lanes they hold, and says where the count came from. `--transcript`
  still reads only the session it names (#305).
- **The restart point and the card name exactly the agents that are still running.** An agent that stops with
  background work, a server restarted mid-session, and a resume of the same session after Claude Code restarts no
  longer drop a live agent from the point or offer it as crashed; a resumed session is not offered an agent that a
  live server's point still lists. The card's `lanes:` line names every live agent's lane first and ends with
  `+N more` past six instead of dropping lanes silently (#306, #309).
- **The post-compaction card's `intent:` names the task, not the compaction.** A closing line such as "Please
  run `/compact`." or "handoff written" is skipped for the line before it, and an active `/goal` (one not
  cleared) is used as the intent. The card and the resume card now read the goal the same way: a `/goal
  clear` run as a local command is honoured, and a later unmet goal check does not bring a cleared goal
  back. The resume card now shows a goal set by `/goal TEXT` before any goal check, and a goal too long to
  show names the record it came from. The card's group header now reads "groups (recall a key for its text):",
  since a recalled group of one piece has no digest; cards saved under the old header still read back.
- **A stored output's hint works where it is printed.** `atlas slice` takes `recall`'s selector form as well as its own flags (`atlas slice h:ID lines=1-3`, `grep="a b"`, `item=NAME`), so a hint copied from either works; `atlas track` prints its hint in the form of where its output goes (`atlas slice h:ID --lines A-B` on a terminal, the `recall` form otherwise); and `recall` with an `h:` key and a record argument such as `query` says where the selector goes. A new selector, `digest-grep=RE` (`atlas slice --digest-grep RE`), returns the matching digest rows of a handle, every issue or hit of a tracker search rather than only those the digest had room for.
- **`atlas queue next` stops counting the agents of a session that restarted.** An agent last written before its
  session's recorded start died with the old Claude Code process (a crash or a closed terminal); it no longer holds a
  slot for the whole `stale` window, so `queue next` no longer under-proposes. A session with no recorded start counts
  its agents as before (#315).
- **No atlas hook runs long enough for Claude Code to discard it.** Every hook event now answers within a time
  budget, `hooks.budget_ms` (default 3 s, at most 10 s), counted from when it arrived. A hook that runs out
  answers with what it has plus one line naming what it skipped, and a store locked by another writer is waited
  on only until the budget runs out. A session start no longer waits up to 30 s on the memory store's lock, which
  could hold the prompt queued behind it past Claude Code's 30 s hook limit. `ATLAS_HOOK_TIMINGS=1` prints each
  hook's phases and their times. A gate that can refuse a call (the merge gate, the agent caps, the context
  cap) still refuses it when its check runs out of time: it fails closed, never open (#329).
- **A short shell output is never digested into losing its first line.** An output of at most 24 lines keeps every
  line, each long one cut to 120 characters (a JSON-object line to 80) with the count it dropped, where a few long
  lines used to push it over the threshold and leave only its tail; it does so only when that costs at most half the
  output, and no generic digest is ever larger than the output it stands for. A longer output shows its first two
  lines beside its tail. Lines that are JSON objects are counted as "N JSONL records" and never match
  error|fail|panic inside their strings, but one whose top-level `level`, `severity` or `lvl` is error, err, fatal,
  panic, critical, crit, alert, emerg or emergency (any case), whose `level` is an integer from 50 to 60 (pino,
  bunyan), or whose `is_error` is true (or "true"), is a match and is quoted. A match line too long for the quote
  budget is skipped, never the end of the quotes, so it hides no match after it; when no match fits, the first is
  quoted cut to the budget's bytes on a character boundary and marked "...". However small a digest must get, it
  keeps line 1 and, budget allowing, a quoted match, and its header says "N lines match, K shown" when it shows
  fewer, counting each match the head, the quotes or the tail shows once (#326).
- **A tool call no longer fails with "database is locked" when many servers write to one store.** A writer
  waiting on the store lock used to sleep longer the longer it had waited, up to 100 ms between tries, so
  writers that had just arrived took every free moment first. Under load, one could wait out its whole 30 s
  behind holds of about a tenth of a second. The vault index and the memory store now check again every 2 ms at
  most, with the same 30 s limit (#343). So do the other writers to the index database (stored output
  handles, the token ledger and hook log, compaction rows, embeddings and the code index), each keeping its own
  limit, and the hook log no longer stops writing for the rest of the session when the lock refuses its first
  write.
- **`atlas pr-events serve` no longer loses its own refusal to a connection reset.** A delivery refused before it
  was read in full (a body over 5 MB, or a request still trickling in at the deadline) was answered and the
  connection closed with bytes unread, which reset it and dropped the answer: the sender saw a broken connection
  in place of the 413 or 408. The listener now ends its side and drains what the sender still sends for up to
  500 ms before closing, so any body a local sender delivers within that time gets its answer (#342).
- **No server log line is lost when several appenders create the log at once.** Two threads that started a
  fresh `atlas-server.log` in the same instant could share a header temporary, and the second could truncate
  the log the first had just made, dropping a line another appender had written. Each appender now has a
  temporary of its own and never truncates one in use.
- **Worktree gc never costs a prompt its recall, and walks into submodules.** The hook's hourly gc check now
  runs after recall, in a time budget phase of its own (`worktree_gc` in the timings): when the store is busy
  and the budget is spent, the check is skipped and retried on the next event instead of recall being skipped.
  The skip shows in the hook timings only, never in the model's context, and the session-start notice of stale
  space is still shown. An event whose own work fails still runs the check. Before deleting a worktree, gc's
  guard now also walks every submodule and embedded repository in it: a worktree with a submodule or embedded
  repository checked out is kept by gc's own guard (its nested `.git`; git refused it too). The notify-only
  run's size is documented as an upper bound.
- **`atlas --token-report` is fast on a large ledger.** The hook hit credit re-read and re-judged every transcript an injection landed in on every run (over 99% of a 133 s report on a 237 MB store). A hit verdict is now stored once its transcript has been still for six hours, as the routed Reads' verdicts are, so a repeat report reads only the transcripts still changing, and quote checks look the record's 8-word runs up in a per-transcript index. A stored verdict, a hit's or a routed Read's, is judged again when the judge changes or its transcript is appended to after it settled. On that store the summary takes a median 1.71 s on a repeat run (17.8 to 23.5 s on the first), with the same output. The summary's title names the answers the ratio is over only when there is a ratio, and a source label over 40 columns is cut to fit.

### Security hardening

- **Context poisoning guard: hidden text cannot reach a session or a release.** Every tool answer, tool error and
  hook injection drops the characters that draw nothing yet can carry text (bidi overrides, zero-width, tag and
  Hangul filler characters, variation selectors outside a variation sequence Unicode defines, tag runs other than
  the RGI flags) and shows terminal escapes as text; emoji, Persian and Indic joiners, bidi marks and the England,
  Scotland and Wales flags are kept, visible text is left exactly as written, and a write whose text held hidden
  characters says so. Stored bytes are unchanged.
- **The context poisoning guard's `cargo xtask hidden` checks every tracked file** in CI and before each release,
  naming `path:line:column` and the code point; deliberate cases go in `xtask/hidden-allow.txt` by line, with a
  reason.

## v0.7.0

### Highlights

- **Agents survive a restart, and the first outside contribution.** A shutdown, logoff, closed terminal or
  scheduled system restart now leaves a restart point (running agents, lanes, launch briefs, worktrees) that the
  next session offers, and atlas warns ahead of a pending restart. Every agent's launch brief is kept on its lane,
  so an agent killed early can be relaunched from `recall lane=NAME`. Agent context is leaner: two tool schemas are
  deferred, weak injections are dropped, repository lines appear only where they help, and the binding subagent
  mode now informs agents at least as well as recall at about an eighth of its tokens. This release also carries
  atlas's first public contribution: podman's secret values file is now denied, thanks to @serkankose (#13).

### Features

- **Every agent's launch brief is kept.** At each agent's start atlas files its brief, secrets redacted, on the agent's lane, so an agent killed before its first journal entry can be relaunched from `recall lane=NAME` alone.
- **atlas asks for terse writing.** The server instructions, the bundled skill and each agent's first journal or handoff answer carry one style rule: telegraphic, every key, number, path, commit, error line and quoted ruling kept exact. Journal and handoff text comes back as recall answers, the largest share of atlas tokens, so shorter entries cost less on every read. The tool list is unchanged. The rule costs about 60 tokens at every agent start, through the instructions, and about 60 more in each agent's first journal or handoff answer.
- **A restart point before the machine shuts down.** On Windows, Linux and macOS a shutdown, logoff or closed terminal writes a small restart point (running agents, lanes, launch briefs, worktrees), and the next session offers it; best effort, it never delays the shutdown.
- **Fewer tool schemas and fewer weak injections in every agent's context.** `lookup` and `symbol` are now
  deferred behind the client's tool search like the write tools, so their 627 bytes of schema leave every agent's
  first turn (they were called 12 times a week); the server instructions and the skill say how to load them.
  `recall.inject_floor` now defaults to 0.60: on 14 days of hook data that drops 3,480 low-cosine pointers, about
  37k tokens a week, with the memory eval and its hook replay unchanged (61/70 informed, 52/70 strict).
  `atlas --hook-report --tune-floor` now starts its curve and its recommendation at the active floor: the hook
  logs only what it injected, so the data cannot speak below it. The UserPromptSubmit hook was eval-gated at
  0.60; SubagentStart pointers in `recall` mode are filtered by the same floor and are not yet gated.
- **Repo lines only where they help, and routed Reads credited honestly.** A prompt or subagent brief that names a repository now gets its project-graph line only when neither the text nor the working directory already says where the repository is (a path in its checkout, or a cwd in it or in a worktree of it), and the line now carries the checkout's path. A routed Read now logs its session, transcript and file, and the token report credits it the output it replaced less the later Reads of the same file in the same transcript; rows logged before this upgrade are credited 0, and a row's verdict is stored once its transcript has been still for six hours, so the credit stays when Claude Code deletes old transcripts. The report's routing block and "Where the savings live" row say so. Older stores gain the new `token_log` columns in place, their rows kept.
- **Warning of a scheduled restart.** atlas notices a pending or scheduled system restart and says so while agents run, writing a restart point first.
- **Outside pull requests on the public repository are welcome.** Merged there and tested by the public CI, they are
  brought into the next release with their author kept and credited in the changelog; see `CONTRIBUTING.md`.
- **A subagent started with `recall.subagent_context = "binding"` now gets what the brief points at.** The
  Binding block lists every record the brief names, key and title (Gherkin tags such as `@journal:LANE:0012`,
  pinned `@journal:LANE:0012#a1b2c3d4`, a scenario's tags under its name, refs, bare keys, and short
  continuations like `journal:LANE:0004 and 0005` or `0004 through 0009` in the key's sentence), then its lane's handoff and
  rulings, which keep their room however many records the brief names, then the newest handoff and rulings of
  each other lane a named record is filed in. A brief with no lane still gets the records it names. On 30 real
  launches it informs as many needs as `recall` for every kind (builder 3 vs 2, reviewer 11 vs 11, research 4
  vs 4) at about 200 tokens a start against recall's 1,679.

### Fixes

- **`remember`'s help says how long a title and a summary may be.** A memory's or a rule's `title` past 120
  characters and a memory's `summary` past 200 are refused, and a model used to learn that from the refused call.
  `atlas://help`, `note` with `op: "help"` and the skill's reference now state both limits on the arguments they
  bound. The listed tools/list schema is unchanged.
- **Compaction figures count reads of private paths.** A read whose path looked secret was stored blank and left out of the post-compaction window figures; it is now stored as its tool and a redacted target, and counted.
- **A bug in hook code no longer takes the server down.** A panic while answering a hook is caught: that tool call passes through untouched, a miss is recorded, and later hooks and tool calls are answered as before.
- **Agents freed after a full disk stay freed correctly.** A disk-full error among parallel tool results is recognised, an agent still waiting on its own background work keeps its lane, and atlas's release records live in its store instead of files beside Claude Code's.
- **Chain keys resolve faster on long sessions.** A `turn:` or `compact:` key no longer re-reads and re-parses its
  part of the transcript each time: the server keeps the last few parsed ranges, checked against the transcript's
  bytes, and a group asked for again is answered from the reply it already built. A link's digest also stops
  reading once its reserve is full. The kept ranges hold at most 16 MiB, parse included, and one unused for ten
  minutes is let go at the next lookup.
- **An update check or installed update is never forgotten without a word.** When several atlas processes
  record an update check at once, each waits its turn, and one that still cannot record it within five seconds
  says so on stderr instead of dropping it silently.
- **The token report says where the savings live.** The rulebook brief is now measured from pre-atlas reads (1.68k tokens per agent over 65 pre-atlas subagent transcripts), with the file size kept as "if read whole"; hook injections are split into main sessions per prompt and subagents per agent; `read_note` is marked 1x by design, with `section` the cheaper read; and a new "Where the savings live" block shows credit, cost and net per source, with Net now counting the measured rulebook saving in place of the SubagentStart hit credit, less what recall by key or lane already credits, since both may read the same records; other lookups that open the rulebook may still overlap it, and the report bounds that overlap by the rulebook row's credit. On a store with a memory store this can lower Net, since the measured rulebook is smaller than the hit credit it replaces.

### Security hardening

- **podman's secret values are never read.** `secretsdata.json`, where podman's file secret driver keeps
  every secret's value in plain JSON, joins the deny-list beside `secrets.json`, so atlas never reads,
  indexes or keeps a handle of it.
  Thanks to @serkankose (#13).

### Known limits

- **The macOS shutdown path is checked, not run.** Its signal code is shared with Linux and tested there; on macOS it is compile-checked only.

## v0.6.1

### Highlights

- **The first published 0.6 release.** v0.6.0 was not published, so v0.6.1 brings everything in its section below:
  semantic search that reads the whole of a long section, a rules template for projects that have none, PR file
  reads that hide far context behind a marker you can open, and a main session that is told when to ask for
  `/compact`. It adds two fixes: a routed grep that matches nothing can no longer crash the atlas server, and the
  worktree ledger now finds worktrees on macOS and Windows, where temp and home paths go through a symlink or a
  short name.

### Fixes

- **A release's version now takes the largest pending bump, once.** `cargo xtask version` used to raise the version
  one step per changelog fragment, so the v0.6 batch would have reached 0.19.0; it now raises it by the largest
  bump among the pending fragments (breaking over feature over patch), so 0.6.0 with patch, patch, feature, patch
  is 0.7.0. The changelog check refuses contradictory fragments: `section: fix` and `section: security` need
  `bump: patch`, an upgrade note takes no bump of its own (`bump: none` or none written), and a set of only
  upgrade notes is nothing to release.
- **Onboarding is clearer from the first session.** The server instructions say to load the bundled `atlas` skill
  before your first journal or handoff, and to write a handoff before your final answer whenever work is left for
  later, not only before you stop (also in the skill and the rules template). The resume card now shows the title
  and next step of the handoff its question asks about, within a 1,155-byte budget (605 tokens on the test's card
  full of keys). The install page says that a local-folder marketplace runs the plugin from the clone, so the
  binary goes in the clone's `bin/` folder before the first session, and that `atlas doctor` names Claude Code's
  15-minute wait if the server fails to start.
- **`journal_status` lists only the lanes that are active.** A lane with an open question, a queued entry or a
  record in the last 14 days is listed. The rest are counted as idle lanes, and `all: true` lists every lane.
- **Recall puts rules first when you ask about one.** A query with rule, always, never, should or "supposed to"
  and no kind filter returns rules and memories before other records.
- **The journal tool's description names its arguments.** It names lane, entry and text, and the meta lines a
  review entry needs.
- **The README is up to date for v0.6.** Its figures are measured again and stamped at v0.6.0: a lookup returns
  6.4x fewer tokens than grep and file reads in all (10.9x median, over 7,067 answers), an agent's start injects
  108.4x fewer tokens than reading the rulebook, and the memory evaluation answers 100/100 questions at a median 506
  tokens. It names Java, Kotlin, Maven and Gradle, drops a stale "more languages are planned", and lists the major
  features since v0.3. `cargo xtask release check` and `release ship` now refuse a README whose stamped figures are
  more than one minor behind the release, naming each line.

## v0.6.0

### Highlights

- **Semantic search reads the whole of a long section.** A section longer than the encoder's 510 tokens was
  embedded by its head only; it is now embedded as overlapping windows (510 tokens, a stride of 384) and scores
  by its best window, so a question answered deep in a long section can find it. On 30 held-out questions
  answered past token 620 of a long section, semantic hit@5 rose from 7 to 18 and hybrid from 18 to 24; on the
  15 held-out control questions semantic went from 13 to 14 and hybrid from 14 to 15, and the memory eval is
  unchanged.
- **A rules template for projects that have none.** `atlas --setup` now offers, for the folder it runs in, a
  starter `CLAUDE.md` and `.claude/atlas-rules.md`: the token-saving rules (compaction summaries as keys,
  recall before asking, lean briefs, fewer and larger shell calls, no sleep polling, a fresh agent at each
  handoff), the journal, handoff and multiple-choice habits, and agent, build and safety rules. Each rule is
  one line and a one-line why. `atlas settings rules-template [DIR] [--yes]` offers the same for any folder.
  Where a folder already has rules, nothing is asked or written; a file is never overwritten, and `atlas
  settings undo` removes the files atlas wrote while they are unedited.
- **PR file reads hide far context behind a marker you can open.** In a `gh pr diff` file read, a run of
  context more than one line from a change is now one line, `= N hidden lines=A-B`, and
  `recall h:F lines=A-B` reads those lines back exactly as stored. On held-out PR reviews the digest now
  saves a median 1.47x (up from 1.27x and 1.29x), 1.38x and 1.45x on first rounds, and never less than 1.16x.

### Upgrade notes

- **The first search after upgrading embeds the windows of long sections in the background.** On the
  maintainers' store that is about 2,390 window vectors (about 1.22M tokens) beside the 8,521 section vectors
  already there, which are kept. Until it is done, answers note `windows pending: N windows, M sections not yet
  split` and each section scores by the windows it has. On a 7,315-section store, 1,970 windows took 408 s on 8
  encoder threads. The store's version does not change: an older atlas on the same store keeps working and never
  deletes the new window vectors.
- **The memory store moves to schema 3 the first time this build opens it.** The migration only adds the worktree
  ledger's table, index and triggers, and changes no existing row. Before it migrates it writes a copy of the
  schema 2 store to `memory.sqlite.v2.bak` beside it; if the copy fails, nothing migrates. An older atlas refuses
  a schema 3 store ("Update atlas"), so install this build for every session at once.

### Features

- **A pull request review wakes the session that waits for it (`atlas pr-events serve`).** A queued item that waits
  on `review pr#N` is met when GitHub delivers the review, and the waiting session is told at its next turn. `serve`
  runs a listener on `127.0.0.1` that accepts only deliveries signed with a secret it generated (HMAC-SHA256, a new
  secret for each forwarder start, held only in memory), and one `gh webhook forward` per repository in the
  project's `repos` list, restarted with backoff. A review by the pull request's own author or by a bot meets no
  wait. Each connection has one 10 s deadline and bodies are capped at 5 MB.
- **Hook cleanup deletes only the hooks atlas proved it made.** A `cli` hook is recorded only once a delivery signed
  with that start's secret names it, and the recorded ids persist in the store, so the next start sweeps what a
  crashed run left. Another tool's hooks are reported and never deleted. One `serve` per store forwards (a lease
  with a 15 s heartbeat, taken over after 60 s); others serve the listener only. Remotes on a GitHub Enterprise
  host are carried through to every `gh` call. On Windows the forwarders end with atlas even when it is killed;
  on Linux gh does, and the extension process it started may outlive it until the next start sweeps its hook.
- **atlas keeps a ledger of which lane owns which worktree (`atlas worktrees`).** When an orchestrated launch is
  let through and its brief declares `Uses: worktree:NAME`, the hook records the worktree's owning lane in the
  memory store: the same lane bumps its row, another lane closes the old span and opens a new one. The ledger is
  append-only (SQL triggers refuse a delete or a rewrite). `atlas worktrees list` shows the open rows and stamps
  the ones whose folder is gone, `history PATH` shows one path's spans, and `backfill` adds a row for each linked
  worktree that has none. Nothing removes a worktree, branch or folder. `orchestrate.worktree_roots` names the
  folders a worktree name resolves under.
- **What a subagent is given at its start is a setting (experimental; `recall.subagent_context`).** `"recall"` (the
  default) is today's lane views and pointers. `"binding"` gives only the Binding block of the lane the brief declares
  (its `Lane:` line, or an exact upper-case id after "lane"), compiled when the launch is let through and matched to
  the agent by its launch's tool use id, at most 9,000 characters. `"off"` gives nothing from the store. The
  block is compiled by `binding::compile` (#189); the server warns at setup if none is set. `recall.main_lane_bytes` (default
  0, off) caps a main-session prompt to one lane view and a head line for each other lane it names.
- **The main session is steered to compact, and a `/clear` leaves a checkpoint.** `cap.main_session` is on by default
  and advice only: past its compact point the main session is told to ask for `/compact`, and once the context after
  the newest compaction is at or above `compact.clear_floor` (80k) it recommends `/clear` instead. Before Claude Code's
  automatic compaction (its point is computed from the model's window), the session is asked once to write its
  checkpoint, and a compaction that arrives first waits once for it. `atlas settings auto-compact` sets
  `CLAUDE_CODE_AUTO_COMPACT_WINDOW` so Claude Code compacts at atlas's hard limit. A new `SessionEnd` hook (matcher
  `clear`) writes `checkpoint (clear)` from the ending transcript, and the next session start injects its card. A
  subagent past its handoff point under an enforced limit is not compacted: it hands off.
- **atlas tells you about updates.** One line at session start, once per version, shown to you and not added
  to the model's context: a newer release when you are pinned or have updates off, or the release you were
  moved to with its signed highlights. When the installed plugin is older than the release that last changed
  its hooks or skills (`plugin_changed_in` in the signed manifest), the line says to run `/plugin`. Each
  running server tells its own session once when a newer atlas is on disk, so you know to reconnect. Many
  servers on an old version download and swap in the release once between them. `atlas settings` offers an
  update badge for your status line (`atlas --statusline`): it becomes the status line when you have none,
  and follows your own command's output when you have one; `atlas settings off statusline` puts your command
  back, and each session start keeps the badge pointed at the atlas `/plugin` installed.
- **`recall` reads a stored output by its handle.** `recall key=h:ID` gives the output's first page, and one of
  `lines` (`A-B`), `item`, `failures`, `grep` (with `context`), `head`, `tail`, `page` or `digest` gives that slice,
  as `atlas slice` does in a terminal; `key=h:` lists the newest handles. Every digest, capped slice and PR digest
  now names this form (`recall h:ID item=NAME | lines=A-B | grep=RE`), not `atlas slice`, which a model could not
  run when the binary is not on its shell's PATH. The selectors are refused on any other key. `atlas run` and
  `atlas slice` print the `atlas slice h:ID --lines A-B` form instead when their output is a terminal. A line over the
  slice cap is cut to it with a note naming its size (`grep=RE` shows the part around a match), and under projects
  a handle stored by another project's hook is found in that project's store.
- **A Read is now digested only when it opens a tool's saved output** (`lean.route_read`, default `outputs`). After
  a routed Read, agents fetched the same file again within 10 calls 92% of the time (1,045 routed Reads over 11.5
  days), so the outline cost more turns than it saved; only saved tool and task output (a path under
  `tool-results/`, or a `.output` file under `tasks/`) came out ahead. Any other file passes whole. A ranged Read,
  and a whole Read of a file the session already holds a read handle for, now always pass. `"route_read": "all"`
  keeps the old behaviour, `"tuned"` digests files from 32 KB (`lean.route_read_min_kb`), and `"off"` none; the
  boolean form maps true to `tuned` and false to `off`. A routed Read is still logged in the token ledger but no
  longer credited with a saving, because the ledger cannot see the follow-up reads.
- **A fresh install teaches Claude how to use atlas.** The server's instructions, sent in every session, now
  carry a short paragraph after the served vaults: what atlas is, the habits (recall before asking, journal
  decisions and measurements, write a handoff before stopping, name work by its queue key, put a `Lane:` line in
  every brief) and where the guide is, within a 200-token budget a test enforces. The plugin bundles an `atlas`
  skill with the full guide: lanes and sub-lanes, journal entry kinds, the work queue and handoffs, context
  limits and compaction, and the memory-fidelity bar for changes to atlas. Its `reference.md` (every tool, op,
  argument, journal entry kind, queue command and setting, and the `atlas://help` text) is generated by
  `cargo xtask skill`; a test fails when it drifts from the code or when the guide names something that no
  longer exists. No user rules are injected.
- **The token report now shows what atlas costs, and the net.** `atlas --token-report` measures atlas's own
  context cost from bytes: the tool list and instructions at every session start, the hook injections as sent
  and re-read until the next compaction, and every tool's output. It nets that cost against the credited
  savings, by tool and in a `Net` block after the headline, and gives the cost per turn and per subagent. With
  `--transcripts DIR` it reads Claude Code's transcripts (read only) for tool search loads and re-reads, and
  prices each re-read by its request's real mix of cache reads, cache writes and uncached input. Without them,
  the net line says it counts only the costs atlas can see. On one store, cost was 21.6M tokens against 47.7M
  credited, a net of 26.1M; re-reads of injected text were over half the cost.

### Fixes

- **A subagent that starts before its meta file is written no longer takes another launch's brief.** Claude Code
  writes the meta file after SubagentStart answers, so a start almost never knows its launch. Before, it took the
  oldest launch still waiting, which could be one refused at the permission prompt, with that launch's brief recall
  and sub-lane. Now a start takes a launch only when exactly one is waiting, or exactly one waiting launch has the
  agent's type; a refusal seen in the session transcript drops that launch. The agent's first tool call checks the
  launch against its meta file and, if the start guessed wrong, says so and gives the right context and sub-lane.
  An ambiguous start is answered at that first tool call. A launch held at the permission prompt for more than two
  minutes keeps its brief, Binding block and sub-lane.
- **`atlas queue met ES1-1981` works.** `show`, `drop`, `done` and `met` take the lane key `atlas queue` shows
  as well as the full `journal:LANE:NNNN` key: a lane with one waiting item resolves to it (for `done` and
  `met`, one item waiting or started and not yet done), a lane with several lists their full keys, and a key
  that resolves to nothing suggests the keys that contain it. `--help` prints the usage instead of being read
  as a key.
- **Reviews name repo-qualified PRs.** A `review` entry's `pr:` takes `repo#N` and `owner/repo#N` (or a `repo:`
  line beside a bare number), and the merge gate matches reviews by repo and number, so PR 784 in one repo no
  longer counts as reviewed by a review of PR 784 in another. Reviews filed before still count for their number,
  and filing a review with a bare number warns. Repos are compared as lowercase `owner/repo` whatever the form
  (`github.com/o/api`, a URL, `.git`). A refused review says which line was wrong.
- **An agent with nothing to classify it by counts as `other`.** A subagent with no agent type and an empty
  brief gets `orchestrate.other`'s limits instead of the default kind's.
- **A subagent's automatic compaction is judged against its own model's window.** atlas blocks a subagent's
  compaction past its handoff point only when its hard limit comes before Claude Code's own limit, and it now
  reads that window from the subagent's model: its transcript's last real `message.model`, else its meta file's
  `model` alias. Haiku is 200,000; opus, sonnet and fable are 1,000,000 (200,000 with
  `CLAUDE_CODE_DISABLE_1M_CONTEXT`). A haiku subagent is no longer held to a 1M window. The new
  `compact.model_windows` setting maps a model id, or a family alias such as `haiku`, to its window; ids and
  keys match case-insensitively with a `[1m]` suffix ignored, and an exact id beats an alias.
- **An agent that died on a full disk no longer holds its lane for six hours.** When the disk fills, Claude Code
  never marks the agent finished, and atlas used to keep counting it against its lane, cap slot and resources
  until `orchestrate.stale_minutes` (360) passed. Now a SubagentStop counts as a finish (an interim stop, while
  the agent waits on its own background work, does not).
  `atlas queue release AGENT` frees a dead agent at once; it refuses one that wrote in the last 5 minutes unless
  you pass `--force`, and it never edits Claude Code's files. An agent whose last transcript message is a
  disk-full tool error (`ENOSPC`, "no space left", or Windows' "not enough space on the disk" / "os error 112")
  stops counting after `orchestrate.disk_full_minutes` (default 10; 0 turns it off).
- **`--token-report --repeats` counts only lookups as repeats.** A write after a compaction (journal, remember,
  note, edit, handoff and the other write tools) is no longer counted as a lookup or a repeat, the unstamped
  total uses the same 40-call window as the lookup and repeat counts, and `recall {query}` lookups carry a stamp
  so a repeat of an unchanged target is told apart from a needed re-read. On one store, repeats fell from 41 of
  122 lookups (33.6%) to 3 of 84 (3.6%).
- **The token report no longer overstates what lookups saved.** Each search, grep, lookup, section and symbol
  answer is now credited at most the 90th-percentile pre-atlas lookup episode measured from your own history
  (none when there is no pre-atlas baseline, and the report says so), grep output counts at most 250 lines, and
  symbol's counterfactual matches whole, case-sensitive identifiers and reads only the files that define the
  name. Live tool answers do not change. On one store since 2026-11-08, symbol fell from 4359x to 17.2x and
  search from 45.9x to 2.7x.
- **Routed shell output is credited only what Claude Code would have shown.** A routed Bash, PowerShell or
  `gh pr` output now counts at most its first 30,000 characters in the token report, as Claude Code shows no
  more, and routed reads count no saving, since the reads that follow them are not visible to the ledger. On
  one store since 2026-11-08, route:Bash fell from 97.5x to 21.8x and route:Read from 24.2x to 0.
- **Hook injections earn token-report credit only when they were used.** A recall hook's injection is now
  credited only when `--hook-report` judges it a hit, and the report says how many injections were hits. Because
  that verdict reads memory as it is when the report runs, the hook credit can move as memory changes. The
  context-selection line drops its "saved" percentage, which compared against a whole-lane injection nobody would
  send, and keeps the bytes. On one store since 2026-11-08, PreToolUse fell from 76.0x to 7.4x and hook credit
  from 59.2M to 18.4M tokens.
- **The token report headlines the measured mean, and no longer calls its ledger an upper bound.** The
  headline is now the measured ratio of sums (pre-atlas episode bytes over atlas answer bytes), with the median
  beside it marked not additive. The old "upper bound" line is the "ledger ratio (rule-based, not a bound)",
  with the per-answer ledger median beside it, in the human report, `--tsv`, `--calibrate` and the wiki. On one
  store the headline reads 6.4x, and the whole ledger since 2026-11-08 reads 7.0x where it read 26.0x before
  this release's fixes.
- **PR digests pair a change block's lines in order, and show a word diff only when it is shorter.** A line
  inserted or removed inside a block no longer unpairs every line after it, and a pair is shown as a word diff
  only when that is shorter than its two lines. On a held-out set of 16 review rounds from three public repos,
  the lossless digest's median ratio rose from 1.276x to 1.287x, and no round got longer.
- **The token report's brief and hook injection rows now count the same thing: agents.** The "brief without
  atlas" row counted every `SubagentStart`, and Claude Code fires that again each time an agent resumes, so a
  resumed agent was charged the rulebook again; the injection row counted agents. Both rows now count each
  agent once (the brief at the rulebook of its first start, with the resumes named beside the raw start
  count), and a new `brief vs injections` line compares the two on the agents both tables hold.

### Security hardening

- **Release binaries carry build provenance, and signing checks it.** Each binary of a release is attested by
  the public release workflow as it is built, and the owner's sign step refuses any binary that was not built
  by that workflow, from the public repository, on `main` at the release commit, on a GitHub-hosted runner, so
  binaries swapped into a draft release after the build are never signed. The published release notes are
  made again at signing from the changelog at the release commit, so a draft's notes edited after the build
  are never published. A changelog fragment can no longer cut the release notes short: a `## v` or `###` line
  inside a fenced block (backticks or tildes, indented up to three spaces) neither ends nor starts a section,
  and a fragment is refused when it leaves a fence unclosed, indents a line of a fenced block less than its
  opening fence (which ends the block on GitHub), starts a line outside a fence with `<` (which GitHub
  reads as HTML that can hide what follows), comments included, puts a `#` heading after an indent or a list
  marker or a setext underline (`===` or `---`) outside a fence, or holds a control character other than a tab
  or a line ending (GitHub reads a lone carriage return as a line break). The release refuses a changelog
  section by the same rules, so the released notes carry no HTML block, no stray heading and no control character.

## v0.5.0

### Highlights

- **`atlas backlog` combs the backlog for ruled work that fell out of the queue.** It reads the queue, its marks,
  briefs, commits, rulings and the user's own words from the memory store, and lists the placed items that are not
  live (no brief or commit within 7 days, no running agent) and not done: aging items (asked again, their
  written-order turn came, or placed over 14 days ago, shown with their days), then waiting items, each with its reason
  and the ruling keys behind it. It only proposes: the written order is never changed. `--as-of TIME` replays any
  past day, `--json` prints rows, `--all` adds ruled IDs never placed, and `atlas backlog dismiss ID --because KEY`
  silences a false flag for good.
- **The prompt hook points to less, and never to the same record twice in a session.** A record pointed to once
  is not pointed to again in that session, now also after a server restart or a compaction and under a command
  hook (one process per event): the session's earlier injections are read back from the `hook_inject` log. A
  main-session prompt gets at most 2 pointers (`recall.prompt_pointers`), the rest counted on the `+N more` line,
  and a subagent whose brief names its own lane gets that lane's journal and no pointers beside it. On the memory
  eval's 70 hook questions the injected tokens fall 22% at floor 0 (6,369 to 4,958) and 17% at 0.663 (5,654 to
  4,693), for 2 informed passes and 1 strict pass fewer at floor 0 (61 and 52 of 70) and 1 informed fewer at 0.663;
  recall through the tool is unchanged (100/100, facts 176/176). `"recall": {"prompt_pointers": 0}` removes the cap.

### Upgrade notes

- **A fresh install now recalls within 600 tokens at a 0.53 cosine floor.** A configuration with no
  `recall.budget_tokens` or `recall.cos_floor` now gets 600 tokens and 0.53 (was 150 and 0.57), the lowest floor
  that passes the cos_floor sweep on the off-topic set and the 303-prompt hook replay (same frozen store), both
  arms with `recall.prompt_pointers` at 2, the shipped cap. On the replay that is 1 more strict pass (179 against
  178), 1 more informed (200 against 199) and 50.3 injected tokens per prompt against 49.9; recall through the tool
  is unchanged. On the 30 off-topic prompts, 2 of 30 (6.7%) get a record, 3 records in all, the same as 0.57 at
  150 tokens, and lane off-topic is 0.03 per prompt on both. Off-topic passing is measured only on that 30-prompt
  set. `"recall": {"budget_tokens": 150, "cos_floor": 0.57}` keeps the old behaviour.
- **The compaction features are on by default** (`compact.enabled` was false). Before Claude Code compacts, the
  PreCompact hook checkpoints the segment and returns instructions for the summary (cite atlas keys, write
  deltas), which steers every compaction summary; after it, SessionStart injects a card of about 400 tokens naming
  the segment's parts by key, and `recall` accepts the card's chain keys. Nothing is written into your project's
  files (the `CLAUDE.md` block stays an explicit `atlas settings compact-md`). Measured on a 117 MB recorded session:
  PreCompact 179 ms and the card 56 ms median per compaction (15 ms each with compaction off), and about 8 KB of
  store per checkpoint (16 checkpoints on a fresh store). It also records which lookups are repeated after a
  compaction (`compact_miss`, redacted targets and shell signatures), at one `stat` per Read, Grep and Glob in
  PreToolUse: a median of about 40 us per call in-process (p95 under 65 us), against under 1 us with it off.
  What a user with no `CLAUDE.md` block and a bare `/compact` gets from the steering has not been measured live. `atlas settings off compact`, or `"compact": {"enabled": false}`, turns it off.
- **Building from source needs Rust 1.99.0** (was the latest stable). `rust-toolchain.toml` pins it, and rustup
  installs it on the first `cargo` call.
- **`memory.rules: false` is now the same as unset.** Before, `false` also stopped the sync and query recall of the
  memory folders and rule files your configuration names by hand (`memory_dir`, `intent`); now they keep syncing and
  are recalled as with the key unset. To keep the old behaviour, set `"memory": {"rules": "off"}` (or run
  `atlas settings set memory-rules off`): the store is kept either way. `atlas settings off memory-rules` still
  removes the key.

### Features

- **A task judge for agent launches (experimental, off by default; #156, #161).** The `judge_task` tool (note op
  `judge`) gives the model and effort pick for a launch prompt from a cells file, as a `Judge:` line to paste. With
  `orchestrate.judge.enabled` the PreToolUse hook adds the same pick as one advisory context line at an admitted
  Agent launch, and `orchestrate.judge.classifier.enabled` adds a work classifier's pick. It is advisory only: it
  never denies or rewrites a launch. Both switches default to false; every key is under `orchestrate.judge.*` (see
  the wiki's Configuration reference).
- **A new orchestrated install declares starter resources and agent caps** (#148). On yes, setup (`atlas --setup`,
  `atlas settings orchestrate`, `--yes`) writes the keys you did not answer and the configuration does not set,
  derived from the machine: `orchestrate.resources.compile` max(1, hardware threads / 16), at most 4;
  `orchestrate.resources.gpu` 1 (a lock, no device is assigned or probed); builders the compile slots (at least 1),
  reviewers the builders, research max(1, builders / 2), each clamped to Claude Code's own limit
  (`CLAUDE_CODE_MAX_CONCURRENT_SUBAGENTS`, 20 by default). New `--compile` and `--gpu` flags and settings items
  `resources-compile` and `resources-gpu` (0 never serializes) are asked first, so the caps follow them. The
  handoff point and hard limit are not written. An install that never ran setup keeps the code defaults (gpu 1,
  compile 1, caps 2, 2 and 1). With orchestrated mode on, a builder launched with no `Lane:` line is let through
  with one context line asking to declare its lane. See the wiki's Orchestration page.
- **A brief writer is its own kind with its own cap, uncapped by default.** `Kind: brief-writer` (or `brief writer`)
  and the agent type `brief-writer` now classify a launch, so writing briefs no longer falls back to a builder and
  takes a builder slot. `orchestrate.kinds.brief-writer.max` caps it; with none set only Claude Code's own limit
  applies, and setup writes no starter for it.

### Fixes

- **Only real limits on a `Uses:` line hold a launch back** (#150). Before, every word on the line was a
  one-holder lock, so builders that named the same repositories ran one at a time, each in its own worktree.
  Now only `gpu`, `compile`, `worktree:NAME` and the resources your configuration lists can deny or queue a
  launch; any other word lets it through with a note naming what it shares. `sqlport 15126` is read as one
  resource, `sqlport:15126`, so a `sqlport` entry in the configuration limits each port on its own.
- **A queued launch leaves the queue when its lane starts under a reworded brief** (#150). A launch with the same
  `Lane:` and kind takes the oldest such waiting launch off the queue and names it, so `atlas queue next` stops
  proposing work that already runs.
- **A brief that mentions screenshots no longer claims the gpu** (#150). The bare words capture, screenshot,
  bench, benchmark and bake now infer gpu only in a project whose `atlas.project.json` sets
  `"orchestrate": {"bare_gpu_words": true}`. Phrases that always mean the gpu (a GPU lock or timing, a frame
  capture, CUDA, Vulkan) still count everywhere.
- **A prompt after a store write no longer reloads every record vector.** Any commit (a journal entry from another
  agent, the background embedder) made the next prompt re-read all record vectors; now only records whose current
  version changed, or that have no vector yet, are read. No record vector is re-read after a commit that changes no
  record: on a 1,604-record store, a prompt after a journal entry reads none of the 1,604 (`cargo xtask hook-bench`).
- **Every atlas server now loads the record vectors at start.** The background warm-up, which loaded the model, now
  also reads every record vector, so the first prompt does not. Every server pays it, one that never gets a hook
  included: the CPU time of one full vector read, and dim x 4 x N bytes resident (2,463,744 bytes for 1,604 records
  at 384 dimensions).
- **A command hook on a recalling event is said once a session.** `atlas doctor` says when UserPromptSubmit or
  SubagentStart is a command hook (`atlas --hook`): each prompt then starts a new process that reloads the model and
  record vectors. A session hears it once: at its first prompt when UserPromptSubmit is the mcp_tool hook, otherwise
  at SessionStart (a new or cleared session), since with a command hook every prompt is a new process.
- **A subagent's report no longer pulls in whole lane views.** A prompt carrying an `<agent-message` frame (a
  hand-back or another session's message) was recalled like a question you typed: every lane it named got its full
  view, with the handoff, decisions and measurements, plus recall pointers. Now each lane the report itself names (not
  the harness's frame around it) gets one line, `lane X: N entries, handoff NNN <title>, K open; recall lane=X`, and
  a report that names no lane gets nothing; a task notification is unchanged. On a real hand-back that named one
  lane, the hook's added context fell from 10,496 bytes to 122.
- **The report backstop sends back only reports over 28,000 bytes, and without a draft** (0045). It fired past
  14,000 bytes and attached atlas's mechanical draft, which the agent then had in its context as well as its own
  report. Now a report up to twice the 14,000-byte bound passes, and the one sent back gets the rewrite
  instruction alone (the report is still filed whole first).
- **The report digest keeps a section's options and stays within its budget** (0045). A short line ending in a
  colon (`Options:`) inside a `## Questions` section ended the section, so the options under it could be dropped;
  now only a Markdown or bold heading does. Lines the classifier does not recognise were never kept; they now fill
  whatever room is left. The gap marks and closing line now count toward the budget.
- **Calibration counts fewer non-lookups** (0045). A folder above a project root counts as harmless only as a `cd`
  target; `grep -r x R:/work notes.md` no longer counts as a lookup. A Grep glob counts as Markdown-only when every
  alternative of its braces ends in `.md` (`*.{md}` yes; `*.mdx` and `*.{md,rs}` no). `cargo xtask
  calibrate-baseline` needs `--project` for a configuration with projects, instead of choosing by the folder it is
  run from. The lookup rules are now version 3, so atlas recalibrates itself once on the new rules.
- **An agent of type `builder`, `reviewer` or `research` counts as that kind.** A launch with one of these
  subagent_types and no `Kind:` line fell to the worktree rule or `orchestrate.default_kind` (builder); the built-in
  agent-type map now gives each its kind. A `Kind:` line and your own `orchestrate.types` still win.

### Known limits

- The aging marker is shown with its days only; it is not a call to pull work forward (only 2 of 21 (10%) read
  as overdue; 18 read as waiting behind a written order or ruling).

## v0.4.0

### Highlights

- **atlas calibrates itself.** The measured ratio in `atlas --token-report` divides by a baseline taken from your
  own Claude Code transcripts: what agents read on rule and handoff lookups before atlas. The installed binary now
  takes it by itself, in the background at the server's first start (and after an upgrade that changes the lookup
  rules or a configuration change to the vaults, sources or skips), never on a hook's path; no repository or
  cargo needed. It finds its own inputs: the cutoff is the earlier of the store's first atlas answer and the first
  atlas call in the project's transcripts; the transcripts are those whose session ran in one of the project's
  folders; temporary, scratch, eval and replay folders below the project's roots are skipped (`calibrate.skip`),
  and `atlas --calibrate` names each folder and transcript a skip left out. `atlas --calibrate` runs it by hand with
  progress.
- **No made-up ratio.** With fewer than 30 lookup episodes from 5 transcripts before atlas, the report prints the
  upper bound alone and says why and when it will measure again. Otherwise it says when the baseline was taken,
  from how many episodes and transcripts, and with which version of the lookup rules.

### Upgrade notes

- `gh pr diff` and `gh pr view` output is now a PR digest by default; `lean.pr_digest: false` keeps `gh pr`
  output as before.
- A baseline saved before this release has no rules version, so the first server start after the update measures
  it again. The new measurement counts a call that several transcripts hold (an eval replay, a resumed or forked
  session) once, and skips eval and replay folders, so on a machine that replayed sessions the measured ratio
  changes, by a large factor where many replays were counted. The old rows stay in the store; the report reads the
  newest. A baseline measured by a newer atlas on the same store (with newer lookup rules) is left alone, so an
  older and a newer binary sharing a store do not recalibrate in turn.
- The first run reads every transcript that started before the cutoff once (a transcript that starts after it is
  closed after its first line), and keeps what the lookup rules read of each earlier call in the store (tool,
  the input keys the rules read, folder, result size; never the result's text), so a later recalibration does not
  lose history Claude Code has deleted since.
- `cargo xtask calibrate-baseline` stays for development, with explicit inputs; it now drops copies too
  (`--keep-duplicates` keeps them, to reproduce an older run).
- A store that a newer atlas has moved to a newer format is refused, by name, and never written. Before, an older binary opening it
  downgraded or rebuilt it, so two versions sharing a store undid each other on every other open. Now the MCP
  server still starts and says so: with a newer index store every tool answers with the refusal, and with a newer
  memory store the memory tools do, while the vault tools keep working. The CLI and `atlas doctor` print
  `store too new` and exit 1. Every message says to update atlas. v0.3.0 and older binaries do not refuse, so
  update every atlas binary that shares a store together: the plugin install and any build from source.

### Features

- **PR review digests (on by default, `lean.pr_digest`).** A `gh pr diff` over the routing threshold becomes one
  row per file with its own handle and each hunk's line range, lock, generated and vendored files one row each;
  `gh pr view` becomes one row per body, comment and review with a handle to its text. Each diff is a round of its
  PR, kept locally with no network call, so a later round, by the same reviewer or another, lists only the files
  that changed and names the rest as unchanged since round N. See the wiki's Handles and digests page.
  - A file read (`atlas slice h:F`) is the diff as stored, without line numbers or the header lines its row
    already gives, paged between hunks with a `next page` line; `--lines A-B` reads lines as stored.
  - An edited line shows once, as a word diff: `~` with `[-old-]` and `{+new+}`.
  - A deleted file is one `deleted` row; its body stays behind its handle.
  - On a later round, a changed file shows only the hunks no earlier round showed, with the whole file one
    handle away.
  - A file is also generated when its first 12 lines in the working tree carry a generated marker (read only
    when the working directory is the PR's repository); an added marker counts only in the file's first 12 lines.
  - Nothing is lost: every line of the diff is in a read or behind a handle the digest names, and the reads
    decode back to the stored output byte for byte.

  On 12 held-out public PRs (18 review rounds), what a review pulls through the generic digest is 1.24x what it
  pulls through the PR digest at the median (1.31x in tokens), 1.22x on first rounds, and at least 1.17x on every
  round. A 1.5x saving stays a later goal.
  `lean.pr_digest: false` turns it off.

### Fixes

- **A cap refusal says where the launch's kind came from.** The kind is read from the Agent launch prompt's first
  40 lines, never from a brief file the prompt names, so a reviewer whose prompt only named a builder's brief was
  refused as a builder and told to fix the brief. The refusal now names what decided the kind (a `Kind:` line,
  the agent type, `isolation: "worktree"` or `orchestrate.default_kind`) and, when no `Kind:` line did, where one
  goes. A relaunch that adds a `Kind:` line can name its queue entry with `Queue: KEY`, so the entry leaves the
  queue when the agent starts.
- **A PR digest file read has one bound.** All the edited lines of one read share one word-diff step budget; once
  it is spent, the rest are shown as stored, so a large read stays quick and still exact.
- **Every store write checks the store's version under its lock.** Each write to the memory store and the index
  store, side tables and background writers included, now checks the store's version under its write lock, so
  once a newer atlas has upgraded a store, an older atlas (v0.4.0 or later) that opened it earlier stops writing
  to it instead of writing in the old format. Memory exports hold the lock across their file writes.

### Security hardening

- **Releases are made by one command, with a typed answer per public act.** `cargo xtask release ship vX.Y.Z`,
  run twice by the maintainer at a terminal, opens the release pull request from the exact commit it checked,
  merges it only once he approved its head commit and every check passed (pinned to that head, never with the
  admin bypass), and publishes behind one more prompt; the signing key's path is checked last and only openssl
  opens it. The old direct-push release is gone. See the wiki's Releasing page.
  When `main` moves on after the pull request opened, the next run exports the new commit to the same pull
  request, behind a new `open` answer, and a fresh approval of its new head is needed; a closed release pull
  request gives way to a new one once its branch is deleted.

### Known limits

- The rules version is checked by a test that hashes the lookup rules' code and `glob.rs`; a change elsewhere that
  alters a result (the JSON or regex engine, the transcript reader) needs a new version by hand.
- Without `projects` in the configuration every transcript is read; the vault and source roots decide what counts.

## v0.3.0

### Highlights

- **Orchestrator mode.** An `orchestrate` skill teaches the main session to delegate: lanes, lean briefs that
  name their rulings instead of pasting them, a `Kind:` line, handoffs at a context limit, a fresh agent after
  every handoff, and verify-then-merge. In orchestrated mode the PreToolUse hook caps how many agents of each
  kind run at once (2 builders, 2 reviewers, 1 research agent by default, adjustable, clamped to Claude Code's
  own limit) and denies a launch past its cap with a reason to queue it. It never allows a call.
- **Orchestrated mode is asked, not defaulted.** `atlas --setup` and the first session ask whether you want to
  work in orchestrated mode, and on yes ask its options: the caps per kind, how context limits apply
  (enforced, advisory or off), the handoff point and hard limit, and whether a fresh agent after a handoff
  starts on its own or asks you first. The answers go into atlas's configuration in one change that
  `atlas settings undo` reverts. `atlas settings orchestrate` asks again at any time, and `--yes` with flags
  or `--no` answers without a terminal.
- **Context limits per agent kind.** Each kind has its own handoff point and hard limit, scaled to the context
  window, with `enforced`, `advisory` or `off` modes. A SendMessage to an agent past its hard limit is refused,
  and a finished agent that passed its handoff point is followed by a fresh one.

### Upgrade notes

- In orchestrated mode the default context limits are 285,000 (handoff point) and 450,000 (hard limit) on a 1M
  window, scaled to the window, per agent kind; a configuration that sets `cap.warn_tokens` or
  `cap.block_tokens` keeps its values for every kind without its own. With orchestrated mode off (the default)
  nothing changes from v0.2: the cap is `cap.warn_tokens` and `cap.block_tokens` (450,000 and 500,000),
  enforced, for every agent, and a SendMessage is never gated.
- `journal_status` no longer counts a retired question as open, and the checkpoint card counts a question
  answered from another lane as closed: both now share the resume card's open-question test, and so does
  `recall lane=X`.
- One title rule for every record: a title is at most 120 characters, cut at a sentence or clause end. A first
  line past that (a journal entry, a handoff, a decision, `atlas queue plan --title`) stays whole at the top of
  the body, so nothing is lost; before, journal and handoff titles were cut at 200 characters mid-word and other
  titles lost their tail. A memory's or a rule's own `title` (or a memory's `summary`, past 200) is refused
  rather than cut. `journal` with `amend: KEY` now also amends a `review` entry, and a queued launch's
  `brief_sha` follows its amended brief.
- The config lock is atlas against atlas: Claude Code writes `settings.json` itself and takes no lock, so a change
  it makes in the same moment as an atlas one can still lose. The offer state file has the same read and write
  with no lock; its worst case is a question asked twice.
- The shell deny-list check catches named files only, since a shell command can hide a path (`F=.e; cat ${F}nv`, a
  link reached after `cd`). It over-matches on purpose: `grep credentials src` gets no handle, at the cost of one digest.
  Handles stored before this release stay until they expire, up to 7 days; nothing purges them.
- The README's lookup figure, 2.2x (288 tokens per atlas answer against 624 per grep-and-read episode, medians), is
  the v0.1.0 measurement on the maintainer's transcripts. The measured ratio that `atlas --token-report` prints is
  a different measure: your own store's answers against a baseline that `cargo xtask calibrate-baseline` takes from
  your own transcripts. Its lookup rules changed in this release (stricter about what counts as a lookup, with
  `--project`, `--skip` and `--audit`), so a baseline saved before gives a different ratio until it is taken again.
  No figure for it is published here.

### Features

- **A resume card for a new or cleared session.** SessionStart with `source: startup` or `clear` injects where
  the work stands, as keys, in at most 1,160 bytes (612 tokens on the test's card full of keys, at 1,119 bytes, by a
  public vocabulary times a fitted factor, not real tokens): the live lanes (each with its open questions and newest
  handoff), their open questions for you, after a `/clear` the agents still running, the work queue's head and
  the batch that can start now, handoffs from the last seven days, and the previous session's goal when it was
  not met, never cut: a goal too long for the card is named by where it is in the transcript. Claude then asks
  you, as one multiple-choice question, whether to resume, change the plan, or do something more pressing
  first. An empty store gives no card; `memory.resume_card: false` turns it off.
- **A queue for refused launches.** A launch the agent cap refuses is filed as a `queued` journal entry in its
  lane, with its brief, and the deny reason names the key. When an agent finishes, the notification lists what
  waits; launching it again with the same description and brief takes it off the queue. `atlas queue` lists the
  queue, `atlas queue show KEY` prints one, and `atlas queue drop KEY` removes one.
- **Work queue lanes.** Every queued item has a lane, a priority (`urgent`, `normal`, `background`, with aging
  so nothing starves) and the shared resources it uses (`gpu`, `compile`, a worktree, any name you configure),
  each read from `Lane:`, `Priority:` and `Uses:` lines in the brief or inferred from it; a declaration always
  wins. Items on the same lane run one at a time unless declared `Uses: read-only`, and a resource serializes
  across lanes. When an agent finishes, atlas proposes the batch that can start together and says why the rest
  wait; `atlas queue next` shows it on demand and `atlas queue add` files planned work. A launch that conflicts
  with running work is queued when both sides declared the conflict, and warned about when atlas inferred it.
  Planned work waits on other items (`after: KEY`, met when KEY is marked done) and leaves the queue when a
  launch names it with `Queue: KEY`. An agent files planned work over MCP with the `journal` tool's `queued`
  entry, checked as `atlas queue plan` checks it.
- **Required reviews before merge.** With `orchestrate.reviews` naming roles (`["simplicity", "cost"]`), a
  `gh pr merge` waits until each role has a passing review of the PR's current head, read from `gh pr view`.
  Reviews are `review` journal entries (`role:`, `pr:`, `head:`, `verdict:`, `report:`); notes with `review:`
  meta count too. A request for changes blocks its role until a newer head passes. Enforced mode denies the
  merge, advisory (the default) warns, and no roles leaves the gate off.
- **Digest-form reports.** The orchestrate skill asks agents to hand back the outcome first, then the numbers,
  the open questions under one heading and the risks, with longer notes filed in the journal and cited by key.
  In orchestrated mode a report over 14,000 bytes is sent back once, at the agent's stop: atlas files it whole
  in the lane journal and asks for the digest form, with its own draft attached.
- **Experimental, off by default: chain keys on the compaction card.** With `compact.enabled`, the card names
  every part of the segment by a key one `recall` resolves from the transcript. `memory.transcripts` also lets
  `recall` resolve them. Not yet scored live. `atlas --compact-report` no longer lists a `tools:` line, so its
  card size and coverage lines change and do not describe the live card.
- **Experimental, off by default: memory rules.** Nothing asks about it. `atlas settings set memory-rules true`
  has atlas find a project's Claude Code memory folder and root `CLAUDE.md`, and a query that hits a replaced
  ruling answers with the one that holds. `atlas settings off memory-rules` goes back to unset. On a test set, not
  a promise: the ruling that holds came first more often (hook 19 to 33 of 46, query 23 to 43), but the 1.5x token
  bar was missed (hook 1.027x, query 0.921x, so a query costs more), `memory-eval` strict pass fell from 98 to 82,
  tokens per question rose 13%, and the labels are circular, 21 of 46 not reviewed by the maintainer. The known
  limits are on the wiki's Memory and rule files page.
- **Experimental, off by default: idea capture.** With `memory.ideas.enabled`, a person's standalone statements
  that propose, decide or constrain something are filed as pending `idea` journal entries in their exact words,
  redacted, so an idea said in passing is not lost; `atlas ideas` lists, files, dismisses and converts them. The
  detector is a linear score with no model; its weights come from one author's labelled prompts and are untested on
  anyone else. Asking you about an unsure capture is built but unproven in a live session, so
  `memory.ideas.asks_per_day` defaults to 0 and nothing asks. Off, it reads and writes nothing.
- **Compact instructions are no longer offered.** Neither SessionStart nor `atlas settings offer` raises the block,
  which costs about 380 tokens per session and agent and in `CLAUDE.md` alone showed no reliable effect on the
  summary. `atlas settings compact-md` is the only way in, and its prompt now says what was measured.
- **Experimental, off by default: the PreCompact hook returns the Compact instructions.** With `compact.enabled`,
  a compaction's summarizer gets the instructions (336 tokens) without a `CLAUDE.md` block or a `/compact` argument.
  The route steered the summary in one manual run each by command hook, stub and the real atlas tool on Claude Code
  2.1.318, with no plain control on that version; the automatic trigger is untested. On a manual `/compact` the text
  also lands in the conversation as `local-command-stdout`, about 340 tokens on each later request until the next
  compaction; the automatic path is unread. A project with the block gets the text twice and should drop it.

### Fixes

- **The agent cap no longer counts a started or finished agent twice.** A launch's pending record now ends at
  the agent's SubagentStart (or once its meta file is seen, running or finished). Before, with a hook input
  that carried no `tool_use_id`, every agent counted twice for two minutes ("3 of 2 reviewer slots ... 2
  launched moments ago" with one reviewer running), and an agent that finished inside two minutes kept its slot.
- **Reviews wait only for a reviewer slot.** A `Kind: reviewer` launch no longer holds or conflicts on a lane,
  so both reviews of one PR run together beside the lane's builder. `atlas queue` lists waiting reviews as
  their own queue.
- **A fractional queue order is read.** `order: 9.5` read as no order, so it listed bare and after every whole
  number of its priority, and a proposal ignored it. An order is now an exact decimal, compared digit by digit
  and printed as written (`#9.5`), and `atlas queue plan --order` and the `journal` tool file one.
- **`atlas doctor`** checks the atlas hooks in Claude Code's `settings.json` against the plugin's
  `hooks/hooks.json`: each event with no atlas hook, and any missing or extra input field per event. A session's
  first prompt says so too.
- **Concurrent config changes no longer lose a write or fail on the backup.** Every `atlas settings` change,
  `atlas grammar accept` and `atlas settings on|off update` now holds a lock from before its read through its
  write, and takes a backup name no other process can hold: two sessions adding a project at once both keep
  their source, and each change has its own undo. A change waits up to 30 s for another one, saying so once, then
  stops with an error naming the lock file; a process that dies releases its lock. Questions are asked before the
  lock, and a question's answer is applied to the file as it is afterwards. `atlas settings undo` refuses when a
  newer change came after the one it showed.
- **A second project no longer makes your home folder a project root.** Following "One repository" then "A folder
  of repositories" gave the first project a root of the home folder, because the starter vault under atlas's
  configuration folder counted towards it, so no folder under home was ever asked about. A moved setup's root now
  leaves that folder out, and no root is ever the home folder, a folder holding it, or a drive root: each folder
  gets its own root instead. `add-project --new` refuses those folders and says what to do. With projects, a folder
  in no project and holding no repositories is now asked about once, as on a fresh install; before, only folders
  of repositories were. It still reads `default_project`, which is unchanged. A configuration that already holds
  such a root is not rewritten: `atlas doctor` names it.
- **`--memory-check` no longer reports corruption because another session is writing.** It reported `copy:`,
  `disk:` and `round trip:` problems on about 6 in 10 runs beside two writing sessions, and none once they stopped.
  Chains, copy and round trip now read one snapshot of the store; a file that differs from its export is taken again
  under the store's write lock, for up to 6 s, since an export is written just after its commit. A real fault is
  still reported, by the same prefixes and exit code, while writers run. A real disk mismatch makes the check take
  those 6 s.
- **A handoff is no longer refused when two sessions hand off on one lane.** The lane's active handoff is read
  under the write lock. Before, about 1 handoff in 200 under load failed with `already superseded`, and two on an
  empty lane could both stay active.
- **`atlas doctor` says what it checked.** With no `settings.json`, or `{broken` in it, it said the hooks match,
  and a plugin install always got that answer. No file, no atlas hooks in it, a malformed file and a plugin install
  now each have their own line, and "match" is only said of real hooks that match. A malformed or unreadable file
  now exits 1. It also names a project root at or above the home folder, or a project file there, without
  changing it; that is not a failure.
- **A large secret read through the shell is not kept as a handle.** The Read tool's path was denied; Bash,
  PowerShell, `atlas run` and Grep were not, so `cat .env.big` over the threshold sat in plain text under
  `state/handles` for up to 7 days. Output is no longer kept when the command names a deny-listed file, however it
  is quoted or chained, or a word in it is a link to one. The command still runs and its output still shows.
- **The README and wiki name what `atlas settings offer` offers.** They still listed an early compaction point, which
  is no longer offered; it offers the 1-hour subagent cache and goal check-ins.
- **The security page says what holds for prompt-shaped notes.** It said note text comes back only as a JSON string;
  by default it comes back as plain text, as written, and nothing marks it as data. The README's memory evaluation
  row now says it is from v0.2.0.
- **Figures with no source are gone.** The README's 236 KB and 87 KB rows, the about -20% lane cost in the settings
  text and the 48 ms a clause in the wiki had nothing behind them a reader could check. The wiki keeps the first run's
  figures, marked as one unpublished run.
- **`--help` writes nothing.** `atlas settings --help` wrote the first-run configuration before reading its arguments,
  and failed on a malformed `settings.json`; `queue`, `ideas`, `rules` and `ruling` opened a store first, and `rules`
  and `grammar` had no help. Help on any subcommand now touches nothing. `atlas --help` also lists `ideas` and the
  queue's `done`, `met` and `plan`.
- **A Grep of one file no longer reads as no matches.** Over the threshold, a search of a single file prints `12:text`
  with no path, and its digest said `0 hits in 0 files`, which a model took at its word. The digest now counts those
  lines and quotes them. Bash `grep` without file names reads as a plain log, with its line count. A file whose name
  starts with digits (`0001-init.sql:5:x`) is named as a file.
- **A filtered `recall` finds what matches and says when it cut.** `scope` and `kind` were applied after the search's
  window, so records elsewhere could use it up: five matching records could read as `no records match`, and a list cut
  short had no `+more`. The search now reads on until the list is full or the matches run out, and `limit: 0` says when
  its 8 rows cut anything. A filter also keeps all the query's words, up to 48: over 12 known words, the search kept the
  rarest in the whole store, and a scope's only record could hold just the others and read as `no records match`. Past
  48 the answer says how many went unsearched.
- **`memory.rules: false` and `true` no longer answer a false "none".** Under `false`, the hidden rules and memories were
  dropped after the limit, so eight of them at the top read as `no records match` with a journal entry ranked ninth,
  and the hook injected nothing the same way. Under `true`, a replaced record whose successor is gone held a row of the
  limit and showed nothing. Both are now decided before the limit. Unset is unchanged.
- **A word with diacritics is found.** The search folds them and the check for known words did not, so `recall` for
  `Müller` answered `no records match` over a record holding it, and the hook passed it over.
- **The first-session question comes back until it is answered.** It was marked asked when the line was made, and
  Claude relayed it in about 4 of 9 test sessions, so it was often never asked at all. A new session now asks until
  you answer, and no is recorded with `atlas settings add-project --no DIR`, `atlas settings orchestrate --no` or
  `atlas settings offer --no`. The Claude Code settings question is one of these now, at most 60 tokens a session;
  a yes or a no to it is no answer to the orchestrated question. The "on by default" notice is shown once.
  Ignoring it means hearing it again at each new session; a resume or a compaction does not repeat it. Folders already
  marked as asked stay that way. A session with no user (`claude -p`, the SDK) asks nothing, so its stdout stays yours,
  and spends no question: atlas reads `CLAUDE_CODE_SESSION_ATTENDED`, else `CLAUDE_CODE_ENTRYPOINT`, which Claude Code
  sets for its hooks but does not document; with neither it asks. A state file that cannot be written means no
  question at all, rather than one that returns forever with a `--no` that fails. A yes counts once it lands: not
  when the write failed, at a terminal or with `--yes`, and not when the setting needs a newer Claude Code (the command
  then exits 1, and the question stays at each new session, at a terminal's answers too, until the upgrade or `--no`). `offer --yes` names what to turn
  on: bare it is refused, and an atlas switch named there answers nothing.
- **`atlas doctor` names Claude Code's 15-minute wait.** After one failed start of the server, Claude Code does not
  start it again for 15 minutes, even with the cause fixed unless the fix changed its command, which reads as the fix not working. atlas cannot change
  that; the wiki now says so, and the doctor names the wait when it can see it.
- **Compaction's summary is not filed as an agent's report.** Its summariser fires SubagentStop, so in orchestrated mode
  a long summary hit the report backstop, was blocked, and was filed whole as a report. It is now left alone.
- **Test digests name more failures.** A `cargo test --nocapture` failure with no `---- NAME stdout ----` block is
  named from libtest's closing list with its panic; nextest's current `stdout` and `stderr` blocks are a failure's
  block, and `error: test run failed` is not a build error; a check log's summary keeps the line naming its detail
  log; a `NAME: FAILED` verdict is kept like `NAME: FAIL`; and overlapping `--failures` items are shown once.
- **Compaction hooks no longer read the whole transcript.** The checkpoint and PreCompact hooks read only the part
  since the newest compaction, so their time no longer grows with the session's history. A checkpoint's turn refs
  now carry a byte offset (`turn:...:b<offset>@hash`); line refs written before still resolve.
- **`recall {query}` says what it left out.** Records scoring near zero were dropped with no word, which in a small
  store can be real matches (4 records held the words; 2 came back), and the limit cut silently too. The answer now ends
  with `+N more scoring near zero` and `+more (limit=L)`.

### Known limits

- `--memory-export` run beside servers that are writing can make a write answer `export refused: ... present and
  never exported by atlas` for a while; the write itself is stored, and a later export clears it. Seen only under
  heavy load with exports and side commands running.
- Under heavy writes `--memory-snapshot` may print `snapshot skipped ... run it again`. Nothing is lost; run it again
  when the store is quieter.
- The first `add-project` diff can mark unchanged template lines as changed. The change itself is what it says.

## v0.2.1

A patch release with two fixes for the hooks.

### Highlights

- **Every hook call is accepted again.** Claude Code sends `tool_use_id` (and, on SubagentStop,
  `last_assistant_message` and `stop_hook_active`) to the `hook` tool, which did not declare them, so every
  PreToolUse hook call failed its schema check. The schema now declares every input `hooks/hooks.json` sends,
  and a test checks each one through `tools/call`.
- **Git writes are no longer routed.** The routing hook sent any command starting with `git` through its
  digest, so a failing `git push` or `git commit` came back as a tail with exit 0 and the failure was easy to
  miss (bloodfeast/atlas#3). Only read-only git subcommands (`status`, `log`, `diff`, `show` and the like) are
  routed now; a write anywhere in the command (after `&&`, `;`, `sudo`, `env`, inside `$( )`, backticks or
  `bash -c`) runs unrouted. A routed command that fails says so in the context with its exit code.

### Known limits

- A read behind a quoted `-C` value (`git -C "$(git rev-parse --show-toplevel)" log`) also runs unrouted:
  the safe direction, losing only the digest.

## v0.2.0

The code index reaches past Rust to six more languages, the tools and hooks cost fewer tokens for the same
answers, a new project gets its own vault, and the memory store holds up under several sessions at once. The
full list is under Features and Fixes below; the upgrade notes say what an update re-indexes and what changed
in the tool list.

### Highlights

- **Go, TypeScript and JavaScript, C#, Python, Java and Kotlin are indexed.** `symbol`, Read notes and Grep
  annotations work for them out of the box: through each language's SCIP indexer when it is installed (atlas
  never installs one), and through an owned scanner otherwise, which finds 98.8% to 99.8% of the indexer's
  definitions on the measured projects. A prebuilt `index.scip`, written by CI or in WSL, is read too.
- **`symbol` follows gRPC and crosses repositories.** A `.proto` rpc answers with its generated stubs in every
  language above, the calls made through them and the server types that implement it; a library's definition
  answers with the call sites in the code roots that use it as a package.
- **Test digests for more runners:** `go test` (plain and `-json`), pytest, Maven and Gradle, `dotnet test`,
  jest and vitest, each with its totals and each failing test with its message and location.
- **A quarter of the tool list.** `tools/list` is 14 tools and about 1,480 tokens (it was 47 tools and 5,930),
  with every op described in the `atlas://help` resource, and every answer is plain text unless you ask for
  `format: "json"`. The v0.1 tool names still work in this release.
- **The hooks inject less for the same answers.** Context selection (on by default) sends a record that
  restates one already injected as a one-line pointer and trims each pointer to the clause that matches the
  prompt: injected tokens 6,744 -> 6,369 on the memory evaluation at equal or better pass rates, lane briefs
  17,709 -> 14,308. A repeated read answers `unchanged since your call #N`, and the recall hooks can be given a
  per-session budget.
- **Exact references.** Refs are content-addressed (`key@hash`, `src:path:a-b@hash`), so `recall` returns the
  exact text a ref named or says it changed; `read_note` takes line ranges and a token budget.
- **A project gets its own vault.** The first session in a folder atlas does not index offers to create one,
  and `atlas settings add-project --new` works on a fresh install: it moves the current setup into a project
  itself, shown first and reversed with the new project by one undo. add-project writes into the right
  project's entry of a multi-repository configuration.
- **`atlas settings undo` shows what it reverts and asks first** (without a terminal it needs `--yes`).
- **The deny-list holds everywhere.** `.env*`, key and credential files are never indexed, read or written
  through a vault, `atlas digest` and `atlas crop` refuse them, and a denied file is never kept as a handle.
- **The memory store under several sessions.** Two sessions writing at once no longer get errors for
  committed writes, a session killed mid-write no longer leaves `--memory-check` failing, and a note being
  replaced by another program no longer reads as missing.
- **Experimental, off by default: compaction support** and session transcripts as a source. Nothing of it runs
  unless you turn it on (`compact.enabled`, `memory.transcripts`); see Features.

### Upgrade notes

- `atlas settings add-project` with no folder named (and no `--yes`) now only shows what it would do for the
  current folder, and writes nothing; it used to add the current folder. Name the folder (`atlas settings
  add-project .`) or pass `--yes` to write.
- The 47 tool names of v0.1 (`read_note`, `list_notes`, `create_note`, `decision_queue`, `ids`,
  `supersede`, `journal_status` and the rest) still work as tool names in this release but are no longer
  listed; v0.3.0 removes them. Calls that read a JSON answer from `read_note`, a write tool or a discussion
  tool add `format: "json"`. A permission allowlist naming the old tools (`mcp__atlas__read_note`) needs the
  new ones (`mcp__atlas__note`, `mcp__atlas__edit`, `mcp__atlas__discuss`, `mcp__atlas__miss`).
- The code index schema is `code-7`, with new `code_units` and `code_packages` tables. A v0.1 database is
  migrated in place on first use: its rows stay and answer at once, and every code root is re-indexed once in
  the background, to record its packages.
- A code root holding Go files is re-indexed once after the update (its Go files are now indexed as Go); a
  root of Go alone no longer reports a Rust unit.
- A code root holding TypeScript or JavaScript files is re-indexed once after the update, and its `symbol`
  answers name the new units in their note. Units in test-input folders (`fixtures`, `testdata` and their
  kin) are indexed but not named there.
- A code root holding Python files, or an `index.scip` file in a unit's folder, is re-indexed once after the
  update; such a file is now read as that unit's index (`code.roots[].scip: false` turns this off).
- A code root holding C# files is re-indexed once after the update. A C# explicit interface member is now
  stored under its own name (`GetEnumerator`), not its interface-qualified one.
- A code root holding Java or Kotlin files is re-indexed once after the update.
- A code root holding `.proto` files or generated gRPC code is re-indexed once after the update; its rpc call
  sites in comments and strings are gone, and calls through generated stubs are of kind `rpc`.

### Features

- **Refs are content-addressed.** A ref names exact text: `key@hash` (a record version) or `src:path:a-b@hash`
  (lines of a vault or source file). `recall {key: "key@hash"}` returns that version verbatim, or says it changed
  or dangles, and `recall` resolves `src:path:a-b@hash` lines refs.
- **Experimental, off by default: compaction support.** Not yet tested live, so none of it runs unless you add
  `"compact": {"enabled": true}` to atlas's configuration (`atlas.json`); existing setups get nothing new. With it
  on:
  - PreCompact writes a checkpoint (journal entry kind `checkpoint` in lane `session:<id>`): the active lanes and
    their current step, open questions, owed `next` entries and new rulings as `key@hash` refs, plus the in-task
    state a mid-task compaction would cut (files touched, the last tool calls with `turn:` result refs, a pending
    call, the last visible line of intent). Only visible content is read; thinking is never read or stored, and
    every transcript-derived line passes secret redaction. The card lists lanes and rulings only from the active
    project's own store; with no project it keeps to the session's own lane. A transcript Claude Code has not
    written yet is waited for briefly, then read from the session it was forked from, and a checkpoint that still
    has none says `transcript unread` rather than "0 context tokens".
  - After the compaction the SessionStart hook injects the checkpoint as a card (`compact.card_tokens`, default
    400), checks every ref in Claude Code's summary and reports changed or dangling ones. Each compaction is
    logged with its ratio, a lookup repeated after a compaction is logged as a post-compaction miss, and
    `--token-report` ends with the compaction line.
  - `atlas settings compact-md` offers, once per project, a Compact instructions block for the project's
    `CLAUDE.md` (nothing written without a yes; `atlas settings undo` removes just the block). With compaction
    off it changes nothing and says how to turn it on.
  - `compact.defer` (off by default even then) holds a proactive automatic compaction until the running tool
    chain ends, never past a hard ceiling.
  - The offline measurement works either way: `atlas --compact-report --transcripts DIR` replays recorded
    sessions (numbers only) with the card's size and coverage, the hooks' latency and `--sweep T,T,...` (the
    token side of each compaction point, plain and atlas paired per threshold); `cargo xtask memory-eval` gains
    (g), answers that survive a simulated compaction as refs; `cargo xtask compact-live` stages the live
    head-to-head (it spends Claude usage, so it is run by hand). Design: `docs/design/compaction.md`.
- **Session transcripts as an opt-in source.** With `memory.transcripts` on (off by default), each compaction
  indexes the session transcript's visible turns (never thinking), secret lines redacted and a secret file's
  read result kept out whole. `recall {key: "turn:<session8>:<line>@hash"}` returns the exact earlier turn and
  `recall {query, kind: "turn"}` searches turns; both see the asking project's turns only. With `compact.enabled`, the ref check
  after a compaction resolves `turn:` refs too. Threat note: `docs/design/compaction.md`, section 9.
- **The tool list is a quarter of its size.** `tools/list`, sent every time a client loads the tools, is 14
  tools and about 1,480 tokens (it was 47 tools and 5,930). The note, write, discussion and misses tools sit
  behind four tools with an `op` argument (`note`, `edit`, `discuss`, `miss`); `lookup` without an id lists
  identifiers, `remember` with `old` supersedes, and `recall` takes `op: "status"` and `op: "log"`. Listed
  schemas name only the common arguments; every tool, op and argument is described in one fetched text, the
  MCP resource `atlas://help` (or `note {op: "help"}`). Measured on the 100-question memory evaluation: the
  same answers, every fact found.
- **Every answer is text by default.** `read_note` and the other tools that answered only in JSON now answer
  in plain text, and `format: "json"` gives the JSON on any tool. `read_note` is one `vault:path sha256=...`
  line then the note as written, without the parsed frontmatter repeated beside it. Lists keep every item:
  the work-queue tools are never cut.
- **The recall hooks have a session budget, and a weekly misses pass.** `recall.session_budget_tokens` caps
  what one session's (or one subagent's) recall injections may use in all; past it the hooks inject nothing
  more and `recall {query}` still answers. It sits beside the per-prompt `recall.budget_tokens` and the
  confidence threshold `recall.inject_floor`; the defaults leave injection as it was (no session cap, floor 0)
  until both are tuned on hit data. `--token-report` prints a `hook injections` line beside the "brief without
  atlas" row, to judge the pointers against the brief they replace, and `atlas --misses-week [--since TIME]`
  lists the ten open misses seen most in the last seven days and the ten injected keys that cost the most.
- **The hooks inject less for the same answers (context selection, `recall.select`, on by default).** A record
  that restates one already injected (the rule kept in INTENT and in a memory file) is sent as
  `- KEY: near-duplicate of OTHER`, judged by both the records' cosine and their words, one way, so a record that
  adds something is never hidden. A pointer carries the clause of its record that matches the prompt in place of
  its first line, and a lane brief keeps its handoff, brief, open questions and next step whole while older
  entries are cut to their matching clauses. Every excerpt is an exact substring of its record. Measured on the
  memory evaluation's hook replay against the same replay with selection off: injected tokens 6,744 -> 6,369
  (floor 0) and 6,049 -> 5,654 (floor 0.663) at equal or better pass rates (informed 62 -> 63, strict 52 -> 53 at
  floor 0), and lane briefs 17,709 -> 14,308 with every lane question still answered from the injection alone.
  `--token-report` gains a `context selection` line with what trim and collapse saved.
- **A repeated read is one line.** A read tool called again with the same arguments answers
  `unchanged since your call #N`, or only the lines that changed, and the reply names `fresh: true`, which
  gives the whole answer. With the hooks on, the PreToolUse hook names the agent and repeats are per agent,
  and a compaction forgets the session's answers; without them, repeats are per server process, so a
  subagent asking what its parent asked follows the `fresh: true` the reply names (measured: every fact
  reached). The work-queue tools and lane journals always answer whole. Measured on the memory evaluation's 100 first calls made twice by one
  agent: the repeats cost a fraction of the first pass, with every fact the first pass found.
- **Line ranges.** `read_note` takes `lines` (`A-B`) or `budget_tokens` (whole lines up to about that many
  tokens, then a `+N more lines (lines=A-B)` line). A record `recall {key}` reads names the line of its source
  file it came from (`@L1234`, or `@path:line` when the key does not name the file). `read_note` also reads a
  source's files, and `recall.pointer_anchors` (off by default, as measured) puts `@src:path:line` on every
  `recall {query}` pointer.
- **`symbol` for Go, TypeScript, C# and any other language with a SCIP indexer.** `atlas --code-index NAME
  --scip FILE` now reads an index from scip-go, scip-typescript, scip-python, scip-java, scip-dotnet or any other
  SCIP indexer, not only rust-analyzer's: definitions with their kinds and ranges, references with their
  callers, and impl edges from the index's implementation relationships (`Shape for Square`). Indexes without
  kinds or enclosing ranges (scip-dotnet, scip-python) get kinds from the definition's line and ranges from
  the brace matcher. Rust results are unchanged: the same rows, byte for byte, on atlas's own source.
- **Go is indexed out of the box.** A code root's Go modules (each `go.mod`) are indexed by scip-go when it is
  installed (found on `PATH`, `GOBIN`, `GOPATH/bin` or `~/go/bin`; atlas never installs it), in the background
  the way rust-analyzer runs, and by an owned scanner otherwise: definitions, kinds, containers and item
  ranges, so `symbol`, Read notes and Grep annotations work for Go with nothing installed. An edited Go file
  has its ranges right again at once. Measured on gin (98 files, 24k lines) against scip-go 0.2.9: the
  scanner finds 99.7% of scip-go's definitions with no false ones and agrees on 100% of item end lines; the
  scip-go rows hold every `func`, `type`, `var` and `const` a grep finds in the files scip-go indexes, and the
  scanner covers the files behind build tags it skips.
- **`go test` digests.** `go test` output (plain or `-v`) gets a digest like `cargo test`'s: totals by test
  and package, each failing test or subtest with its `file_test.go:LINE` message, a panic with its first frame
  outside the runtime, and `atlas slice --failures` over the failing tests' output.
- **Newer SCIP files decode.** The typed ranges that scip-go 0.2.9 and other newer indexers write instead of
  the deprecated packed ones are read; before, such a file failed with "occurrence range is not 3 or 4
  values".
- **TypeScript and JavaScript are indexed out of the box.** Each package of a code root (the shallowest
  `tsconfig.json` or `package.json`, with its workspace members) is indexed by scip-typescript when it is
  installed (found beside its shim on `PATH` or under `npm root -g`; atlas never installs it and never runs a
  package manager), and by the owned scanner otherwise. A package whose dependencies are not installed is
  still indexed by scip-typescript from its own sources, unless a `tsconfig.json` of it extends a package
  (`scan only: no node_modules: run npm install`, said too when such a run fails). A JavaScript package without a `tsconfig.json` gets one
  inferred into atlas's own folder, so nothing is written into the project. Measured on got (92 files, 67k
  lines) against scip-typescript 0.5.2: the scanner finds 98.8% of its definitions (every type, function and
  method) and agrees on 99.8% of item end lines; the scip-typescript rows hold every top-level declaration a
  grep finds in the files it loads. On microservices-demo's currencyservice and on express (JavaScript, 142
  files, 22k lines, indexed without `node_modules`): 100% on all three.
- **C# is indexed out of the box.** Each solution of a code root (a `*.sln` or `*.slnx` claims its folder's
  projects; a `*.csproj` outside every solution is its own unit) is indexed by scip-dotnet when it is installed
  (found on `PATH` or in `~/.dotnet/tools`; atlas never installs it), and by the owned scanner otherwise.
  scip-dotnet restores the solution's packages and runs a design-time build itself, so generated code such as
  gRPC stubs is indexed; a failed run names the .NET SDK the `global.json` asks for. scip-dotnet writes no kinds
  and no ranges: kinds come from the definition's line and item ranges from the brace matcher or the scanner,
  and code an `#if` left out of the build is filled in by the scanner. Measured on serilog (217 files, 25k
  lines) against scip-dotnet 0.2.16: the scanner finds 99.8% of its definitions (every type and callable) and
  agrees with the brace matcher on 98.3% of item end lines (the rest are the matcher's mistakes at base lists
  and `where` clauses); every type and access-modified member a grep finds in the files scip-dotnet loads is
  in the index, 1,711 from scip-dotnet and 20 from the scanner in inactive `#if` branches.
- **Python is indexed, and prebuilt indexes are read.** Each Python project of a code root (a `pyproject.toml`,
  `setup.py` or `setup.cfg`, else a `requirements*.txt`) is indexed by scip-python when it is installed (found
  beside its shim on `PATH` or under `npm root -g`; atlas never installs it) on Linux and macOS, and by the
  owned scanner otherwise, which now reads indentation blocks: classes, methods, constructors, attributes set
  through `self`, nested functions, module attributes, with item ranges. scip-python does not run on Windows,
  so there a unit's note says to write its `index.scip` with scip-python in WSL or Docker. Any unit of any
  language may be indexed from such a prebuilt file (an `index.scip` in its folder, or the file
  `code.roots[].scip` names), written by CI or by you: it is read when the unit has no indexer, when it is newer
  than the indexer's last run and than the unit's sources, or when the run fails; a source file newer than the
  prebuilt file is scanned instead, so a stale index gives scanner rows at the right lines, never wrong ones.
  Measured on flask (83 files, 18k lines) against scip-python 0.6.8: the scanner finds 99.7% of its
  definitions (every class and function) and agrees on 100% of item end lines; every `def` and `class` a grep
  finds is in the index, 1,584 from scip-python and 38 from the scanner (overloads and property setters that
  scip-python leaves without a definition). With `src/flask/app.py` edited after the prebuilt index was
  written, its 41 definitions came from the scanner at their new lines and none was missing.
- **Java and Kotlin are indexed.** Each Maven or Gradle build of a code root (a Gradle settings file claims its
  builds, a parent `pom.xml` its modules) is indexed by scip-java when it is installed (found on `PATH` or in
  Coursier's folder; atlas never installs it) on Linux and macOS, and by the owned scanner otherwise: types,
  members, enum constants, records, and the local and anonymous classes in method bodies, with item ranges.
  scip-java does not run on Windows, so there a unit's note says to write its `index.scip` with scip-java in
  WSL or Docker, and atlas reads it as a prebuilt index. Kotlin is indexed by the scanner (classes, objects,
  functions, properties, enum entries, type aliases, with item ranges): scip-java's Kotlin plugin does not
  load in Kotlin 2, so a unit of Kotlin alone is never run through scip-java. Measured on gson (264 files, 57k
  lines) against scip-java: the scanner finds 99.0% of its definitions and agrees on 99.9% of item end lines;
  every type and access-modified member a grep finds in the files scip-java's build compiled is in the index,
  3,749 from scip-java and 268 from the scanner (members of anonymous classes, which scip-java keeps local).
  On kotlinpoet (131 files, 40k lines) the scanner finds 99.5% of the declarations a grep finds.
- **gRPC across languages: `symbol` of an rpc names its stubs, its callers and its implementations.** A `.proto`
  rpc is linked to the stubs generated for it in Go, TypeScript, JavaScript, C#, Python, Java and Kotlin
  (`*.pb.go`, `*_pb2_grpc.py`, `*Grpc.cs`, `*Grpc.java` and the like: generated-file patterns and stub naming
  are data in each language's row), to the calls made through those stubs (exact, from the SCIP index, with
  their callers, `getCart` and `GetCartAsync` stored under `GetCart` too) and to the server types that
  implement it (a method of a type that extends, implements or embeds the generated server type, through
  hand-written base classes). Word matches stay only where no index resolved the call (a `.proto` loaded at
  run time), and never in comments, strings, definitions' names or generated code. The `.proto` definition
  answers first and generated code last. Measured on microservices-demo (Go, C#, Python, Java and Node
  services around one `protos` folder): all 15 rpcs, 216 stub links, 32 exact call sites for 14 of them, 13
  implementations of 12 (the other three are Node services that load the `.proto` at run time), and the
  `call (mention)` rows down from 1,017 to 7.
- **`symbol` across repositories: a library's definition with its users' callers.** When one code root uses
  another's code as a package (a Go module, an npm package, a Maven artifact, a Rust crate), its references
  into it are stored with their callers, so `symbol Mean` answers the library root's definition and the
  service root's call sites, and a call into generated gRPC stubs that live in a shared root is an rpc call
  site. Packages compare by name, never by version (a sibling folder, a commit and a release tag are one
  package). Each root is still indexed on its own; one whose packages change marks its users for re-indexing.
  Measured on a Go library and service (17 of 17 references), microservices-demo's Go services with their
  generated code in a shared module (372 of 372, the same 19 rpc call sites as with the code in each service)
  and a TypeScript package used through a `file:` dependency (22 of 22), with no false links. C# is not
  linked (scip-dotnet writes no package name for a project's own code).
- **pytest digests.** pytest's own totals, each failing test's report by the name its header gives, with its
  first `E` line, a `+ where` line and the location; passes and skips are items with `-v`.
- **Maven and Gradle test digests.** `mvn` (Surefire) and `gradle` test output gets the totals (Maven's from
  every module's `Tests run:` line; Gradle's from the line a failing test task prints) and each failing test
  with its exception and the first frame in the project; a passing Gradle run prints no count, and its digest
  says so.
- **`dotnet test` digests.** Each failing test with its message, the first stack frame with a source file and
  xUnit's `Expected` and `Actual` lines; the totals of every test assembly of a solution's run are summed.
- **jest, vitest and `go test -json` digests.** jest and vitest output gets the runner's own totals and each
  failing test by its full name, with the first stack frame in the project and its message (jest's
  `Expected` and `Received` too), read through the colour codes these runners write on Windows. `go test
  -json` gets the `go test` digest, each package's output read whole though packages interleave.
- **The first session offers the project a vault.** Opening Claude Code in a folder atlas does not index
  asks once, in one line: *create a vault for this project at `<path>`? yes / other folder / no*, yes by
  default. Yes adds the project as a source (and a code root) as before and creates an Obsidian-compatible
  vault for its notes in `vaults/` beside atlas's configuration, registered under `vaults`; other folder
  registers a folder you name (an existing vault is used as it is). `atlas settings add-project --vault` and
  `--vault-at FOLDER` do the same by hand, and `atlas --setup` asks it in the terminal. One `atlas settings
  undo` reverts the whole answer and removes the vault folder only when atlas made it and it holds nothing
  but atlas's note.
- **A new multi-repo project gets its vault too.** In a configuration with `projects`, the *new project here*
  answer (and `atlas settings add-project --new`) also creates the project's vault at `vaults/<name>-notes`
  beside atlas's configuration, never inside a repository, and registers it in that project's entry, so only
  that project sees it. `--vault-at FOLDER` puts it elsewhere and `--no-vault` leaves it out; the same one
  undo removes the project file, the registration and a vault folder atlas made.
- `code.indexers` in the configuration: `false` runs no language indexer (every unit is scanned), or an object
  names each one's binary (`{"scip-go": "/opt/bin/scip-go", "scip-typescript": false}`), as
  `code.rust_analyzer` does for rust-analyzer.
- `code.roots[].scip`: prebuilt SCIP indexes for a root's units: `true` (the default) reads an `index.scip` in a
  unit's folder, `false` none, a path the root folder's file, or an object from unit folder to a path or
  `false`.
- `atlas settings add-project` writes the source and the code root in one configuration change, so one
  `atlas settings undo` reverts a project (it took two when the project held code).
- On Windows, a file changed just after the watcher started is no longer missed: the watcher arms its first
  directory read before it reports itself started (under load the gap reached seconds).
- In Claude Code's auto mode, routing no longer adds its exit tail (`|| echo atlas-exit-nonzero`) to a
  read or search command. The auto-mode classifier judged the command as written and refused the changed
  one, so every routed read was sent twice. Successful reads are still digested; a failing read arrives as
  Claude Code's own error text. Other permission modes are unchanged. The PreToolUse hook now passes
  `permission_mode`; a plugin installed before this release picks it up on update.
- `atlas settings add-project --dry-run` shows the change, the file it would go to and the project it would go
  into, and writes nothing.
- atlas's own fixed patterns (links, tags, dates, discussion posts, index markers, output digests, the
  `--recall-check` ground truth) are hand-written scanners instead of regular expressions, with the same
  results: 1.7x to 25x faster per line, and the recall-check ground-truth scan about 14x faster on one thread
  and about 140x faster across 16.
  The regex engine remains for what you write: `search mode=regex`, `grep`, and identifier and hook patterns.

### Fixes

- A repository folder whose name is over 32 characters no longer breaks every atlas run. Its default name
  (and the source made from it) is cut to 32 characters, with `-2`, `-3` added when two cut names meet, and a
  longer name listed by hand is cut the same way for its source. A vault, source or `ids` name over 32
  characters written by hand is refused when the configuration is read, and the message names the file and
  the key (`.../atlas.project.json: project.sources[0].name must be 1 to 32 characters ...`).
- `atlas settings add-project` in a configuration with `projects` writes into the project's own entry
  (`projects[].sources`, `projects[].code.roots`, `projects[].vaults`): the project named with `--project`,
  else the folder's own, else `default_project`; for a folder in no project a terminal lists the projects
  (and cancel) to pick from, and without a terminal or with `--dry-run` it is refused. It wrote the top-level lists, which every project reads, so
  one project's folder was indexed in all of them. A generated name is free against every project's names.
  Every check runs on the text that would be written before anything is written: a refused add-project
  leaves the configuration byte for byte as it was (it used to write and then fail with `at least one --vault
  NAME=PATH is required`, naming a flag that was never passed).
- A folder a project covers (a project root, its project file's folder, a listed repository) counts as
  indexed: the first-session question, `atlas --setup` ("This folder is not indexed") and add-project's
  "already indexed" check no longer treat it as new.
- Without a terminal, `atlas --setup` and `atlas settings offer` say plainly that nothing went wrong: no
  setting was changed because there was no terminal to answer in, and which command to run.
- The end-of-agent check ("agent X finished with no journal entry for lane Y") no longer fires when a subagent
  only paused while its own background work runs; it checks real finishes only. Its lane is the one the agent
  itself wrote under (its own `journal` and `handoff` calls), else the one its brief assigns ("Journal lane:
  X", "You are LANE X"), never a neighbouring lane the brief also mentions; when no single lane resolves it
  says nothing (#79).
- `handoff` without a `title` takes the text's first line as the title, as journal entries do, so the handoff
  is filed and shows in `journal_status` and `recall lane`; a text with no first line is refused with "title is
  required" (#80).
- Two sessions writing memory at once no longer get errors for writes that were committed. The automatic
  snapshot compared its copy with a live record count taken outside the copy, so the other session's commit
  failed the check, the write came back as an error, and a copy was left behind on every later write. The
  count is now compared only when no other session committed during the copy; a copy that raced a commit is
  removed and retried, and skipped until the next write if it keeps racing. A snapshot or export that still
  cannot be made is reported in the answer, never as an error, since the write is already committed.
- Two sessions opening a new memory store at once no longer fail with "database is locked" (the switch to
  WAL is retried, and the schema is made once, under the write lock).
- Exports are rendered and written under the store's write lock, so after two sessions write at once the
  export files show the newest commit (`--memory-check` could find `MEMORY.md` one record behind).
- `atlas settings add-project --new` works on a fresh install. It said "no projects yet: run migrate-projects
  NAME first"; it now moves the current setup into a project itself (the change shown, backed up, and reversed
  with the new project by one `atlas settings undo`). It asks for that project's name in a terminal; without one,
  and on `--dry-run`, it takes the name of the folder holding `atlas.json`, made a valid project name, with `-2`
  on a clash with the new project. The first session in a folder of repositories offers that new project, where
  it used to ask the single-repository vault question.
- A memory session killed mid-write no longer leaves `--memory-check` failing for good. The `.jsonl` copy was
  appended after the commit, so a kill in between left it a batch short; it is now appended under the write lock
  before the commit, the store records where the committed lines end, and the next write cuts off anything a
  crash left past that point. (A copy already left short by an earlier version still reports the gap.) Each
  line past that point is judged against the store: a fresh store records the point when it is opened, so its
  first write killed before the commit is cut too, and a line an older atlas committed is never cut. An
  uncommitted line with committed lines after it is overwritten in place by a `void` line of the same length on
  the next write, and `--memory-check` reports it as a warning until then.
- A rule remembered without a leading `- ` no longer breaks the rules export (`rules: 3 records render to 2
  pieces`): it is written as one list item, `- DATE AUTHOR: text`, with later lines indented; a body with a blank
  line or a second item is refused. `--memory-check` on a fresh store no longer reports exports that were never
  written (and would hold no records) as missing.
- `atlas --hook` (the command hook) no longer loses its token-ledger rows: the thread that writes them is waited
  for before the process exits, so `--token-report` counts command-hook answers, and a first SessionStart no
  longer leaves an empty `atlas.sqlite` beside a hot journal.
- `atlas --setup` and `atlas settings offer` without a terminal no longer record every setting as offered, so a
  later run in a terminal still asks about each one.
- `atlas ruling --by NAME --defines ID "text"`, the documented form, works: it said "the text is empty" because
  the `--defines` list took the text too. A list now ends at a word with a space, and a list that runs to the end
  leaves its last word as the text; `-- TEXT` works as before.
- `atlas settings undo` shows what it would revert (when, which command, and per file what goes back, with line
  counts) and asks first; without a terminal it needs `--yes`. After a command that changed nothing it used to
  restore an older, unrelated backup without a word.
- `remember` accepts the 16-digit sha its ok line prints as `expected_sha` (any prefix of 12 or more hex digits,
  any case); it took only the full 64. A stale one says to recall the record, not to "read the note again".
- `journal`, `handoff` and `remember` refuse an empty or blank `lane`, journal `text` or `body` (they were stored,
  as `journal::0001` for an empty lane).
- `format: "json"` works on the memory tools, as the Tools reference says it does on every tool: `recall {key}`
  and `recall {op: "status"}` answer as fields, every other memory answer as `{"text": ...}`. They answered text
  whatever was asked.
- The README gave the recall hook's budget as 600 tokens; it is 150 (`recall.budget_tokens`).
- `symbol` says `ROOT: indexing` until a root's first walk since atlas started has finished, instead of
  `stale ROOT: changed, reindex pending`. Its coverage notes (`definitions only (scan only: ...)`, about nine
  lines in a three-repository project) come with a session's first `symbol` answer only; state lines still come
  every time. Its description lists the languages it indexes, not "a Rust or WGSL name".
- The `hook` tool is no longer annotated read-only (it writes journal entries).
- `atlas --help` lists every mode, subcommand and flag; `--code-index` prints its row and write counts as
  words and exit codes as numbers, not Rust debug structures.
- `atlas slice --lines 5-1` is refused (the range runs backwards) instead of exiting 0 with nothing selected.
- `grep` cuts a matched line over 400 bytes to a window around the match and names the line's length.
- `recall` no longer prints a title made from the body (a decision's) above the body that starts with it,
  lists no 0.0-score pointers, and with no match says when the store holds no records yet (and does not point
  a setup without exports at its exports).
- `search` in `substring`, `regex` or `fts` mode reads vault notes only; an empty answer now says so and points
  at mode `sections` and `grep` for the sources.
- The server instructions begin "Markdown vaults served" (Obsidian is not needed).
- On a build from source, the settings offer no longer lists updates as on (a source build never updates
  itself); the update pin example names 0.2.0.
- Paths read from the environment use one separator on Windows (`Z:\home\atlas.json`, not
  `Z:/home\atlas.json`), and `migrate-projects` writes the default `db` with `/`.
- The README's "any language" means any programming language; ranked search (`fts`, `sections`, `recall`)
  splits words on spaces and punctuation, so text written without spaces (Chinese, Japanese, Thai) is found
  with `search` in substring mode or `grep`. The Memory store page says that `atlas --hook`, one process per
  event, injects no subagent lane recall at `SubagentStart` (the brief is held by the MCP server).
- A note being replaced by another program (an editor saving by rename, another atlas session's write) no
  longer reads as missing for a moment. On Windows the note's name can vanish mid-replace for as long as the
  writer is held up inside the rename (up to about 32 ms measured on a heavily loaded machine), and a read that
  landed there said "note not found"; atlas now looks again for up to 100 ms before it says so.

### Security hardening

- The deny-list (`.env*`, keys, keystores, credential files) now holds everywhere, as the README promised: a
  vault note such as `credentials.md` is no longer indexed, searched, read or written, `atlas digest` and `atlas
  crop` refuse such files, and a denied file Claude Code reads is never kept as a `slice` handle.

### Known limits

- Compaction support and the transcript source are experimental and not yet tested in live sessions; both are
  off unless turned on.
- scip-python and scip-java do not run on Windows: there their projects are scanned, or read from an
  `index.scip` written in WSL or Docker.
- C# code is not linked across code roots (scip-dotnet writes no package name for a project's own code).

## v0.1.1

A fix release.

### Highlights

- **Each file is indexed once in a multi-repository project.** A repository whose folder is already
  configured as a source or a code root no longer gets a second one, and its Markdown source leaves out the
  files another source already indexes (a `docs` source inside it, the project's `INTENT.md`). Search
  answers no longer list the same section twice, and recall still puts records about the active repository
  first.
- **`atlas --config PATH settings ...` works.** `--config` and `--project` before a subcommand (`settings`,
  `run`, `slice`, `grammar`, `ruling`, `entry`) now apply to it; before, `atlas --config PATH settings
  migrate-projects NAME` failed with "expected on or off".
- **Plain paths in output.** `atlas --memory-tree` and the `list_sources` tool print Windows paths as
  `C:\...`, without the `\\?\` prefix.

### Features

- `cargo xtask release --push` checks that openssl is on PATH and that `ATLAS_SIGN_KEY` names a readable file
  before it runs the tests and builds, so a publish that cannot sign fails in seconds, not at the end.

## v0.1.0

The first public release.

### Highlights

- **Large tool output stays out of the context.** A Bash, PowerShell, Read, Grep or Glob result over the
  threshold is kept on disk under a short handle, and the model gets a digest: test totals and failures,
  compiler errors by lint, grep hits by file, a file's outline. In the first measured sessions, 236 KB of
  such output entered the context as 8.2 KB of digests, and an 87 KB source file became a 3.7 KB outline
  plus the four windows the model asked for. It is on by default and fails open.
- **Exact code ranges.** `symbol` answers with each definition's line range (`src/store.rs:2089-2113`), and
  the hooks add the enclosing item and its range to ordinary Grep, Read and shell-read output, so the model
  reads an item whole instead of guessing windows.
- **Answers half the size of grep.** On real transcripts, an atlas lookup answer has a median of 288 tokens
  against 624 for the grep-and-read episode it replaces: 2.2 times smaller per answer, measured with
  `cargo xtask calibrate-baseline` and `token-use`, not estimated.
- **Memory recalled by relevance, not loaded whole.** An append-only memory store with lane journals,
  handoffs and relevance-gated recall. On a 100-question evaluation answered from tool output alone, it
  answered all 100 for an agent that follows a result to its source and 99 for a strict agent that reads only
  the first result, finding all 176 facts at a median of 504 tokens per question, with no recall misses and
  no drift between the store and its files.
- **Projects.** One install serves several projects, each with its own index and memory store, including
  multi-repository projects described by a committed `atlas.project.json`.
- **Local only.** One MCP server over stdio. No network at query time; the only downloads are the
  embedding model at setup and signed updates.

### Features

- **The plugin.** Install with `/plugin marketplace add bloodfeast/atlas` and `/plugin install
  atlas@atlas`. Prebuilt binaries for Windows x86_64, Linux x86_64 and aarch64, and macOS (Apple Silicon
  and Intel).
- **Setup.** `atlas --setup` writes a starter configuration and downloads the embedding model, resuming an
  interrupted download and checking its SHA-256 before use. Until the model is in place, search's
  `hybrid` mode and recall are lexical. The first session in a folder asks once whether to add it as a
  source (its Markdown, plus a code root when it holds Rust or WGSL); `atlas settings add-project [DIR]`
  adds one any time.
- **Updates.** At session start atlas installs a newer signed release: checked at most hourly, capped at
  10 s, and failing open. `atlas settings off update` or `update.pin` turns it off. A newer version is
  never replaced by an older one.
- **Settings.** `atlas settings` offers the Claude Code settings that cut cost (the 1-hour subagent prompt
  cache, an early compaction point), each with what it does and costs. Nothing is written without a yes;
  every write is backed up and `atlas settings undo` reverts the newest.
- **Handles and digests.** `atlas slice h:ID --item NAME | --failures | --lines A-B | --grep RE` pulls
  exactly what the model needs from a stored output. `atlas run -- CMD` does the same for a command and
  exits with its exit code. `atlas settings off routing` turns routing off; `ATLAS_RAW=1` passes one
  command through.
- **Code index.** Rust from rust-analyzer's SCIP output (build scripts and proc macros off: nothing is
  compiled), WGSL and Protocol Buffers from owned scanners. Definitions, references with their callers,
  and impl edges, each with its line range. A file changed by Edit, Write or MultiEdit is re-indexed at once.
  Across a project's repositories, `symbol` of an rpc names who defines it and who calls it.
- **Identifiers and sections.** An identifier registry and section-level full-text search over vaults and
  read-only Markdown sources. Every answer states its freshness; a misses log records what search did not
  find, and `atlas --recall-check` compares the index with a plain scan.
- **Core verbs always loaded.** `lookup`, `search`, `recall`, `section`, `grep` and `symbol` are in context
  from the first turn; the other tools stay deferred until searched for. Answers are compact text with
  small default limits (`lookup` 3 mentions, `search` 5 sections).
- **Semantic and hybrid search** with an owned int8 sentence-embedding encoder (AVX2, AVX-512 VNNI and NEON
  kernels, tested bit-identical against a scalar reference).
- **Memory store.** Append-only and hash-chained, enforced by SQLite triggers. A reversal is a supersede;
  snapshots roll up into an archive, and `--memory-as-of KEY TIME` answers what a record said at any time.
  Lane journals, handoffs, and `atlas ruling` and `atlas entry` for rulings and log entries with explicit
  fields. `recall {query}` returns the best record whole and the rest as one-line pointers.
- **Memory stays in sync with its files.** While the rules file and the memory folder stay hand-written,
  every rescan re-imports what changed: a changed item is superseded, a removed one retired, and history is
  never overwritten. `--recall-check` reports drift between the store and its source files.
- **The memory index as a tree.** Claude Code cuts `MEMORY.md` at 200 lines; `memory.tree` turns it into a
  short root over topic hubs, with every memory at most three reads from the root and pinned memories in the
  root. Rebuilds are stable. On a hand-labelled set of 227 memories, automatic placement agreed with the
  labels on all but 20, which were judgement calls.
- **Hooks.** Relevance-gated recall on each prompt and subagent start, pre-compaction handoffs, and a
  context-cap guard for subagents. `atlas --hook-report` prints each hook's hit rate and tunes the relevance
  floor from that data.
- **Projects.** A project is a named set of roots with its own database and memory store; recall, the hooks,
  lanes and the decision queue see only the active one. A shared user layer is imported into every project.
  `atlas.project.json` lists a project's repositories by path or by remote, with optional `role` and
  `talks_to`: a prompt that names a repository gets one line from that graph, and recall puts records about
  the active repository and its neighbours first. The first session in a folder of repositories offers to
  make it a project; `atlas settings migrate-projects NAME` moves an existing setup into one.
- **Discussions.** Reviewer threads in Markdown with immutable, hash-chained posts, computed status, and an
  unresolved queue for human decisions.
- **Vault writes.** Additive or exact, atomic, serialised across processes, and audited with a required
  reason. No delete or rename tool exists.
- **The token ledger.** Every answer is logged against its grep-and-read equivalent; `atlas --token-report`
  leads with the measured ratio, the upper bound beside it.
- **File tools.** `atlas digest FILE` cuts a long check log to its totals, failures and verdicts; `atlas crop`
  cuts frames or a region out of a picture strip into a small PNG. Neither needs a configuration.
- **Platforms.** Windows, Linux and macOS, with native change notification on each. Two dependencies: SQLite
  (compiled in) and an ed25519 signature check.

### Security hardening

- Every vault path is confined lexically and again after canonicalisation; dot folders, device names
  (including `COM¹`, `CONIN$` and the like), alternate data streams and links that leave a vault are refused.
- A fixed deny-list keeps `.env*`, keys and credential files unread whatever the configuration says.
- Updates are verified against an ed25519 key built into atlas, and each binary against the signed
  SHA-256. Download URLs must be `https`, or `http` to a real loopback address.
- Regular expressions run on an owned bounded backtracker: no pattern takes more than program length times
  text length steps, and the memory for that bound is capped at 32 MiB per search. A search past it is
  refused with what to narrow.
- Recalled records are framed so a line inside a record's body cannot pass for the header of another record.
- Glob matching and JSON parsing are linear time on hostile input; image, model and protocol parsers refuse
  corrupt or oversized input instead of panicking.
- An adversarial test suite covers every surface atlas reads: protocol frames over the real binary, every
  tool argument with hostile values, paths, queries, parsers, hooks, the store and updates.
- Releases are checked against a private leak denylist after Unicode normalisation (case, confusable
  letters, invisible characters, line breaks and UTF-16), so nothing private ships.

### Known limits

- The before-and-after cost of whole sessions is measured during the release's first live week; the
  numbers above are per answer and per tool result.
- A PowerShell command that exits nonzero is routed only for `cargo` builds and tests on Windows. Claude
  Code offers no read-only PowerShell tail that keeps the exit code, so other failing PowerShell commands
  reach the model raw.
- The code index covers Rust, WGSL and Protocol Buffers. Other languages are seen only as rpc call sites.
- `make_link` writes `obsidian://open` links between vaults, which open only in Obsidian.
- Only the latest release gets fixes.

### Upgrade notes

- First install: nothing to migrate. Your notes stay the source of truth; atlas builds its index from the
  files on first start.
- To move an existing single configuration into a project, run `atlas settings migrate-projects NAME`. It
  takes a backup first, and every session resolves as before.
