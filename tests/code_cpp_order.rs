//! The driver order of a C++ unit: scip-clang (found and trusted) for
//! references, else clangd through the language-server driver for
//! definitions, else atlas's scanner. Both tools sit behind the root's
//! `cpp.trust` gate, because both read the repository's own
//! `compile_commands.json`.
//!
//! No real tool runs: `ATLAS_TEST_LSP_FAKE` (the `test-seams` feature) makes
//! the `atlas` test binary a scripted language server, and scip-clang is a
//! stand-in script. One test, because the script is passed through the
//! environment, which every test of this binary would share.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use atlas::code::{CodeSetup, Indexers};
use atlas::code_index::{self, IndexReport, RustSource};
use atlas::config::CppTrust;
use common::*;

fn vaults(db: &Path) -> atlas::paths::Vaults {
    let d = db.parent().unwrap().join("notes");
    fs::create_dir_all(&d).unwrap();
    atlas::paths::Vaults::new(&[("notes".to_string(), d)]).unwrap()
}

fn setup(root: &Path, db: &Path, indexers: Indexers, trust: CppTrust) -> CodeSetup {
    let spec = atlas::config::CodeSpec {
        roots: vec![atlas::config::CodeRootSpec {
            name: "svc".into(),
            root: root.to_path_buf(),
            build_scripts: false,
            scip: Default::default(),
            cpp: trust,
            exclude: Vec::new(),
        }],
        debounce_s: Some(0),
        ..Default::default()
    };
    let mut code = CodeSetup::from_spec(&spec, db, false);
    code.defer_on_cargo = false;
    code.indexers = indexers;
    code
}

fn index(root: &Path, db: &Path, indexers: Indexers, trust: CppTrust) -> IndexReport {
    let code = setup(root, db, indexers, trust);
    drop(atlas::store::Store::open(db, vaults(db)).unwrap());
    let mut conn = atlas::db::Connection::open(db).unwrap();
    code_index::index_root(&code, &mut conn, &code.roots[0], &RustSource::ScanOnly("test".into())).unwrap()
}

fn asked(log: &Path) -> Vec<String> {
    fs::read_to_string(log).unwrap_or_default().lines().filter_map(|l| l.strip_prefix("ask ")).map(str::to_string).collect()
}

/// A stand-in scip-clang that copies the fixture's index to its output path
/// (`--version` answers a version), or exits 1 when `works` is false.
#[cfg(unix)]
fn scip_clang(dir: &Path, works: bool) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(dir).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/scip/cpp/index.scip");
    fs::copy(fixture, dir.join("index.scip")).unwrap();
    let p = dir.join("scip-clang");
    let run = if works { "cp \"$(dirname \"$0\")/index.scip\" \"$4\"\n" } else { "exit 1\n" };
    fs::write(&p, format!("#!/bin/sh\n[ \"$1\" = --version ] && echo 'scip-clang 0.4.1' && exit 0\n{run}")).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn note(rep: &IndexReport) -> String {
    assert_eq!(rep.units.len(), 1, "{:?}", rep.units);
    rep.units[0].source.clone()
}

#[test]
fn a_cpp_unit_is_indexed_by_scip_clang_else_clangd_else_the_scanner() {
    let t = Temp::new("cpp-order");
    let root = t.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    // The scripted server reads Python-shaped lines.
    write(&root.join("shapes.cpp"), "class Circle:\n    def area(self):\n        pass\n");
    write(&root.join("compile_commands.json"), "[]\n");
    let log = t.path().join("server.log");
    std::env::set_var("ATLAS_TEST_LSP_FAKE", format!(r#"{{"version": "7.0", "log": "{}"}}"#, log.to_string_lossy().replace('\\', "/")));
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_atlas"));
    let db = t.path().join("state/atlas.sqlite");
    let clangd = || Indexers::Chosen(vec![("scip-clang".into(), None), ("clangd".into(), Some(exe.clone()))]);
    let neither = || Indexers::Chosen(vec![("scip-clang".into(), None), ("clangd".into(), None)]);

    // Neither runs: the scanner, and the note says it.
    let n = note(&index(&root, &db, neither(), CppTrust::Always));
    assert!(n.starts_with("scan only"), "{n}");
    assert!(asked(&log).is_empty());

    // clangd present and the root trusted: clangd serves, and the note says so.
    let n = note(&index(&root, &db, clangd(), CppTrust::Always));
    assert!(n.starts_with("clangd") && n.ends_with("(lsp)"), "{n}");
    assert_eq!(asked(&log), ["shapes.cpp"]);

    // The gate covers clangd, which reads the database: nothing starts on a
    // root that is off, nor on a database not approved since it last changed.
    fs::remove_file(&log).unwrap();
    let state = setup(&root, &db, clangd(), CppTrust::Off).dir;
    let _ = fs::remove_dir_all(&state);
    let n = note(&index(&root, &db, clangd(), CppTrust::Off));
    assert!(n.starts_with("scan only") && n.contains("off for this root"), "{n}");
    let n = note(&index(&root, &db, clangd(), CppTrust::Ask));
    assert!(n.starts_with("scan only") && n.contains("not approved"), "{n}");
    assert!(asked(&log).is_empty(), "clangd started on an untrusted database");
    atlas::cpp_trust::approve("svc", &root, std::slice::from_ref(&root), &state).unwrap();
    let n = note(&index(&root, &db, clangd(), CppTrust::Ask));
    assert!(n.starts_with("clangd") && n.ends_with("(lsp)"), "{n}");
    assert_eq!(asked(&log), ["shapes.cpp"]);
    // Nothing is written into the repository.
    let mut names: Vec<String> = fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["compile_commands.json", "shapes.cpp"]);

    // scip-clang found and trusted comes first: clangd is not asked.
    #[cfg(unix)]
    {
        fs::remove_file(&log).unwrap();
        // The server's cache would answer without a start.
        for e in fs::read_dir(&state).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "lsp") {
                fs::remove_file(e.path()).unwrap();
            }
        }
        let bin = t.path().join("bin");
        let tool = scip_clang(&bin, true);
        let both = Indexers::Chosen(vec![("scip-clang".into(), Some(tool)), ("clangd".into(), Some(exe.clone()))]);
        let n = note(&index(&root, &db, both, CppTrust::Always));
        assert_eq!(n, "scip-clang 0.4.1");
        assert!(asked(&log).is_empty(), "clangd ran beside a working scip-clang");
        // A scip-clang that fails hands the unit to clangd.
        let tool = scip_clang(&t.path().join("bin2"), false);
        let both = Indexers::Chosen(vec![("scip-clang".into(), Some(tool)), ("clangd".into(), Some(exe.clone()))]);
        let n = note(&index(&root, &db, both, CppTrust::Always));
        assert!(n.starts_with("clangd") && n.ends_with("(lsp)"), "{n}");
        assert_eq!(asked(&log), ["shapes.cpp"]);
    }
}
