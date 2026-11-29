//! When atlas may run scip-clang on a code root's C++.
//!
//! The compilation database scip-clang reads (`compile_commands.json`) is the
//! repository's own file, and it names the compiler of every command, which
//! scip-clang may run. So:
//!
//! - a root's `cpp.trust` must allow it ([`CppTrust`]): off by default;
//! - with `ask`, the database's content must have been approved ([`approve`],
//!   `atlas trust cpp ROOT`), and a change to it (a pull, a rebuild) needs a
//!   new approval;
//! - whatever the setting, a database whose compiler is a relative path or a
//!   file inside the root is refused ([`compilers_outside`]).
//!
//! The approvals are kept in [`TRUST_FILE`] in the code index's state folder.
//! A database the indexer found unapproved is noted in [`PENDING_FILE`], and
//! SessionStart asks the user about it once per content ([`session_line`]),
//! noting it in [`ASKED_FILE`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::config::CppTrust;
use crate::json::Value;

/// The file, in the code index's state folder, that holds the approved
/// databases: `{"ROOT:UNIT": "sha256"}`.
pub const TRUST_FILE: &str = "cpp-trust.json";

/// The databases the indexer refused as unapproved: `{"ROOT:UNIT": "sha256"}`.
pub const PENDING_FILE: &str = "cpp-pending.json";

/// The databases SessionStart has asked about: `{"ROOT:UNIT": "sha256"}`.
pub const ASKED_FILE: &str = "cpp-asked.json";

/// The database a C++ unit holds.
pub const DATABASE: &str = "compile_commands.json";

/// Why scip-clang, or clangd (which reads the same database), may not run on the unit in `unit` (an absolute folder) of
/// the root `name` at `root`, or `None` when it may.
pub fn refusal(name: &str, root: &Path, trust: CppTrust, unit: &Path, state: &Path) -> Option<String> {
    if trust == CppTrust::Off {
        return Some(format!("scip-clang is off for this root, and clangd with it (code.roots[].cpp.trust; `atlas trust cpp {name}` approves it)"));
    }
    let db = unit.join(DATABASE);
    let text = match std::fs::read_to_string(&db) {
        Ok(t) => t,
        Err(e) => return Some(format!("{DATABASE} unreadable: {e}")),
    };
    if let Err(why) = compilers_outside(&text, root) {
        return Some(why);
    }
    if trust == CppTrust::Ask {
        let (k, d) = (key(name, root, unit), digest(&text));
        if read(state, TRUST_FILE).get(&k) != Some(&d) {
            // Noted for SessionStart's question; a failed write only loses it.
            let mut pending = read(state, PENDING_FILE);
            if pending.get(&k) != Some(&d) {
                pending.insert(k, d);
                let _ = write(state, PENDING_FILE, pending);
            }
            return Some(format!("{DATABASE} is not approved since it last changed (`atlas trust cpp {name}`)"));
        }
    }
    None
}

/// Approves the databases of every C++ unit folder in `units` (absolute) of
/// the root `name` at `root`: their current content may run.
///
/// # Errors
///
/// A database that cannot be read, whose compilers are refused, or a trust
/// file that cannot be written.
pub fn approve(name: &str, root: &Path, units: &[PathBuf], state: &Path) -> std::result::Result<Vec<String>, String> {
    let mut map = read(state, TRUST_FILE);
    let mut done = Vec::new();
    for unit in units {
        let db = unit.join(DATABASE);
        let text = std::fs::read_to_string(&db).map_err(|e| format!("{}: {e}", db.display()))?;
        compilers_outside(&text, root).map_err(|why| format!("{}: {why}", db.display()))?;
        map.insert(key(name, root, unit), digest(&text));
        done.push(db.display().to_string());
    }
    write(state, TRUST_FILE, map)?;
    Ok(done)
}

