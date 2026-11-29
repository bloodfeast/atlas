//! The plugin's `bin/atlas` launcher under Git Bash, as Claude Code runs a
//! command hook on Windows: it hands over to `atlas.exe` beside it before
//! running any command (#446 review S-D: `uname`, `dirname` and a `cd`
//! subshell were about 115 ms of every hook there).
#![cfg(windows)]

mod common;

use std::process::Command;

use common::*;

#[test]
fn under_git_bash_the_launcher_execs_atlas_exe_without_running_a_command() {
    let Some(bash) = [r"C:\Program Files\Git\bin\bash.exe"].iter().map(std::path::PathBuf::from).find(|p| p.is_file()) else {
        eprintln!("no Git Bash here: skipped");
        return;
    };
    let t = Temp::new("launcher-win");
    let bin_dir = t.path().join("plugin").join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts").join("launcher.sh"), bin_dir.join("atlas")).unwrap();
    std::fs::copy(bin(), bin_dir.join("atlas.exe")).unwrap();
    // A `uname` first on PATH that names another system: the launcher must
    // not ask it.
    let fake = t.path().join("fake");
    std::fs::create_dir_all(&fake).unwrap();
    std::fs::write(fake.join("uname"), "#!/bin/sh\necho Linux\n").unwrap();
    let root = t.path().join("plugin").to_string_lossy().replace('\\', "/");
    let fake_unix = fake.to_string_lossy().replace('\\', "/");
    let out = Command::new(bash)
        .arg("-c")
        .arg(format!("export PATH=\"$(cygpath -u '{fake_unix}'):$PATH\"; \"{root}/bin/atlas\" --version"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.starts_with("atlas "), "{text} {}", String::from_utf8_lossy(&out.stderr));
}
