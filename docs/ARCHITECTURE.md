# Architecture

One Rust binary, one dependency (SQLite, bundled), no network at query time.

## Processes

- **The MCP server** (`atlas`, started by Claude Code from `plugin.json`'s `mcpServers`). It serves the tools over
  stdio. It answers `hook` calls on their own worker thread, so a hook never waits behind a slow tool call.
  It keeps its own log, `atlas-server.log` in the folder of the database it opened (`src/serve_log.rs`),
  meant to be attached to a bug report. It is safe to attach to a public GitHub issue, and its first line
  says so, because no free text is ever written: the log is an allowlist, enforced by the types its API
  takes (enums, integers, `io::ErrorKind`, `&'static Location` and constants), so no error text, path,
  name, argument or request content can reach it. One line per event, each with the UTC time, pid and
  atlas version (`TIME pid=N v=VERSION`):
  - `start mode=serve os=OS arch=ARCH`;
  - `panic thread=NAME at=LOCATION` and then `msg="..."` or `payload omitted`. NAME is one of atlas's
    own thread names (`main`, `atlas-hooks`, `atlas-reader`, `atlas-watch-N` and the others in
    `serve_log::THREADS`) or `other`. LOCATION is `src/FILE.rs:LINE` in atlas's source, else `external`.
    The message is written only when the payload is a `&'static str` and the location is in atlas's
    `src/`, which makes it a literal there;
  - `exit reason=eof|reexec|refused`, or `exit reason=io site=SITE kind=KIND at=src/FILE.rs:LINE`, or
    `exit reason=failed site=SITE at=src/FILE.rs:LINE`, each followed by `uptime=N.Ns responses=N`.
    `eof`: the client closed stdin; `reexec`: an updated binary served the session; `refused`: the store
    was too new and every call was refused; `io`: a read or write error, by its `io::ErrorKind` name;
    `failed`: any other error, by its site code (`vaults-new`, `store-open`, `serve-refused`, `serve`).
    The error's own text still goes to stderr, where the user sees it.

  A `start` line with no `exit` line after it for the same pid means the process was killed without
  unwinding (TerminateProcess, SIGKILL, an abort, a stack overflow, a power loss); a `panic` line just
  before that gap is the panic that ended it. At 1 MiB the file is renamed to `atlas-server.log.1`, by one
  appender at a time (under `atlas-server.log.lock`; a lock older than 10 s is taken over). `atlas --hook`
  and the CLI modes do not write to it.
- **Hooks** (`hooks/hooks.json`). PreToolUse and PostToolUse, which fire on every tool call, are
  `mcp_tool` hooks: a `hook` call on the running server's stdio, so no process starts per tool call
  (a command hook costs about 90 ms an event on Windows, through Git Bash, as measured).
  Claude Code substitutes `${tool_input}` and `${tool_response}` into the call as JSON text. Every
  other event is the command hook `atlas --hook`, reading the event on stdin. It finds the server its own Claude Code started by the server's marker (`src/server_check.rs`) and
  hands the event to it over a Unix socket, or on Windows a named pipe (`src/hook_socket.rs`, a 4-byte
  length frame both ways; the server checks the peer process, `peer_refusal`), so the server's hook worker answers
  every event, from its stdio and its socket alike, and what it keeps between them (a launch's brief,
  the caps, the dogfood row, a compaction card) stays in one process (`tests/hook_split_state.rs`). SessionStart and SessionEnd, and
  every event with no reachable socket, run in the hook's own process; with every server
  of the session stopped, the hook does nothing but the once-per-loss notice. A hook started through a
  shell below Claude Code (the Bash tool's shape) does nothing and says so (exit 0 with a `systemMessage`), where the platform's hook
  runner was measured (`HOOK_RUNNER` in `src/platform/mod.rs`: Linux, where a hook is Claude Code's
  child, and Windows, where it is below Git Bash's two `bash` and the launcher's `sh`, and a Bash tool
  call adds a third `bash`; macOS is not judged yet); this stops an accident, not a deliberate run
  (`exec atlas --hook` from the Bash tool has a hook's shape on both). The `mcp_tool` path has no such
  forgery at all, the stdio being Claude Code's own. On Windows the hook also checks the pipe's owner is
  its own account before it writes. Plugin hooks also fire
  inside subagents, with `agent_id` set (measured). The `hook` MCP tool also answers every `mcp_tool`
  hook of an older plugin; `atlas doctor` and a session's first prompt name a settings file whose atlas
  hooks have another form than `hooks/hooks.json` (`hook_drift`). SessionStart's
  only output is the settings offer, once, and these until answered: for a folder atlas does not index, a line asking the
  model to ask the user whether to create a vault for the project, default yes, which also adds the project
  as a source (`atlas settings add-project --vault`).
- **The CLI** (`atlas run`, `atlas slice`, `atlas settings`, `atlas grammar`, `atlas --setup`, and the
  `--` maintenance modes). The plugin's `bin/` folder is on the Bash tool's `PATH`, so the model runs
  `atlas slice` as a bare command.

## Two SQLite files

- **The index** (`atlas.sqlite`) is derived and deletable. It holds notes, links, full-text search, the
  identifier registry, sections, the code index, the token ledger and the handle table. Its tables are
  rebuilt from the files when their schema version changes. Two tables are durable and survive a
  rebuild: `misses` (mirrored to a JSONL log) and `handles`.
- **The memory store** (`memory.sqlite`) is authoritative. It holds versioned memory records, journals,
  handoffs and decisions. Markdown files such as `MEMORY.md` are exports of it, not its source.

Both use WAL mode. Writes are serialised across processes by the database write lock.

The memory store also holds the worktree ownership ledger, `worktree_owners` (schema version 3,
`src/worktree_ledger.rs`). It has one row per ownership span of a git worktree: path, a normalised
`path_key`, repository, branch, lane, the launch's description, tool call id and session, `created_at`
and `last_modified`. An admitted Agent launch whose brief declares `Uses: worktree:NAME` writes or bumps a
row; a launch of another lane closes the span and opens a new one, while a review or a `read-only` launch
only bumps it. The table is a ledger: triggers refuse a delete and any change but `last_modified` and two
stamps, each set once from NULL and never cleared. `removed_at` means the folder is gone (NULL while it
exists); `ended_at` means another lane took the worktree over while it still exists. A row is open while
both stamps are NULL, and that one predicate is used by the partial unique index (one open row per path),
the handover, `atlas worktrees list` and worktree gc (`src/worktree_gc.rs`), which removes only open-row
worktrees that are stale and hold no work, with `git worktree remove` and never `--force`, and stamps their rows
removed; rows themselves are never deleted. Opening a store at version 2 copies it to `memory.sqlite.v2.bak` with
`VACUUM INTO` under the write lock, then adds the table in the same transaction as the version bump, so a
crash leaves the v2 store; an atlas built for version 2 refuses a store at 3.

## Routing and the handle store

Routing is deterministic: hooks decide, not the model. It is on by default; `lean.routing: false` or
`atlas settings off routing` turns it off, and `ATLAS_RAW=1` in a command passes that command through.

- **PostToolUse swaps a large result.** A Bash, PowerShell, Read, Grep or Glob result over the threshold
  is stored whole and replaced by a digest plus a handle. The replacement keeps the tool's own output
  shape, because Claude Code ignores a mismatched `updatedToolOutput` for built-in tools. A Bash output
  over 30 000 characters is read whole from Claude Code's `persistedOutputPath`. A whole-file Read that
  Claude Code cut short is read whole from disk.
- **PreToolUse adds an exit tail, not a rewrite.** A command that exits nonzero fires
  PostToolUseFailure, whose output a hook cannot replace (its error text is middle-truncated). So routed
  one-line Bash commands (readers, searches, `cargo` builds and tests) get `|| echo atlas-exit-nonzero`.
  The command exits 0, PostToolUse sees the whole output, and the router strips the marker (exact final
  line only) and reports "exit nonzero".
  - Rewriting `CMD` to `atlas run -- CMD` would not work. Claude Code checks permission rules against the
    rewritten command, one subcommand at a time, so `atlas run` would need an allow rule that lets any
    command through.
  - The appended `echo` is read-only and needs no rule, and the user's rules still decide `CMD`.
  - Some commands get no tail: multi-line Bash, a line with a comment or a here-document, and background
    commands. A brace group would keep the exit status, but Claude Code refuses it before it runs. These
    commands fail raw rather than with their failure hidden.
  - PowerShell has no tail that keeps a native exit code. Claude Code reports failure from the last
    native command's exit code, 5.1 has no `||`, and the permission check refuses every `$`
    (`$LASTEXITCODE`, `$?`, `"$LASTEXITCODE"`), `exit 0`, `cmd /c`, `Get-Variable` and reads of the
    `variable:` drive (measured on Claude Code 2.1.316, 26 candidates). A trailing read-only native command
    that exits 0 passes the check and turns the call into a PostToolUse, but it loses the status. So on
    Windows a PowerShell `cargo` build or test gets `where.exe /Q where.exe`, which prints nothing: cargo's
    output states its own result, and the digest infers the verdict and keeps the tail verbatim. Every other
    PowerShell command gets the inert `Write-Output ''`, and a nonzero native exit passes raw, so a silent
    failure (`git diff --quiet`, a `findstr` with no match) is never reported as a success. Its digests
    say "exit status unknown (inferred: ...)".
  - In auto mode (`permission_mode: "auto"` in the PreToolUse input) no tail is added. The auto-mode
    classifier judges the command the model wrote, not a hook's `updatedInput`: Claude Code checks
    permission rules against `updatedInput`, but no hook output reaches the classifier before the call
    (PostToolUse `classifierContext` is about results). A tail made the classifier refuse every routed
    command once, a resend per read. Untailed, a success still reaches PostToolUse and is digested; a
    failure fires PostToolUseFailure and arrives as Claude Code's own error text. An input without the
    field keeps the tail, which is a read-only `echo` and never widens what runs. Atlas never answers
    `allow` to get past the classifier. `ATLAS_RAW=1` skips the tail in every mode.
- **The store.** Bytes live in `<data dir>/handles/<sha[0..2]>/<sha>`, written as `.part` then renamed.
  The id is `h:` plus 10 hex characters of a hash over the bytes, the kind and the command. The same
  output is therefore the same handle, and a hook's answer is a pure function of its input.
  - Slices (`recall key=h:ID` with `item`, `failures`, `lines` or `grep`; `atlas slice h:ID --item NAME` in a terminal) are capped at 8 KB and
    say where to continue.
  - Items (tests, failure blocks, compiler messages, files of a grep, items of an outline) are recomputed
    from the stored text on each slice.
  - Eviction is least recently used beyond 512 MB, or after 7 days unused.
- **Annotations.** A Grep, Read or shell read result that passes whole is annotated from the code index.
  Each Grep content match line gets its innermost enclosing item appended (`[fn Type::name 10-20]`, or
  `[impl Trait for Type 5-40]` between methods); context lines and line counts are unchanged. A Read
  window that cuts an item gets one `additionalContext` line naming the cut items with their ranges, and
  its content is untouched, so line numbers and `Edit` strings stay exact.
  - Shell reads are recognised from the command as written. `grep -n`, `rg -n` and PowerShell's
    `Select-String` (lines `path:line:text`, or `line:text` for one named file) get the Grep suffix in
    `stdout`; the rest of the Bash shape is kept. A window (`sed -n 'A,Bp' F`, `cat -n F | sed -n ...`,
    `head`/`tail -n N F`, `Get-Content` with `-TotalCount`, `-Tail`, `| Select-Object -Skip S -First N`
    or `(Get-Content F)[A..B]`) gets the Read note, cut to the lines it printed.
  - A Bash batch of reads (`sed -n 1,80p a.rs; echo ----; git grep -n x -- src`) is read part by part
    when an `echo TEXT` separates every two reads and its exact line is in the output; `cd DIR` parts
    move the folder, and Git Bash paths (`/c/...`) map to drive paths. Any other part (an assignment,
    `||`, a redirect, `$(`) leaves the whole command unread, so an annotation never guesses which output
    is which. `git grep -n` is read like `grep -rn`.
  - A file outside every code root, or written after its root's indexing began, is not annotated.
    `lean.annotate: false` turns this off.
  - A file in a linked git worktree is the exception (`code::file_items`). When the index holds no row for it
    and it is in another checkout of a root's repository (Claude Code's `.claude/worktrees/NAME`, which the walk
    never enters, or a worktree beside the root), it is annotated from its own bytes. They are scanned at the
    read, as the per-edit re-index scans them, and nothing is written. `project::checkout` reads git's files
    without running git, and the file maps to the root whose repository has the same common git folder and
    whose checkout is another one. The root's folder below its checkout's top is the prefix, and the deepest
    match wins. The mapped path meets the walk's rules and size limit. A worktree whose admin folder does not
    name it back is not mapped. An edit in a worktree still writes nothing, and `symbol` answers the root's
    own checkout.
- **Fail open.** Any routing error leaves the call untouched and records a miss (`tool = "route"`).
- **Digests** (`src/digest.rs`) have a 600 B budget, or 3.2 KB for an outline. Each digest ends with one
  slice hint line. Without an exit code a verdict says it is inferred and keeps the tail verbatim, so a
  wrong guess cannot hide a failure.

## The code index

A code root is indexed from SCIP (rust-analyzer's `scip` output, parsed by the owned protobuf reader)
plus a line scan that adds what SCIP lacks. WGSL has its own scanner. One pre-sorted table, `code_occ`,
holds definitions, references (with the calling item) and impl edges. Each definition's and impl block's end
line comes from brace matching over its file, so `symbol` answers `path:start-end` and an annotation names the
innermost fn inside an impl, else the impl. The scan finds impl blocks too, and gives a method inside one its
type as container. Reindexing runs on its own thread
when a root changes, never on the query path.

Every server on a machine shares one index database, and one lease lets one run at a time. A root is indexed
again when its files change, including an edit during the server's own last run: the server remembers the
fingerprint that run stored, its walk's. It is also indexed again, at once, when its stored fingerprint is a
mark (`''`), which another root's run (its rpcs or packages changed) or a migration leaves. Any other stale
fingerprint, with the files unchanged, is another server's write, from another configuration or version, and
the server settles on it: re-indexing it would make two servers take turns forever. A server that gets the
lease for a root first rechecks it: when another server has indexed it since, it stands down, so one change
costs one run.

An Edit, Write or MultiEdit re-indexes the file it changed at once (R7). The hook worker queues the path,
sends the hook's answer, then does the work, so the edit never waits:

- A `.rs` or `.wgsl` file under a code root gets its rows rewritten from the line scan in one transaction
  and is stamped indexed, so annotations cover it again on the next call. Its SCIP rows (references, SCIP
  kinds) come back with the root's next full indexing, which the change schedules anyway. Ruled: after a
  per-file re-index the scan rows stand until the root's next full index.
- A Markdown file under a vault or source is rescanned through the index store, which the server hands the
  worker as an opener (`hooks::StoreOpener`).
- A failure is logged as a miss (`tool = "route"`) and changes nothing.

## Settings and backups

`atlas settings` writes two kinds of file, and backs each up before every write into an `atlas-backups`
folder of its own:

- Claude Code's `settings.json`: `settings.STAMP.json` in `<Claude Code folder>/atlas-backups`.
- atlas's own configuration (`atlas settings set`, `add-project`, `atlas grammar accept`):
  `atlas.STAMP.json` in `atlas-backups` beside the configuration file. Ruled: nothing of atlas's own
  goes into Claude Code's folder.

A stamp and its collision number are unique across both folders, so `atlas settings undo` takes the newest
backup of either kind by them alone, each read from its own folder.

Ruled: `add-project` writes the configuration, indexes the new Markdown source at once, and leaves the new
code root to be indexed when the server next starts.

Ruled (v0.2): the first-session question folds in a vault, asked once, default yes. `add-project --vault`
writes the source, the code root and the vault in one configuration change (one backup, one undo). The
vault folder is created before the configuration names it, because a configured vault whose folder is
missing stops the server. Beside the configuration backup goes `vault.STAMP.absent`, recording the folder
and whether atlas created it (with its note's SHA-256): undo removes a folder atlas created only while it
holds nothing but that unchanged note, and keeps any other.

Ruled (v0.2): with `projects`, the vault folds into the new-project answer rather than a second question.
`add-project --new` creates the project's vault at the same default (`vaults/<name>-notes` beside the
configuration, named after the project) and registers it under that project's entry, in the same
configuration write as `{name, file}`; `--vault-at FOLDER` and `--no-vault` change or drop it.

## Owned inference

Semantic search and the recall gate embed with an owned BERT encoder (`src/embed`). It has a WordPiece
tokenizer and GEMM kernels for AVX2, AVX-512 VNNI and NEON over a scalar reference. It reads a packed
little-endian model file; there is no model-format parser or machine-learning crate. JSON, regular
expressions, SHA-256, protobuf and the vector byte scans are owned too.

## The model download

`atlas --setup` downloads the model files listed in the configuration (`models.files`: URL, SHA-256,
size). It uses the system `curl`, started without a shell, resumes a partial download, and checks the hash
before a file is used. The server downloads missing files in the background on start, unless
`models.auto_download` is false. Until the files are in place, recall is lexical.

## The platform module

`src/platform` is the only place with unsafe FFI. It holds change notification for the watcher:
`ReadDirectoryChangesW` on Windows, inotify on Linux, FSEvents on macOS, and a stat walk elsewhere.
Windows, macOS and Linux are all targets.