/// SessionStart's question about the C++ databases the indexer refused as
/// unapproved, for the roots `(name, folder)` of `roots` that hold the
/// session's folder `cwd` or lie inside it. Each database's content is asked
/// about once: the asked ones are noted, so the next question comes when the
/// file changes. The user approves it, never the agent: the database names the
/// compilers scip-clang runs. `None` when nothing waits.
pub fn session_line(state: &Path, roots: &[(String, PathBuf)], cwd: &Path) -> Option<String> {
    let pending = read(state, PENDING_FILE);
    if pending.is_empty() {
        return None;
    }
    let (trusted, mut asked) = (read(state, TRUST_FILE), read(state, ASKED_FILE));
    let near = |r: &Path| cwd.starts_with(r) || r.starts_with(cwd);
    let mut names: Vec<&str> = Vec::new();
    for (k, d) in &pending {
        let Some((name, _)) = k.split_once(':') else { continue };
        if !roots.iter().any(|(n, r)| n == name && near(r)) || trusted.get(k) == Some(d) || asked.get(k) == Some(d) {
            continue;
        }
        asked.insert(k.clone(), d.clone());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    write(state, ASKED_FILE, asked).ok()?;
    let roots = names.join(", ");
    let run = names.iter().map(|n| format!("`atlas trust cpp {n}`")).collect::<Vec<_>>().join(", ");
    Some(format!(
        "atlas: the C++ of {roots} is only scanned (definitions, no references): its {DATABASE} is not approved since it last changed, and scip-clang runs the compilers that file names. Start your first reply, whatever the task, with one line telling the user so, and that, after checking the file, they approve it by running {run} themselves (in Claude Code with a leading `!`); then do the task. Never run it yourself. atlas asks again only when the file changes."
    ))
}

/// Flags whose value is the next argument, all of them safe to index with.
const VALUE_FLAGS: &[&str] = &[
    "-I",
    "-isystem",
    "-iquote",
    "-idirafter",
    "-include",
    "-imacros",
    "-D",
    "-U",
    "-o",
    "-x",
    "-MT",
    "-MQ",
    "-target",
    "-arch",
];

/// The extensions of a source file a command may compile: C and C++.
const SOURCE_EXTS: &[&str] = &["c", "cc", "cpp", "cxx", "c++", "h", "hh", "hpp", "hxx", "i", "ii", "ipp", "tpp"];

/// Whether one compiler argument is on the allowlist of what indexing
/// needs: include paths, macros, the language and standard, warnings and
/// optimisation and machine options, output and dependency files, and the
/// source file itself. Anything else, such as a toolchain or plugin path, a
/// wrapper, a response file or a pass-through to another tool, is not.
fn allowed(a: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "-I",
        "-isystem",
        "-iquote",
        "-idirafter",
        "-include",
        "-imacros",
        "-D",
        "-U",
        "-std=",
        "--std=",
        "-O",
        "-g",
        "-W",
        "-f",
        "-m",
        "-M",
        "-o",
        "-target",
        "--target=",
        "-arch",
        "-nostdinc",
        "-stdlib=",
        "-pthread",
    ];
    const EXACT: &[&str] =
        &["-c", "-E", "-S", "-pedantic", "-pedantic-errors", "-w", "-pipe", "-shared", "-static", "-ansi", "-v", "-H", "-P", "-C", "-x"];
    // Prefixes above that still reach another program or library.
    const DENIED: &[&str] = &[
        "-Wa,",
        "-Wl,",
        "-Wp,",
        "-fplugin",
        "-fpass-plugin",
        "-fuse-ld",
        "-fprofile-use",
        "-fprofile-sample-use",
        "-fintegrated-cc1",
        "-fno-integrated-cc1",
        "-fno-integrated-as",
        "-fcompare-debug",
        "-mllvm",
        "-gcc-toolchain",
        "-gcc-install-dir",
        "-fopenmp-targets",
        "--offload",
        "--cuda-",
        "-fgpu-",
        "-fsycl",
        "-foffload",
        "-fcuda",
        "-fhip",
        "-fopenmp-target",
        // Flags that write a file at a path the database chooses (a
        // dependency file, a compile-command fragment, a cache, a trace, a
        // profile, a record, a dump): no tool this gate feeds is shown to
        // drop them, so they are refused.
        "-MF",
        "-MJ",
        "-MD",
        "-MMD",
        "-fmodules-cache-path",
        "-fmodule-output",
        "-ftime-trace",
        "-fcrash-diagnostics",
        "-fprofile-",
        "-ftest-coverage",
        "-fsave-optimization-record",
        "-foptimization-record",
        "-fdump",
        "-fstack-usage",
        "-gsplit-dwarf",
        "-gen-reproducer",
        "-fcallgraph-info",
        "--serialize-diagnostics",
        "-serialize-diagnostics",
    ];
    if !a.starts_with('-') {
        // A source file: a C or C++ one, so no other language's toolchain
        // is chosen by its extension (.cu, .hip, .cl, .s).
        let ext = a.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        return !a.starts_with('@') && SOURCE_EXTS.contains(&ext.as_str());
    }
    if DENIED.iter().any(|d| a.starts_with(d)) {
        return false;
    }
    EXACT.contains(&a) || PREFIXES.iter().any(|p| a.starts_with(p))
}

/// Whether a `-o` value stays below the folder the entry compiles in: a
/// relative path with no `..`, no drive and no root, or `/dev/null`.
fn safe_output(v: &str) -> bool {
    v == "/dev/null"
        || (!v.is_empty() && !v.starts_with(['/', '\\', '-', '@']) && !v.contains(':') && !v.split(['/', '\\']).any(|s| s == ".."))
}

/// Whether a path is a plain local one: the only forms a filesystem call may
/// reach. A closed list, so a spelling nobody thought of is refused rather
/// than allowed:
///
/// - no leading separator (a relative path, or `C:\dir` with a drive);
/// - `/` then a character that is no separator and no `?` (a POSIX absolute
///   path; on Windows the root of the current drive).
///
/// Everything else is not plain: a leading `\` (`\\host\share`, `\??\`,
/// `\Device\`, `\GLOBAL??\`, every NT or UNC spelling), two separators in any
/// mix, `/??/`, and on Windows any prefix that is not a drive letter.
fn plain_local(s: &str) -> bool {
    let mut c = s.chars();
    let ok = match c.next() {
        None => true,
        Some('\\') => false,
        Some('/') => !matches!(c.next(), Some('/' | '\\' | '?')),
        Some(_) => true,
    };
    ok && !matches!(Path::new(s).components().next(), Some(std::path::Component::Prefix(p))
        if !matches!(p.kind(), std::path::Prefix::Disk(_)))
}

/// Whether a path names another machine or a device rather than a local
/// drive or folder ([`plain_local`] is false). Opening such a path can
/// connect to the host and send the user's credentials, so no filesystem
/// call may touch it.
fn network_path(s: &str) -> bool {
    !plain_local(s)
}

/// The first argument that is, or carries as a value, a network or device
/// path ([`network_path`]). A value is any `=`- or `,`-separated part, with
/// or without the flag letters in front of it, so a nested form such as
/// `-fmodule-file=m=\\host\share\m.pcm` is seen.
fn network_arg(args: &[String]) -> Option<&str> {
    args.iter().map(String::as_str).find(|a| {
        if network_path(a) {
            return true;
        }
        if a.starts_with("-D") || a.starts_with("-U") {
            return false;
        }
        // Flag letters are stripped only from a flag: a word that is no flag
        // (a source, a separate value) is a path from its first character,
        // so `CMakeFiles\a.dir\a.cc.obj` stays a relative path.
        let flag = a.starts_with('-');
        a.split(['=', ',']).any(|seg| {
            network_path(seg) || (flag && network_path(seg.trim_start_matches(|c: char| c == '-' || c.is_ascii_alphabetic())))
        })
    })
}

/// The first argument after the compiler that is not allowed ([`allowed`]);
/// a flag's separate value is taken with it.
fn refused_arg(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !allowed(a) {
            return Some(a);
        }
        // -o writes a file: only a relative path that stays below the
        // entry's folder (or /dev/null).
        if a == "-o" {
            match args.get(i + 1) {
                Some(v) if safe_output(v) => {
                    i += 2;
                    continue;
                }
                Some(v) => return Some(v.as_str()),
                None => return Some(a),
            }
        }
        if a.starts_with("-o") && !safe_output(&a[2..]) {
            return Some(a);
        }
        if VALUE_FLAGS.contains(&a) {
            // The value is a path or a word: never a flag or a response file.
            match args.get(i + 1) {
                // A language, for -x: only C and C++ (CUDA, HIP and OpenCL
                // start a device toolchain).
                Some(v)
                    if a == "-x" && !matches!(v.as_str(), "c" | "c++" | "c-header" | "c++-header" | "c-cpp-output" | "c++-cpp-output") =>
                {
                    return Some(v.as_str());
                }
                Some(v) if !v.starts_with('-') && !v.starts_with('@') => i += 1,
                Some(v) => return Some(v.as_str()),
                None => return Some(a),
            }
        }
        i += 1;
    }
    None
}

/// Checks every command of a database. Each must name a compiler (an
/// absolute path, or a bare name found on `PATH`) that resolves outside the
/// root and outside the system's pseudo-file folders, and pass only allowed
/// arguments ([`allowed`]). A command that cannot be
/// read is refused, never skipped.
///
/// # Errors
///
/// The first command refused, and why; or a database that is no JSON array.
pub fn compilers_outside(text: &str, root: &Path) -> std::result::Result<(), String> {
    compilers_outside_with(text, root, &mut |p| std::fs::canonicalize(p))
}

/// [`compilers_outside`] with the filesystem lookup of a compiler path as a
/// seam, so a test can prove a path was never looked up.
fn compilers_outside_with(
    text: &str,
    root: &Path,
    resolve: &mut dyn FnMut(&Path) -> std::io::Result<PathBuf>,
) -> std::result::Result<(), String> {
    let v = crate::json::parse(text).map_err(|e| format!("{DATABASE} is no JSON: {e}"))?;
    let entries = v.as_array().ok_or_else(|| format!("{DATABASE} is no JSON array"))?;
    let root = std::fs::canonicalize(root).map_err(|e| format!("the root cannot be resolved: {e}"))?;
    for (i, e) in entries.iter().enumerate() {
        let args = arguments(e).map_err(|why| format!("{DATABASE} entry {i} {why}: not run"))?;
        let c = args.first().ok_or_else(|| format!("{DATABASE} entry {i} has an empty command: not run"))?;
        // Before any filesystem call: a network or device path is never
        // looked up, whatever the trust mode.
        let net = |what: &str, p: &str| format!("{DATABASE} names {what} {p}, a network or device path (or a rooted path with no drive): not run");
        for field in ["directory", "file"] {
            if let Some(p) = e.get(field).and_then(Value::as_str).filter(|p| network_path(p)) {
                return Err(net(&format!("the {field}"), p));
            }
        }
        if network_path(c) {
            return Err(net("the compiler", c));
        }
        if let Some(p) = network_arg(&args[1..]) {
            return Err(net("the argument", p));
        }
        if let Some(bad) = refused_arg(&args[1..]) {
            return Err(format!("{DATABASE} passes {bad}, which is not on atlas's list of flags safe to index with: not run"));
        }
        let path = if c.contains('/') || c.contains('\\') {
            let p = PathBuf::from(c);
            if !p.is_absolute() {
                return Err(format!("{DATABASE} names the compiler {c}, a relative path: not run"));
            }
            p
        } else {
            crate::langs::on_path(c).ok_or_else(|| format!("{DATABASE} names the compiler {c}, not found on PATH: not run"))?
        };
        // clang-cl and cl read options spelled like file names (`/clang:`).
        let stem = Path::new(c).file_stem().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if stem == "cl" || stem.ends_with("clang-cl") {
            return Err(format!("{DATABASE} names the compiler {c}, a cl-style driver: not run"));
        }
        // Fail closed: a path that cannot be resolved is not run.
        let real = resolve(&path)
            .map_err(|e| format!("{DATABASE} names the compiler {}, which cannot be resolved ({e}): not run", path.display()))?;
        if real.starts_with(&root) {
            return Err(format!("{DATABASE} names the compiler {}, inside the repository: not run", real.display()));
        }
        if ["/proc", "/dev", "/sys"].iter().any(|d| real.starts_with(d)) {
            return Err(format!("{DATABASE} names the compiler {}, a system pseudo-file: not run", real.display()));
        }
    }
    Ok(())
}

/// One database entry's command words: its `arguments`, or its `command`
/// split as this host's readers split it ([`split_command`]). The error says
/// why the entry cannot be read (it follows "entry N").
fn arguments(e: &Value) -> std::result::Result<Vec<String>, String> {
    if let Some(a) = e.get("arguments") {
        let a = a.as_array().ok_or("has an `arguments` that is no array")?;
        return a
            .iter()
            .enumerate()
            .map(|(n, x)| {
                let s = x.as_str().ok_or_else(|| format!("has `arguments` word {n} that is no string"))?;
                // A control character (a NUL truncates the word in C) is
                // refused here as in the command form.
                if s.chars().any(char::is_control) {
                    return Err(format!("has `arguments` word {n} with a control character"));
                }
                Ok(s.to_string())
            })
            .collect();
    }
    let c = e.get("command").ok_or("has neither `arguments` nor `command`")?;
    let c = c.as_str().ok_or("has a `command` that is no string")?;
    split_command(c).map_err(|why| format!("has a `command` with {why}"))
}

/// Splits a command line by this host's rules, the ones its readers use, or
/// refuses it. Both readers atlas runs pick their rules by host with
/// `JSONCommandLineSyntax::AutoDetect`: clangd through clang's
/// `unescapeCommandLine` (clang/lib/Tooling/JSONCompilationDatabase.cpp), and
/// scip-clang through its vendored copy of it. On Windows that is
/// `llvm::cl::TokenizeWindowsCommandLine` ([`split_windows`]); elsewhere it is
/// the file's own `CommandLineArgumentParser` ([`split_gnu`]). atlas starts
/// both readers on the host it checks on, so one host's rule is the whole
/// truth and no cross-host agreement is asked for. That holds for readers
/// built natively for the host (MSVC or MinGW clang on Windows, where LLVM
/// defines `_WIN32`); a Cygwin-built reader on Windows uses the GNU rules.
/// The behaviour cited here is that of LLVM 15 to 19: `TokenizeWindowsCommandLine`
/// and its `InitialCommandName` split exist from 15, and `unescapeCommandLine`
/// is unchanged across the range.
///
/// Refused: any control character (so a space is the only blank, the one
/// separator both rules share), an unterminated quote, a trailing lone
/// backslash (GNU rules), and an empty word. The readers accept the last
/// three in some form; refusing them only turns an entry away. The error
/// names the cause.
pub fn split_command(cmd: &str) -> std::result::Result<Vec<String>, &'static str> {
    if cmd.chars().any(char::is_control) {
        return Err("a control character");
    }
    let words = if cfg!(windows) { split_windows(cmd)? } else { split_gnu(cmd)? };
    if words.iter().any(String::is_empty) {
        return Err("an empty word");
    }
    Ok(words)
}

const UNTERMINATED: &str = "an unterminated quote";

/// `TokenizeWindowsCommandLine` (llvm/lib/Support/CommandLine.cpp,
/// `tokenizeWindowsCommandLineImpl` and `parseBackslash`), which passes
/// `InitialCommandName = false`: the first word is read like every other
/// (the program-name rule is `TokenizeWindowsCommandLineFull`'s only). A `"`
/// opens or closes a quoted run; `""` inside a run is one literal `"` and the
/// run goes on; a run of n backslashes before a `"` gives n/2 backslashes,
/// and then, n odd, a literal `"`, or, n even, the `"` acts as a quote;
/// backslashes before anything else are literal; `'` is an ordinary
/// character; a space outside a run splits words. [`split_command`] has
/// refused every control character, so a space is the only blank left (LLVM
/// also splits on tab, CR, LF, VT, FF and NUL). An unterminated run, which
/// LLVM ends at the end of the line, is refused. Matches LLVM 15 to 19.
fn split_windows(cmd: &str) -> std::result::Result<Vec<String>, &'static str> {
    let c: Vec<char> = cmd.chars().collect();
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quoted = false;
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            ' ' if !quoted => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\\' => {
                let n = c[i..].iter().take_while(|&&x| x == '\\').count();
                i += n;
                in_word = true;
                if c.get(i) == Some(&'"') {
                    cur.extend(std::iter::repeat_n('\\', n / 2));
                    if n % 2 == 1 {
                        cur.push('"');
                        i += 1;
                    }
                } else {
                    cur.extend(std::iter::repeat_n('\\', n));
                }
                // The character after the run (an even run's `"` included)
                // is read on the next turn.
                continue;
            }
            '"' => {
                in_word = true;
                if !quoted {
                    quoted = true;
                } else if c.get(i + 1) == Some(&'"') {
                    i += 1;
                    cur.push('"');
                } else {
                    quoted = false;
                }
            }
            ch => {
                cur.push(ch);
                in_word = true;
            }
        }
        i += 1;
    }
    if quoted {
        return Err(UNTERMINATED);
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

/// clang's `CommandLineArgumentParser` (clang/lib/Tooling/
/// JSONCompilationDatabase.cpp, LLVM 15 to 19), the GNU syntax of
/// `unescapeCommandLine`:
/// words split on a space (its only blank); a backslash outside quotes takes
/// the next character literally; single quotes keep everything to the next
/// single quote; inside double quotes a backslash takes the next character
/// literally, whatever it is (unlike a POSIX shell); quoted and unquoted text
/// next to each other join into one word. An unterminated quote or a
/// trailing lone backslash, which clang ends at the end of the line, is
/// refused.
fn split_gnu(cmd: &str) -> std::result::Result<Vec<String>, &'static str> {
    const TRAILING: &str = "a trailing backslash";
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut it = cmd.chars();
    while let Some(ch) = it.next() {
        match ch {
            ' ' => {
                if in_word {
                    words.push(std::mem::take(&mut cur));
                    in_word = false;
                }
            }
            '\\' => {
                cur.push(it.next().ok_or(TRAILING)?);
                in_word = true;
            }
            '\'' => {
                in_word = true;
                loop {
                    match it.next().ok_or(UNTERMINATED)? {
                        '\'' => break,
                        c => cur.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match it.next().ok_or(UNTERMINATED)? {
                        '"' => break,
                        '\\' => cur.push(it.next().ok_or(UNTERMINATED)?),
                        c => cur.push(c),
                    }
                }
            }
            c => {
                cur.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(cur);
    }
    Ok(words)
}

fn key(name: &str, root: &Path, unit: &Path) -> String {
    let rel = unit.strip_prefix(root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
    format!("{name}:{rel}")
}

fn digest(text: &str) -> String {
    crate::sha256::hex(text.as_bytes())
}

fn read(state: &Path, file: &str) -> BTreeMap<String, String> {
    let Ok(text) = std::fs::read_to_string(state.join(file)) else { return BTreeMap::new() };
    let Ok(v) = crate::json::parse(&text) else { return BTreeMap::new() };
    v.as_object().map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default()
}

fn write(state: &Path, file: &str, map: BTreeMap<String, String>) -> std::result::Result<(), String> {
    std::fs::create_dir_all(state).map_err(|e| e.to_string())?;
    let obj: crate::json::Map = map.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
    let tmp = state.join(format!("{file}.part"));
    std::fs::write(&tmp, format!("{}\n", Value::Object(obj))).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, state.join(file)).map_err(|e| e.to_string())
}

/// `atlas trust`'s usage.
pub const USAGE: &str = "usage: atlas trust cpp ROOT

Approves the compile_commands.json of each C++ unit of the code root ROOT,
as it is now: with code.roots[].cpp.trust \"ask\", scip-clang runs on it
until it changes. A database naming a compiler that is a relative path or a
file inside the repository is refused.";

/// `atlas trust cpp ROOT`.
///
/// # Errors
///
/// The usage; no such code root; a database that cannot be approved.
pub fn cli(args: &[String], code: Option<&crate::code::CodeSetup>) -> std::result::Result<String, String> {
    let [what, name] = args else { return Err(USAGE.to_string()) };
    if what != "cpp" {
        return Err(USAGE.to_string());
    }
    let code = code.ok_or("no code roots are configured")?;
    let root = code.roots.iter().find(|r| r.name == *name).ok_or_else(|| format!("no code root named {name}"))?;
    let walk = root.walk().map_err(|e| e.to_string())?;
    let units: Vec<PathBuf> = crate::code::units(&walk).iter().filter(|u| u.lang.name == "cpp").map(|u| root.root.join(&u.dir)).collect();
    if units.is_empty() {
        return Err(format!("{name} holds no {DATABASE} outside a skipped folder"));
    }
    let done = approve(&root.name, &root.root, &units, &code.dir)?;
    let mut out = format!("approved for scip-clang ({name}):\n");
    for d in done {
        out.push_str(&format!("  {d}\n"));
    }
    if root.cpp != CppTrust::Ask {
        out.push_str("note: code.roots[].cpp.trust is not \"ask\", so the approval is not read\n");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compiler_inside_the_repository_or_relative_is_refused() {
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-{}", std::process::id()));
        std::fs::create_dir_all(t.join("tools")).unwrap();
        let inside = t.join("tools").join("cc");
        std::fs::write(&inside, "").unwrap();
        // A compiler outside the repository, as /usr/bin/c++ would be.
        let sys = std::env::temp_dir().join(format!("atlas-cpp-trust-sys-{}", std::process::id()));
        std::fs::create_dir_all(&sys).unwrap();
        std::fs::write(sys.join("c++"), "").unwrap();
        let raw = sys.join("c++").to_string_lossy().into_owned();
        // JSON text of a path: a Windows path's backslashes are escaped. The
        // `command` form is split by POSIX rules, which refuse a backslash, so
        // its paths use `/` (also valid on Windows).
        let esc = |s: &str| s.replace('\\', "\\\\");
        let fwd = |s: &str| s.replace('\\', "/");
        let cxx = esc(&raw);
        let cmd = fwd(&raw);
        let db = |c: &str| format!(r#"[{{"directory": ".", "arguments": ["{}", "-c", "a.cc"], "file": "a.cc"}}]"#, esc(c));
        assert!(compilers_outside(&db(&raw), &t).is_ok());
        assert!(compilers_outside(&db(&inside.to_string_lossy()), &t).unwrap_err().contains("inside the repository"));
        assert!(compilers_outside(&db("./tools/cc"), &t).unwrap_err().contains("relative path"));
        // Windows spellings that are not absolute, and a `..` that comes back
        // into the root.
        for rel in [r"C:tools\cc", r"tools\cc", "../x/cc"] {
            assert!(compilers_outside(&db(rel), &t).unwrap_err().contains("relative path"), "{rel}");
        }
        // A rooted path with no drive is refused as a non-plain path.
        assert!(compilers_outside(&db(r"\cc"), &t).unwrap_err().contains("network or device path"));
        let back = format!("{}/../{}/tools/cc", t.display(), t.file_name().unwrap().to_string_lossy());
        assert!(compilers_outside(&db(&back), &t).unwrap_err().contains("inside the repository"), "{back}");
        assert!(compilers_outside(&format!(r#"[{{"command": "\"{cmd}\" -c a.cc", "file": "a.cc"}}]"#), &t).is_ok());
        assert!(compilers_outside(r#"[{"command": "tools/cc -c a.cc", "file": "a.cc"}]"#, &t).is_err());
        // Shell quoting joins words: `/usr/bin/c""++` is `/usr/bin/c++`, and
        // a quoted relative path is still relative.
        let joined = format!("{}/c\\\"\\\"++", fwd(&sys.to_string_lossy()));
        assert!(compilers_outside(&format!(r#"[{{"command": "{joined} -c a.cc"}}]"#), &t).is_ok(), "{joined}");
        assert!(compilers_outside(r#"[{"command": "\"./tools/cc\" -c a.cc"}]"#, &t).unwrap_err().contains("relative path"));
        // An argument that loads another program, an unreadable entry, an
        // unterminated quote, an unresolvable compiler: all refused.
        for bad in [
            r#"[{"arguments": ["/usr/bin/c++", "-fplugin=/tmp/x.so", "-c", "a.cc"]}]"#,
            r#"[{"arguments": ["/usr/bin/c++", "-B/tmp/evil", "-c", "a.cc"]}]"#,
            r#"[{"arguments": ["/usr/bin/c++", "-Xclang", "-load", "-Xclang", "/tmp/x.so"]}]"#,
            r#"[{"arguments": ["/usr/bin/c++", "@flags.rsp"]}]"#,
            r#"[{"file": "a.cc"}]"#,
            r#"[{"command": "\"/usr/bin/c++ -c a.cc"}]"#,
            r#"[{"arguments": ["/no/such/compiler", "-c", "a.cc"]}]"#,
        ] {
            assert!(compilers_outside(bad, &t).is_err(), "{bad}");
        }
        assert_eq!(split_command(r#"a "b c" "f g"h"#).unwrap(), ["a", "b c", "f gh"]);
        assert_eq!(split_gnu(r#"a 'f g'h"#).unwrap(), ["a", "f gh"]);
        assert_eq!(split_windows(r#"a 'f g'h"#).unwrap(), ["a", "'f", "g'h"]);
        assert_eq!(split_gnu(r"a d\ e").unwrap(), ["a", "d e"]);
        assert_eq!(split_windows(r"a d\ e").unwrap(), ["a", r"d\", "e"]);
        assert_eq!(split_command("a\u{b}b"), Err("a control character"), "a vertical tab is refused");
        // Only flags safe to index with pass.
        let ok = format!(
            r#"[{{"arguments": ["{cxx}", "-std=c++20", "-O2", "-Iinclude", "-isystem", "/usr/include", "-DX=1", "-Wall", "-fPIC", "-c", "a.cc", "-o", "a.o"]}}]"#
        );
        assert!(compilers_outside(&ok, &t).is_ok(), "{ok}");
        for flag in [
            "-wrapper",
            "-specs=x",
            "--config=x",
            "-Xclang",
            "--rtlib=x",
            "-fplugin-arg-x",
            "-Wp,x",
            "-no-canonical-prefixes",
            "--prefix=x",
            "-gcc-toolchain=/tmp/x",
            "-fno-integrated-cc1",
            "-fcompare-debug",
            "--sysroot=/tmp/x",
            "-fopenmp-targets=nvptx64",
            "-xcuda",
        ] {
            let db = format!(r#"[{{"arguments": ["{cxx}", "{flag}", "-c", "a.cc"]}}]"#);
            assert!(compilers_outside(&db, &t).unwrap_err().contains("not on atlas's list"), "{flag}");
        }
        // -x takes only a C or C++ language; -isysroot is refused.
        for (flag, v) in [("-x", "cuda"), ("-x", "hip"), ("-isysroot", "/tmp/x")] {
            let db = format!(r#"[{{"arguments": ["{cxx}", "{flag}", "{v}", "-c", "a.cc"]}}]"#);
            assert!(compilers_outside(&db, &t).unwrap_err().contains("not on atlas's list"), "{flag} {v}");
        }
        // A source file of another language is refused.
        for src in ["kernel.cu", "a.hip", "k.cl", "start.s"] {
            let db = format!(r#"[{{"arguments": ["{cxx}", "-c", "{src}"]}}]"#);
            assert!(compilers_outside(&db, &t).unwrap_err().contains("not on atlas's list"), "{src}");
        }
        for flag in ["-fsycl", "-foffload=x", "-fcuda-is-device", "-fhip-new-launch-api", "-fopenmp-targets=x"] {
            let db = format!(r#"[{{"arguments": ["{cxx}", "{flag}", "-c", "a.cc"]}}]"#);
            assert!(compilers_outside(&db, &t).is_err(), "{flag}");
        }
        let db = format!(r#"[{{"arguments": ["{cxx}", "-x", "c++", "-c", "a.cc"]}}]"#);
        assert!(compilers_outside(&db, &t).is_ok(), "{db}");
        // A flag's value is never a flag or a response file.
        for v in ["@evil.rsp", "-fplugin=/tmp/x.so"] {
            let db = format!(r#"[{{"arguments": ["{cxx}", "-I", "{v}", "-c", "a.cc"]}}]"#);
            assert!(compilers_outside(&db, &t).unwrap_err().contains("not on atlas's list"), "{v}");
        }
        std::fs::write(sys.join("clang-cl"), "").unwrap();
        let cl = format!(r#"[{{"arguments": ["{}", "a.cc"]}}]"#, esc(&sys.join("clang-cl").to_string_lossy()));
        assert!(compilers_outside(&cl, &t).unwrap_err().contains("cl-style"));
        // Flags that write a file the database names are refused; -o only
        // as a relative path that stays below the entry's folder.
        for flag in [
            vec!["-MF", "out.d"],
            vec!["-MFout.d"],
            vec!["-MD"],
            vec!["-MMD"],
            vec!["-MJ", "x.json"],
            vec!["-fmodules-cache-path=/tmp/m"],
            vec!["-ftime-trace=/tmp/t"],
            vec!["-ftime-trace"],
            vec!["-gsplit-dwarf"],
            vec!["-gen-reproducer"],
            vec!["-fcrash-diagnostics-dir=/tmp/c"],
            vec!["-fprofile-instr-generate=/tmp/p"],
            vec!["-fprofile-generate=/tmp/p"],
            vec!["--serialize-diagnostics", "/tmp/d"],
            vec!["-fsave-optimization-record"],
            vec!["-foptimization-record-file=/tmp/r"],
            vec!["-o", "../../.bashrc"],
            vec!["-o", "/home/x/.bashrc"],
            vec!["-o", r"..\x"],
            vec!["-o../x"],
        ] {
            let args = flag.iter().map(|f| format!("\"{}\"", esc(f))).collect::<Vec<_>>().join(", ");
            let db = format!(r#"[{{"arguments": ["{cxx}", {args}, "-c", "a.cc"]}}]"#);
            assert!(compilers_outside(&db, &t).unwrap_err().contains("not on atlas's list"), "{flag:?}");
        }
        std::fs::remove_dir_all(&t).ok();
        std::fs::remove_dir_all(&sys).ok();
    }

    #[test]
    fn a_network_or_device_path_is_refused_before_any_filesystem_call() {
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-net-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let esc = |s: &str| s.replace('\\', "\\\\");
        let looked = std::cell::RefCell::new(Vec::<PathBuf>::new());
        let mut spy = |p: &Path| -> std::io::Result<PathBuf> {
            looked.borrow_mut().push(p.to_path_buf());
            Err(std::io::Error::other("looked up"))
        };
        let compilers = [
            r"\\host\share\cc.exe",
            r"\\?\C:\tools\cc.exe",
            r"\\?\UNC\host\share\cc.exe",
            r"\\.\pipe\cc",
            r"\\.\C:\cc",
            "//host/share/cc",
            "//?/C:/cc",
            r"\\127.0.0.1@80\DavWWWRoot\cc.exe",
        ];
        for c in compilers {
            let db = format!(r#"[{{"arguments": ["{}", "-c", "a.cc"]}}]"#, esc(c));
            let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
            assert!(e.contains("network or device path"), "{c}: {e}");
            // The command form (no backslash is allowed there).
            if !c.contains('\\') {
                let db = format!(r#"[{{"command": "{c} -c a.cc"}}]"#);
                let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
                assert!(e.contains("network or device path"), "{c}: {e}");
            }
        }
        // The same paths as the value of a path flag, attached or separate,
        // or as the source file or the entry's folder.
        for p in [
            r"\\host\share\inc",
            "//host/share/inc",
            r"\??\UNC\host\share\inc",
            r"\??\unc\host\share\inc",
            r"\??\C:\inc",
            "/??/UNC/host/share/inc",
            r"\\?\UNC\host\share\inc",
            r"\Device\Mup\host\share\inc",
            r"\device\mup\host\share\inc",
            r"\GLOBAL??\UNC\host\share\inc",
            r"/\host\share\inc",
            r"\/host/share/inc",
        ] {
            for args in [
                vec![format!("-fmodule-file=m={p}")],
                vec![format!("-fmodule-file=m={p}"), "-c".to_string()],
                vec![format!("-fprebuilt-module-path={p}")],
                vec![format!("--sysroot={p}")],
                vec![format!("-Wl,-rpath,{p}")],
                vec!["-I".to_string(), p.to_string()],
                vec![format!("-I{p}")],
                vec!["-isystem".to_string(), p.to_string()],
                vec!["-include".to_string(), p.to_string()],
                vec![format!("-include{p}")],
                vec![format!("{p}/a.cc")],
            ] {
                let list = args.iter().map(|a| format!("\"{}\"", esc(a))).collect::<Vec<_>>().join(", ");
                let db = format!(r#"[{{"arguments": ["/usr/bin/cc", {list}, "-c", "a.cc"]}}]"#);
                let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
                assert!(e.contains("network or device path"), "{args:?}: {e}");
                // The command form has no backslash: only the forward-slash paths.
                if !p.contains('\\') {
                    let cmd = args.join(" ");
                    let db = format!(r#"[{{"command": "/usr/bin/cc {cmd} -c a.cc"}}]"#);
                    let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
                    assert!(e.contains("network or device path"), "{cmd}: {e}");
                }
            }
            for field in ["directory", "file"] {
                let db = format!(r#"[{{"{field}": "{}", "arguments": ["/usr/bin/cc", "-c", "a.cc"]}}]"#, esc(p));
                assert!(compilers_outside_with(&db, &t, &mut spy).unwrap_err().contains("network or device path"), "{field} {p}");
            }
            // As the compiler itself.
            let db = format!(r#"[{{"arguments": ["{}", "-c", "a.cc"]}}]"#, esc(p));
            assert!(compilers_outside_with(&db, &t, &mut spy).unwrap_err().contains("network or device path"), "cc {p}");
        }
        assert!(looked.borrow().is_empty(), "looked up: {:?}", looked.borrow());
        std::fs::remove_dir_all(&t).ok();
    }

    /// What CMake's Ninja generator writes on Windows: native paths.
    const CMAKE_WIN: &str = r"C:\PROGRA~1\LLVM\bin\clang++.exe -IC:/p/inc -o CMakeFiles\a.dir\a.cc.obj -c C:\p\a.cc";

    /// A command as a JSON string body.
    fn json_str(c: &str) -> String {
        c.replace('\\', "\\\\").replace('"', "\\\"")
    }

    /// `TokenizeWindowsCommandLine`'s rules, run on every host.
    #[test]
    fn the_windows_rules_split_backslashes_as_llvm_does() {
        let w = |c: &str| split_windows(c);
        assert_eq!(
            w(CMAKE_WIN).unwrap(),
            [r"C:\PROGRA~1\LLVM\bin\clang++.exe", "-IC:/p/inc", "-o", r"CMakeFiles\a.dir\a.cc.obj", "-c", r"C:\p\a.cc"]
        );
        // 2n backslashes before `"` give n, and the `"` toggles the run.
        assert_eq!(w(r#"a\\"b c""#).unwrap(), [r"a\b c"]);
        assert_eq!(w(r#"a\\\\"b c""#).unwrap(), [r"a\\b c"]);
        // 2n+1 give n and a literal `"`.
        assert_eq!(w(r#"-DX=\\\"a"#).unwrap(), [r#"-DX=\"a"#]);
        assert_eq!(w(r#"-DX=\"a b\""#).unwrap(), [r#"-DX="a"#, r#"b""#]);
        assert_eq!(w(r#""a\" b""#).unwrap(), [r#"a" b"#], "an odd run keeps the quoted run open");
        // Backslashes before anything else are literal, a trailing one too.
        assert_eq!(w(r"a\\\b").unwrap(), [r"a\\\b"]);
        assert_eq!(w(r"cc a.cc\").unwrap(), ["cc", r"a.cc\"]);
        // `""` inside a run is one `"`.
        assert_eq!(w(r#""a""b c""#).unwrap(), [r#"a"b c"#]);
        // The first word is read like any other (no program-name rule).
        assert_eq!(w(r#"C:\a\"b c"#).unwrap(), [r#"C:\a"b"#, "c"]);
        // `'` is an ordinary character; a lone `"` is refused.
        assert_eq!(w("cc ' -c").unwrap(), ["cc", "'", "-c"]);
        assert_eq!(w(r#"cc " -c"#), Err(UNTERMINATED));
    }

    /// clang's `CommandLineArgumentParser` rules, run on every host.
    #[test]
    fn the_gnu_rules_split_as_clangs_parser_does() {
        let g = |c: &str| split_gnu(c);
        // CMake on Linux writes a string define as `\"...\"`.
        assert_eq!(g(r#"/usr/bin/c++ -DFOO=\"bar\" -c a.cc"#).unwrap(), ["/usr/bin/c++", r#"-DFOO="bar""#, "-c", "a.cc"]);
        assert_eq!(g(r#"-DX=\\\"a"#).unwrap(), [r#"-DX=\"a"#]);
        assert_eq!(g(r#"a\\"b c""#).unwrap(), [r"a\b c"]);
        // Inside double quotes a backslash takes any character literally.
        assert_eq!(g(r#""a\b\"c""#).unwrap(), [r#"ab"c"#]);
        assert_eq!(g(r#"cc "a""b c" x"#).unwrap(), ["cc", "ab c", "x"]);
        assert_eq!(g(r"C:\PROGRA~1\LLVM\bin\clang++.exe").unwrap(), ["C:PROGRA~1LLVMbinclang++.exe"]);
        assert_eq!(g(r"cc a.cc\"), Err("a trailing backslash"));
        assert_eq!(g(r#"cc " -c"#), Err(UNTERMINATED));
        assert_eq!(g("cc ' -c"), Err(UNTERMINATED));
    }

    /// `split_command` picks this host's rules; the refusals shared by both.
    #[test]
    fn a_command_is_split_by_this_hosts_rules() {
        let s = |c: &str| split_command(c);
        #[cfg(windows)]
        {
            assert_eq!(s(r"cc a.cc\").unwrap(), ["cc", r"a.cc\"]);
            assert_eq!(s("cc 'a b'").unwrap(), ["cc", "'a", "b'"]);
            assert_eq!(s(r#"cc a\\"b c""#).unwrap(), ["cc", r"a\b c"]);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(s(r"cc a.cc\"), Err("a trailing backslash"));
            assert_eq!(s("cc 'a b'").unwrap(), ["cc", "a b"]);
            assert_eq!(s(r#"cc a\\"b c""#).unwrap(), ["cc", r"a\b c"]);
        }
        assert_eq!(s(r#"cc -DX=\\\"a"#).unwrap(), ["cc", r#"-DX=\"a"#], "both rules read this run alike");
        assert_eq!(s(r#"cc " -c a.cc"#), Err(UNTERMINATED));
        assert_eq!(s(r#"cc "" -c a.cc"#), Err("an empty word"));
        assert_eq!(s("cc\t-c a.cc"), Err("a control character"));
        assert_eq!(s("cc -c a.cc\n"), Err("a control character"));
    }

    /// The review's CMake-Ninja Windows entry is read and reaches the
    /// compiler check on Windows.
    #[cfg(windows)]
    #[test]
    fn a_cmake_windows_command_reaches_the_compiler_check() {
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-cmake-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let looked = std::cell::RefCell::new(Vec::new());
        let mut spy = |p: &Path| -> std::io::Result<PathBuf> {
            looked.borrow_mut().push(p.to_path_buf());
            Err(std::io::Error::other("spy"))
        };
        let db = format!(r#"[{{"directory": "C:/p/build", "file": "C:/p/a.cc", "command": "{}"}}]"#, json_str(CMAKE_WIN));
        let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
        assert!(e.contains("cannot be resolved (spy)"), "{e}");
        assert_eq!(*looked.borrow(), [PathBuf::from(r"C:\PROGRA~1\LLVM\bin\clang++.exe")]);
        std::fs::remove_dir_all(&t).ok();
    }

    /// Off Windows the same entry is split by GNU rules, as clang there reads
    /// it: the backslashes escape, and the compiler is a bare name.
    #[cfg(not(windows))]
    #[test]
    fn a_cmake_windows_command_is_read_by_gnu_rules_elsewhere() {
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-cmake-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let mut spy = |_: &Path| -> std::io::Result<PathBuf> { Err(std::io::Error::other("spy")) };
        let db = format!(r#"[{{"command": "{}"}}]"#, json_str(CMAKE_WIN));
        let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
        assert!(e.contains("C:PROGRA~1LLVMbinclang++.exe, not found on PATH"), "{e}");
        std::fs::remove_dir_all(&t).ok();
    }

    /// 0012's case: `'` is a quote for GNU rules and a plain character for
    /// Windows ones, so on Windows a response file and a plugin show.
    #[test]
    fn a_response_file_behind_single_quotes_is_refused_on_windows() {
        let hidden = "/usr/bin/cc -DX='a @//host/share/r -fplugin=x.dll' -c a.cc";
        assert_eq!(split_gnu(hidden).unwrap()[1], "-DX=a @//host/share/r -fplugin=x.dll", "GNU rules see one -D word");
        assert_eq!(split_windows(hidden).unwrap().len(), 6, "Windows rules see the response file and the plugin");
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-hidden-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let mut spy = |_: &Path| -> std::io::Result<PathBuf> { Err(std::io::Error::other("spy")) };
        let db = format!(r#"[{{"command": "{}"}}]"#, json_str(hidden));
        let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
        #[cfg(windows)]
        assert!(e.contains("@//host/share/r") || e.contains("-fplugin"), "{e}");
        // Elsewhere clang reads the one -D word too, so no response file is
        // read: the entry goes on to the compiler check.
        #[cfg(not(windows))]
        assert!(e.contains("/usr/bin/cc") && !e.contains("@//host"), "{e}");
        std::fs::remove_dir_all(&t).ok();
    }

    /// Response files and control characters stay refused, and every refusal
    /// names its cause.
    #[test]
    fn a_command_refusal_names_its_cause() {
        let t = std::env::temp_dir().join(format!("atlas-cpp-trust-split-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let mut spy = |_: &Path| -> std::io::Result<PathBuf> { Err(std::io::Error::other("looked up")) };
        for c in [
            "/usr/bin/cc @//host/share/r -c a.cc",
            "/usr/bin/cc \"@//host/share/r\" -c a.cc",
            "/usr/bin/cc '@//host/share/r' -c a.cc",
            "/usr/bin/cc @flags.rsp -c a.cc",
            "/usr/bin/cc \"@flags.rsp\" -c a.cc",
        ] {
            let db = format!(r#"[{{"command": "{}"}}]"#, json_str(c));
            let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
            assert!(e.contains("@") && !e.contains("`command` with"), "{c}: {e}");
        }
        // An accepted entry reaches the filesystem checks (it is refused only
        // for the compiler, not for its quoting or its flags), on either host.
        for c in [r#"/no/such/cc -DFOO="bar" -c a.cc"#, r#"/no/such/cc -DFOO=\"bar\" -c a.cc"#] {
            let db = format!(r#"[{{"command": "{}"}}]"#, json_str(c));
            let e = compilers_outside_with(&db, &t, &mut spy).unwrap_err();
            assert!(e.contains("/no/such/cc") && !e.contains("`command` with") && !e.contains("not on atlas's list"), "{e}");
        }
        // A relative backslash path that is no flag is no network path; flag
        // letters in front of one are still stripped.
        let w = |a: &[&str]| network_arg(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(str::to_string);
        assert_eq!(w(&[r"CMakeFiles\a.dir\a.cc.obj", r"C:\p\a.cc", "a=b"]), None);
        assert_eq!(w(&[r"x=\\host\s\m"]).as_deref(), Some(r"x=\\host\s\m"));
        assert_eq!(w(&[r"-I\\host\s"]).as_deref(), Some(r"-I\\host\s"));
        // Each unreadable entry says why.
        for (db, why) in [
            (r#"[{"file": "a.cc"}]"#, "entry 0 has neither `arguments` nor `command`: not run"),
            (r#"[{"command": 7}]"#, "entry 0 has a `command` that is no string"),
            (r#"[{"arguments": "cc"}]"#, "entry 0 has an `arguments` that is no array"),
            (r#"[{"arguments": ["cc", 7]}]"#, "entry 0 has `arguments` word 1 that is no string"),
            (r#"[{"arguments": ["/usr/bin/cc", "-o\u0000", "/x/y.cc"]}]"#, "entry 0 has `arguments` word 1 with a control character"),
            (r#"[{"command": "/usr/bin/cc -o\u0000 /x/y.cc"}]"#, "entry 0 has a `command` with a control character"),
            (r#"[{"command": "/usr/bin/cc \"-c a.cc"}]"#, "entry 0 has a `command` with an unterminated quote"),
            (r#"[{"command": "/usr/bin/cc \"\" a.cc"}]"#, "entry 0 has a `command` with an empty word"),
        ] {
            let e = compilers_outside_with(db, &t, &mut spy).unwrap_err();
            assert!(e.contains(why), "{db}: {e}");
        }
        std::fs::remove_dir_all(&t).ok();
    }
}
