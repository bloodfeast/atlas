//! The memory index as a tree: a flat index becomes a root, branches and
//! hubs every memory is reachable through; rebuilds are stable (nothing
//! changed writes nothing, a new memory touches only its path, a split
//! renames no untouched hub); a writer's root line is filed; the sync reads
//! the tree.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use atlas::memory::export::{ExportSpec, Shape};
use atlas::memory::settings::Settings;
use atlas::memory::sync;
use atlas::memory::tree::{self, BranchSpec, Churn, TreeSpec};
use atlas::memory::{import, MemoryStore};
use common::*;

fn spec() -> TreeSpec {
    let b = |name: &str, words: &[&str], types: &[&str]| BranchSpec {
        repo: None,
        name: name.into(),
        title: format!("{name} branch"),
        hook: format!("everything {name}"),
        words: words.iter().map(|w| w.to_string()).collect(),
        types: types.iter().map(|w| w.to_string()).collect(),
    };
    let mut t = TreeSpec::new("memory");
    t.hub_max = 6;
    t.hub_target = 6;
    t.hub_min = 2;
    t.format = tree::LineFormat::Link;
    t.branches = vec![b("alpha", &["alpha*"], &[]), b("beta", &["beta*"], &[]), b("notes", &[], &["user"])];
    t.validate().unwrap();
    t
}

fn mem(name: &str, desc: &str, kind: &str, pinned: bool, body: &str) -> String {
    let pin = if pinned { "pinned: true\n" } else { "" };
    format!("---\nname: {name}\ndescription: {desc}\n{pin}metadata:\n  type: {kind}\n---\n\n{body}\n")
}

/// Two alpha topics (cache, render), betas, and two memories no word
/// places (one by meaning near the cache memories).
fn folder(tag: &str) -> (Temp, PathBuf) {
    let tmp = Temp::new(tag);
    let dir = tmp.path().join("memory");
    let mut index = String::new();
    let mut add = |stem: &str, desc: &str, kind: &str, pinned: bool| {
        write(&dir.join(format!("{stem}.md")), &mem(stem, desc, kind, pinned, &format!("Body of {stem}: {desc}.")));
        index.push_str(&format!("- [{} title]({stem}.md) - {desc}\n", stem.replace('-', " ")));
    };
    for i in 0..5 {
        add(&format!("alpha-cache-{i}"), &format!("the cache eviction bound and cache warmup rule number {i}"), "feedback", i == 0);
        add(&format!("alpha-render-{i}"), &format!("the render shadow pass and render light budget fact {i}"), "project", false);
    }
    for i in 0..4 {
        add(&format!("beta-{i}"), &format!("the beta release checklist item {i}"), "project", i == 1);
    }
    add("eviction-warmup", "cache eviction warmup bound for the cache", "project", false);
    add("who-the-user-is", "the user prefers short answers", "user", false);
    write(&dir.join("MEMORY.md"), &index);
    (tmp, dir)
}

fn lexical() -> impl FnMut(&[String]) -> Vec<Vec<f32>> + Send {
    |t: &[String]| tree::lexical_vectors(t)
}

fn rebuild(dir: &Path, s: &TreeSpec) -> Churn {
    let mut e = lexical();
    tree::rebuild(dir, "MEMORY.md", s, &mut e, true).unwrap().0
}

fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    for sub in ["", "index"] {
        let d = if sub.is_empty() { dir.to_path_buf() } else { dir.join(sub) };
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.path().is_file() {
                let name = e.file_name().to_string_lossy().into_owned();
                let rel = if sub.is_empty() { name } else { format!("{sub}/{name}") };
                out.insert(rel, fs::read(e.path()).unwrap());
            }
        }
    }
    out
}

fn changed(a: &BTreeMap<String, Vec<u8>>, b: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter().filter(|k| a.get(*k) != b.get(*k)).cloned().collect()
}

/// The hub files on the path from the root to a memory.
fn path_to(dir: &Path, stem: &str) -> Vec<String> {
    let mut out = vec!["MEMORY.md".to_string()];
    for e in fs::read_dir(dir.join("index")).unwrap().flatten() {
        let t = fs::read_to_string(e.path()).unwrap_or_default();
        if t.contains(&format!("](../{stem}.md)")) {
            let f = e.file_name().to_string_lossy().into_owned();
            out.push(format!("index/{f}"));
            // Its parent branch, if it is a part of one.
            for p in fs::read_dir(dir.join("index")).unwrap().flatten() {
                if fs::read_to_string(p.path()).unwrap_or_default().contains(&format!("]({f})")) {
                    out.push(format!("index/{}", p.file_name().to_string_lossy()));
                }
            }
        }
    }
    out
}

#[test]
fn a_flat_index_becomes_a_tree_every_memory_is_reachable_through() {
    let (_t, dir) = folder("tree-build");
    let flat = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    let s = spec();
    let churn = rebuild(&dir, &s);
    assert_eq!(churn.added.len(), 16, "{churn:?}");
    assert_eq!(churn.backup.as_deref(), Some("index/MEMORY.md.before-tree"));
    assert_eq!(fs::read_to_string(dir.join("index").join("MEMORY.md.before-tree")).unwrap(), flat);
    let nav = tree::check(&dir, "MEMORY.md", &s).unwrap();
    assert!(nav.problems.is_empty(), "{:?}", nav.problems);
    assert_eq!(nav.leaves, 16);
    assert!(nav.depth.values().all(|&d| d <= 3), "{:?}", nav.depth);
    assert!(nav.fanout_max <= s.hub_max);
    // Alpha (11 memories with the one placed by meaning) was split; the
    // cache memories share a part.
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(root.contains(tree::MARKER) && root.contains("](index/alpha.md)") && root.contains("](index/notes.md)"), "{root}");
    let alpha = fs::read_to_string(dir.join("index").join("alpha.md")).unwrap();
    assert!(!alpha.contains("](../"), "a split branch lists its parts: {alpha}");
    let cache_hub = path_to(&dir, "alpha-cache-1")[1].clone();
    for i in 0..5 {
        assert_eq!(path_to(&dir, &format!("alpha-cache-{i}"))[1], cache_hub);
    }
    assert_eq!(path_to(&dir, "eviction-warmup")[1], cache_hub, "placed by meaning beside the cache memories");
    // Pins: in the root and in their branch.
    assert!(root.contains("- [alpha cache 0 title](alpha-cache-0.md)") && root.contains("- [beta 1 title](beta-1.md)"));
    assert_eq!(path_to(&dir, "beta-1").len(), 2);
    // Lines keep the text the flat index gave them.
    let beta = fs::read_to_string(dir.join("index").join("beta.md")).unwrap();
    assert!(beta.contains("- [beta 2 title](../beta-2.md) - the beta release checklist item 2\n"), "{beta}");
    // Types place too.
    assert!(fs::read_to_string(dir.join("index").join("notes.md")).unwrap().contains("who-the-user-is.md"));
    assert!(root.lines().count() < flat.lines().count());
}

#[test]
fn a_rebuild_with_nothing_changed_writes_nothing() {
    let (_t, dir) = folder("tree-idem");
    let s = spec();
    rebuild(&dir, &s);
    let before = snapshot(&dir);
    let churn = rebuild(&dir, &s);
    assert!(!churn.changed(), "{churn:?}");
    assert_eq!(changed(&before, &snapshot(&dir)), Vec::<String>::new());
    // The dry run agrees.
    let mut e = lexical();
    assert!(!tree::rebuild(&dir, "MEMORY.md", &s, &mut e, false).unwrap().0.changed());
}

#[test]
fn a_new_memory_touches_only_its_path_and_an_edit_touches_nothing() {
    let (_t, dir) = folder("tree-add");
    let s = spec();
    rebuild(&dir, &s);
    let before = snapshot(&dir);
    write(&dir.join("beta-new.md"), &mem("beta-new", "the beta release checklist item new", "project", false, "Body."));
    let churn = rebuild(&dir, &s);
    assert_eq!(churn.added, vec!["beta-new".to_string()]);
    let after = snapshot(&dir);
    let mut diff = changed(&before, &after);
    diff.retain(|f| f != "beta-new.md");
    assert_eq!(diff, vec!["index/beta.md".to_string()], "only its hub; the root lists branches, not memories");
    // A body edit changes no line; a description edit changes only its path.
    write(&dir.join("alpha-render-2.md"), &mem("alpha-render-2", "the render shadow pass and render light budget fact 2", "project", false, "A rewritten body."));
    let churn = rebuild(&dir, &s);
    assert!(!churn.changed(), "{churn:?}");
    let before = snapshot(&dir);
    let path = path_to(&dir, "alpha-render-2");
    write(&dir.join("alpha-render-2.md"), &mem("alpha-render-2", "a rewritten description of the render pass", "project", false, "A rewritten body."));
    rebuild(&dir, &s);
    let mut diff = changed(&before, &snapshot(&dir));
    diff.retain(|f| f != "alpha-render-2.md");
    assert!(!diff.is_empty() && diff.iter().all(|f| path.contains(f)), "{diff:?} outside {path:?}");
    assert!(fs::read_to_string(dir.join(&path[1])).unwrap().contains(" - a rewritten description of the render pass"));
    // A removal touches only its path.
    let before = snapshot(&dir);
    let path = path_to(&dir, "alpha-render-3");
    fs::remove_file(dir.join("alpha-render-3.md")).unwrap();
    let churn = rebuild(&dir, &s);
    assert_eq!(churn.removed, vec!["alpha-render-3".to_string()]);
    let mut diff = changed(&before, &snapshot(&dir));
    diff.retain(|f| f != "alpha-render-3.md");
    assert!(diff.iter().all(|f| path.contains(f)), "{diff:?} outside {path:?}");
    assert!(tree::check(&dir, "MEMORY.md", &s).unwrap().problems.is_empty());
}

#[test]
fn a_split_keeps_every_untouched_hub_and_its_name() {
    let (_t, dir) = folder("tree-split");
    let s = spec();
    rebuild(&dir, &s);
    let before = snapshot(&dir);
    let parts: Vec<String> = before.keys().filter(|k| k.starts_with("index/alpha-")).cloned().collect();
    assert!(parts.len() >= 2, "{parts:?}");
    // Grow the render part past hub_max.
    let render_hub = path_to(&dir, "alpha-render-0")[1].clone();
    for i in 5..9 {
        let stem = format!("alpha-render-{i}");
        write(&dir.join(format!("{stem}.md")), &mem(&stem, &format!("the render shadow pass and render light budget fact {i}"), "project", false, "Body."));
    }
    let churn = rebuild(&dir, &s);
    assert!(churn.splits >= 1, "{churn:?}");
    let after = snapshot(&dir);
    for p in &parts {
        assert!(after.contains_key(p), "{p} was renamed or deleted");
        if *p != render_hub {
            assert_eq!(before[p], after[p], "{p} was rewritten");
        }
    }
    let nav = tree::check(&dir, "MEMORY.md", &s).unwrap();
    assert!(nav.problems.is_empty(), "{:?}", nav.problems);
    assert!(!rebuild(&dir, &s).changed());
}

#[test]
fn a_line_a_writer_adds_to_the_root_is_filed_with_its_text() {
    let (_t, dir) = folder("tree-writer");
    let s = spec();
    rebuild(&dir, &s);
    // Claude Code's memory feature: a new file and a line appended to the index.
    write(&dir.join("beta-writer.md"), &mem("beta-writer", "a beta note from the writer", "project", false, "Body."));
    let mut root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    root.push_str("- [Beta from the writer](beta-writer.md) - the hook the writer chose\n");
    fs::write(dir.join("MEMORY.md"), root).unwrap();
    let churn = rebuild(&dir, &s);
    assert_eq!(churn.added, vec!["beta-writer".to_string()]);
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(!root.contains("beta-writer.md"), "{root}");
    let beta = fs::read_to_string(dir.join("index").join("beta.md")).unwrap();
    // The writer's title, and the hook from the file's description.
    assert!(beta.contains("- [Beta from the writer](../beta-writer.md) - a beta note from the writer\n"), "{beta}");
    // A memory with no line anywhere gets one from its frontmatter, cut at a space.
    let long = "a beta memory with a very long description ".repeat(6);
    write(&dir.join("beta-bare.md"), &mem("beta-bare", long.trim(), "project", false, "Body."));
    rebuild(&dir, &s);
    let beta = fs::read_to_string(dir.join("index").join("beta.md")).unwrap();
    let line = beta.lines().find(|l| l.contains("beta-bare.md")).unwrap();
    assert!(line.starts_with("- [beta-bare](../beta-bare.md) - a beta memory") && line.chars().count() <= s.line_max + 3, "{line}");
    assert!(tree::check(&dir, "MEMORY.md", &s).unwrap().problems.is_empty());
}

#[test]
fn a_branch_flag_moves_a_memory_and_a_pin_shows_a_short_body() {
    let (_t, dir) = folder("tree-flags");
    let s = spec();
    rebuild(&dir, &s);
    let text = mem("beta-0", "the beta release checklist item 0", "project", true, "Short body.").replace("pinned: true\n", "pinned: true\nbranch: notes\n");
    write(&dir.join("beta-0.md"), &text);
    let churn = rebuild(&dir, &s);
    assert_eq!(churn.moved, vec!["beta-0".to_string()]);
    assert!(fs::read_to_string(dir.join("index").join("notes.md")).unwrap().contains("../beta-0.md"));
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(root.contains("](beta-0.md)") && root.contains("\n  Short body.\n"), "{root}");
    assert!(tree::check(&dir, "MEMORY.md", &s).unwrap().problems.is_empty());
}

#[test]
fn the_check_finds_orphans_unreachable_and_duplicate_memories() {
    let (_t, dir) = folder("tree-check");
    let s = spec();
    rebuild(&dir, &s);
    // A memory nobody lists, a hub nobody links, a memory listed twice.
    write(&dir.join("stray.md"), &mem("stray", "unlisted", "project", false, "Body."));
    write(&dir.join("index").join("lost.md"), &format!("# Lost\n{}\n", tree::MARKER));
    let mut beta = fs::read_to_string(dir.join("index").join("beta.md")).unwrap();
    beta.push_str("- [again](../alpha-cache-1.md) - listed twice\n");
    fs::write(dir.join("index").join("beta.md"), beta).unwrap();
    let p = tree::check(&dir, "MEMORY.md", &s).unwrap().problems;
    assert!(p.iter().any(|x| x.starts_with("stray.md: not reachable")), "{p:?}");
    assert!(p.iter().any(|x| x.starts_with("index/lost.md: a generated hub")), "{p:?}");
    assert!(p.iter().any(|x| x.starts_with("alpha-cache-1.md: listed by 2 hubs")), "{p:?}");
    // A rebuild repairs all three.
    rebuild(&dir, &s);
    assert!(tree::check(&dir, "MEMORY.md", &s).unwrap().problems.is_empty());
}

#[test]
fn the_sync_reads_the_tree_and_a_built_tree_drifts_nothing() {
    let (t, dir) = folder("tree-sync");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    let mut store = MemoryStore::open(&settings.store).unwrap();
    let mut w = store.writer().unwrap();
    import::import(&mut w, &settings.exports[0], &dir, "test").unwrap();
    w.commit().unwrap();
    let targets = sync::targets(&settings, &[("memory".into(), dir.clone())]);
    assert!(targets[0].tree.is_some());
    assert_eq!(sync::drift(&store, &targets).unwrap(), Vec::<String>::new());
    // Built: the root lists branches, yet every memory stays listed with its title.
    rebuild(&dir, settings.tree.as_ref().unwrap());
    assert_eq!(sync::drift(&store, &targets).unwrap(), Vec::<String>::new());
    // A memory a writer adds is new, and placed.
    write(&dir.join("beta-late.md"), &mem("beta-late", "a late beta note", "project", false, "Body."));
    rebuild(&dir, settings.tree.as_ref().unwrap());
    let r = sync::sync(&mut store, &targets[0]).unwrap();
    assert_eq!((r.new, r.changed, r.removed, r.placed), (1, 0, 0, 0), "{r:?}");
    assert_eq!(store.exports_of("beta-late").unwrap(), vec!["memory".to_string()]);
    assert_eq!(sync::drift(&store, &targets).unwrap(), Vec::<String>::new());
}

#[test]
fn a_config_pin_pins_and_a_dropped_flag_is_drift() {
    let (t, dir) = folder("tree-config-pin");
    let mut s = spec();
    s.pins = vec!["beta-2".into(), "beta-1".into()];
    rebuild(&dir, &s);
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(root.contains("](beta-2.md)") && root.contains("](beta-1.md)"), "{root}");
    assert!(tree::check(&dir, "MEMORY.md", &s).unwrap().problems.is_empty());
    // beta-1 carries the flag too; beta-2 only the config: the drift names beta-2.
    assert_eq!(tree::pin_drift(&dir, &s), vec!["pin beta-2: in memory.tree.pins, but beta-2.md has no `pinned: true`".to_string()]);
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(s);
    let store = MemoryStore::open(&settings.store).unwrap();
    let targets = sync::targets(&settings, &[("memory".into(), dir.clone())]);
    assert!(sync::drift(&store, &targets).unwrap().iter().any(|l| l.starts_with("memory pin beta-2:")));
}

#[test]
fn words_and_meaning_together_place_a_memory_no_word_names() {
    // "eviction-warmup" names no branch word; its meaning is the cache memories'.
    let (_t, dir) = folder("tree-blend");
    let s = spec();
    rebuild(&dir, &s);
    let alpha_parts: Vec<String> = fs::read_dir(dir.join("index")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|f| f.starts_with("alpha")).collect();
    let home = path_to(&dir, "eviction-warmup");
    assert!(home.iter().any(|f| alpha_parts.iter().any(|a| f.ends_with(a.as_str()))), "{home:?}");
}

#[test]
fn tree_settings_parse_from_the_config() {
    let tmp = Temp::new("tree-config");
    let cfg = tmp.path().join("atlas.json");
    write(
        &cfg,
        r#"{"vaults": [], "memory": {"exports": [{"name": "memory", "shape": "memory", "path": "memory"}],
            "tree": {"hub_max": 30, "branches": [{"name": "game-art", "title": "Game art", "hook": "models", "words": ["mesh*"]}]}}}"#,
    );
    let c = atlas::config::Config::load(&cfg).unwrap();
    let s = Settings::from_config(Some(&c), &tmp.path().join("db.sqlite")).unwrap();
    let t = s.tree.unwrap();
    assert_eq!((t.export.as_str(), t.hub_max, t.hub_dir.as_str(), t.branches.len()), ("memory", 30, "index", 1));
    write(&cfg, r#"{"vaults": [], "memory": {"exports": [{"name": "memory", "shape": "memory", "path": "memory"}], "tree": {"branches": [{"name": "Bad Name"}]}}}"#);
    assert!(atlas::config::Config::load(&cfg).is_err());
}

#[test]
fn switching_to_the_slug_format_keeps_titles_and_counts_removals() {
    let (t, dir) = folder("tree-slug-switch");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    let mut s = spec();
    s.format = tree::LineFormat::Slug;
    settings.tree = Some(s.clone());
    let mut store = MemoryStore::open(&settings.store).unwrap();
    let mut w = store.writer().unwrap();
    import::import(&mut w, &settings.exports[0], &dir, "test").unwrap();
    w.commit().unwrap();
    rebuild(&dir, &s);
    let targets = sync::targets(&settings, &[("memory".into(), dir.clone())]);
    let r = sync::sync(&mut store, &targets[0]).unwrap();
    assert_eq!((r.new, r.changed, r.removed), (0, 0, 0), "{r:?}");
    assert_eq!(store.head("beta-2").unwrap().unwrap().title, "- [beta 2 title](beta-2.md) - the beta release checklist item 2");
    fs::remove_file(dir.join("beta-3.md")).unwrap();
    assert_eq!(rebuild(&dir, &s).removed, vec!["beta-3".to_string()]);
}

#[test]
fn the_slug_format_navigates_rebuilds_stably_and_syncs() {
    let (t, dir) = folder("tree-slug");
    let mut s = spec();
    s.format = tree::LineFormat::Slug;
    assert_eq!(TreeSpec::new("memory").format, tree::LineFormat::Slug, "slug is the default");
    rebuild(&dir, &s);
    // Twice from the first build over the flat index: the second writes nothing.
    let first = snapshot(&dir);
    let again = rebuild(&dir, &s);
    assert!(!again.changed(), "{again:?}");
    assert_eq!(changed(&first, &snapshot(&dir)), Vec::<String>::new());
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap();
    assert!(root.contains("- alpha: alpha branch - everything alpha\n"), "{root}");
    assert!(root.contains("- beta-1: the beta release checklist item 1\n"), "{root}");
    let beta = fs::read_to_string(dir.join("index").join("beta.md")).unwrap();
    assert!(beta.contains("- beta-2: the beta release checklist item 2\n"), "{beta}");
    let nav = tree::check(&dir, "MEMORY.md", &s).unwrap();
    assert!(nav.problems.is_empty(), "{:?}", nav.problems);
    assert!(nav.depth.values().all(|&d| d <= 3));
    let before = snapshot(&dir);
    assert!(!rebuild(&dir, &s).changed());
    assert_eq!(changed(&before, &snapshot(&dir)), Vec::<String>::new());
    // A new memory: only its hub.
    write(&dir.join("beta-new.md"), &mem("beta-new", "the beta release checklist item new", "project", false, "Body."));
    rebuild(&dir, &s);
    let mut diff = changed(&before, &snapshot(&dir));
    diff.retain(|f| f != "beta-new.md");
    assert_eq!(diff, vec!["index/beta.md".to_string()]);
    // The sync reads the slug lines: one sync settles the titles, then no drift.
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(s);
    let mut store = MemoryStore::open(&settings.store).unwrap();
    let targets = sync::targets(&settings, &[("memory".into(), dir.clone())]);
    sync::sync(&mut store, &targets[0]).unwrap();
    assert_eq!(sync::drift(&store, &targets).unwrap(), Vec::<String>::new());
    assert_eq!(store.exports_of("beta-new").unwrap(), vec!["memory".to_string()]);
}

/// Counts the texts the tree's encoder is asked for, across Syncer checks.
fn counting() -> (std::sync::Arc<std::sync::atomic::AtomicUsize>, Box<tree::Embed<'static>>) {
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = n.clone();
    (n, Box::new(move |t: &[String]| {
        c.fetch_add(t.len(), std::sync::atomic::Ordering::SeqCst);
        tree::lexical_vectors(t)
    }))
}

/// tree_vectors_persist_across_rebuilds: placing a leaf by meaning used to
/// embed every memory on every rebuild.
#[test]
fn tree_vectors_persist_across_rebuilds() {
    let (t, dir) = folder("tree-vecs");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    let mut syncer = sync::Syncer::new(settings.clone(), &[("memory".into(), dir.clone())]).unwrap();
    let (n, e) = counting();
    syncer.set_embedder(e);
    syncer.check("memory", None).unwrap();
    assert!(n.load(std::sync::atomic::Ordering::SeqCst) > 0, "the first build embeds");
    // A new memory no word places: placed by meaning, so embedded.
    write(&dir.join("wander-new.md"), &mem("wander-new", "the cache eviction bound and cache warmup rule new", "feedback", false, "Body."));
    n.store(0, std::sync::atomic::Ordering::SeqCst);
    syncer.check("memory", None).unwrap();
    assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1, "only the new leaf is embedded");
    // A fresh process (a new Syncer) finds the vectors in the store.
    drop(syncer);
    let mut again = sync::Syncer::new(settings, &[("memory".into(), dir)]).unwrap();
    let (n2, e2) = counting();
    again.set_embedder(e2);
    again.check("memory", None).unwrap();
    assert_eq!(n2.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing new: nothing embedded");
}

/// a_lexical_fallback_is_not_cached_under_the_model_key: when the configured
/// model does not load the tree embeds lexically, and those vectors are not
/// stored under the real model's key, where they would outlive the failure.
#[test]
fn a_lexical_fallback_is_not_cached_under_the_model_key() {
    let (t, dir) = folder("tree-lexical-cache");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    settings.model = t.path().join("no-such-model.bin");
    let mut syncer = sync::Syncer::new(settings.clone(), &[("memory".into(), dir)]).unwrap();
    syncer.check("memory", None).unwrap();
    let store = atlas::memory::MemoryStore::open(&settings.store).unwrap();
    let rows: i64 = store.conn().query_row("SELECT count(*) FROM tree_vec", [], |r| r.get(0)).unwrap_or(0);
    assert_eq!(rows, 0, "lexical vectors were cached");
}

/// warming_loads_the_encoder_only_for_a_tree: the re-index thread's warm-up
/// loads the tree's encoder when a target has a tree, and only then.
#[test]
fn warming_loads_the_encoder_only_for_a_tree() {
    let (t, dir) = folder("tree-warm");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.snapshot_secs = 0;
    settings.model = t.path().join("no-such-model.bin");
    let mut flat = sync::Syncer::new(settings.clone(), &[("memory".into(), dir.clone())]).unwrap();
    flat.warm();
    assert!(!flat.warmed(), "no tree: nothing to load");
    settings.tree = Some(spec());
    let mut treed = sync::Syncer::new(settings, &[("memory".into(), dir)]).unwrap();
    assert!(!treed.warmed());
    treed.warm();
    assert!(treed.warmed(), "a tree target loads its encoder at warm-up");
    assert!(treed.lexical(), "a missing model leaves the lexical fallback marked");
}

/// A model that loads: lexical vectors plus one dimension, a space of its own.
fn model_loads(_: &Path, _: usize) -> (Box<tree::Embed<'static>>, bool) {
    (Box::new(|t: &[String]| tree::lexical_vectors(t).into_iter().map(|mut v| { v.push(0.5); v }).collect()), true)
}

/// The same model file failing to load this time: the lexical fallback.
fn model_fails(_: &Path, _: usize) -> (Box<tree::Embed<'static>>, bool) {
    (Box::new(|t: &[String]| tree::lexical_vectors(t)), false)
}

/// a_failed_model_load_serves_no_cached_model_vectors: the model file is
/// unchanged (same cache key) but does not load this time; the tree used to
/// take cached model vectors for hits beside lexical ones for misses, two
/// spaces of different dimension in one tree. The tree is given the
/// fallback's vectors alone, whether the load fails during the rebuild or at
/// warm-up.
#[test]
fn a_failed_model_load_serves_no_cached_model_vectors() {
    let (t, dir) = folder("tree-lexical-hits");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    settings.model = t.path().join("model.atm");
    let lex = tree::lexical_vectors(&["x".to_string()])[0].len();
    let sources = [("memory".to_string(), dir.clone())];
    let mut seeded = sync::Syncer::new(settings.clone(), &sources).unwrap();
    seeded.set_loader(model_loads);
    seeded.check("memory", None).unwrap();
    assert_eq!(seeded.tree_dims(), vec![lex + 1], "the model's space");
    drop(seeded);
    // A new memory placed by meaning, near cached ones: a miss beside hits.
    write(&dir.join("wander-new.md"), &mem("wander-new", "the cache eviction bound and cache warmup rule new", "feedback", false, "Body."));
    let mut failed = sync::Syncer::new(settings.clone(), &sources).unwrap();
    failed.set_loader(model_fails);
    failed.check("memory", None).unwrap();
    assert!(failed.lexical());
    assert_eq!(failed.tree_dims(), vec![lex], "the load failed during the rebuild: one tree, one space");
    // Loaded at warm-up, the fallback is known before the rebuild.
    write(&dir.join("wander-two.md"), &mem("wander-two", "the cache eviction bound and cache warmup rule two", "feedback", false, "Body."));
    let mut warmed = sync::Syncer::new(settings, &sources).unwrap();
    warmed.set_loader(model_fails);
    warmed.warm();
    warmed.check("memory", None).unwrap();
    assert_eq!(warmed.tree_dims(), vec![lex], "the load failed at warm-up: one tree, one space");
}

/// a_settled_tree_is_not_rebuilt_by_a_fresh_process: the first check in a
/// process (the server's main thread on its first read) rebuilt the tree
/// whatever the files (every memory read, the plan made, and the encoder
/// loaded for any new leaf). Files an earlier rebuild found settled are not
/// rebuilt; other files are.
#[test]
fn a_settled_tree_is_not_rebuilt_by_a_fresh_process() {
    let (t, dir) = folder("tree-settled");
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    settings.model = t.path().join("model.atm");
    let sources = [("memory".to_string(), dir)];
    let mut first = sync::Syncer::new(settings.clone(), &sources).unwrap();
    first.set_loader(model_loads);
    // The first build writes the tree; the second finds it settled.
    first.check("memory", Some("fp1".into())).unwrap();
    first.check("memory", Some("fp1".into())).unwrap();
    drop(first);
    let mut fresh = sync::Syncer::new(settings, &sources).unwrap();
    fresh.set_loader(model_loads);
    fresh.check("memory", Some("fp1".into())).unwrap();
    assert!(!fresh.take_rewritten("memory"), "settled files: rebuilt");
    assert!(!fresh.warmed(), "settled files: the encoder was loaded");
    // Other files (a new memory, so a rebuild has something to write).
    write(&sources[0].1.join("settled-new.md"), &mem("settled-new", "a memory added after the tree settled", "feedback", false, "Body."));
    fresh.check("memory", Some("fp2".into())).unwrap();
    assert!(fresh.take_rewritten("memory"), "other files: not rebuilt");
}

/// The settled tree at fingerprint fp1, then a fresh process's check after
/// `damage` is done to the hub folder: whether that check rebuilt the tree,
/// and the hub folder's files after it.
fn settled_then(tag: &str, damage: impl Fn(&Path)) -> (bool, Vec<(String, String)>, Vec<String>, String) {
    let (t, dir) = folder(tag);
    let mut settings = Settings::from_config(None, &t.path().join("state").join("index.sqlite")).unwrap();
    settings.exports = vec![ExportSpec { name: "memory".into(), shape: Shape::MemoryDir, path: "memory".into(), index: "MEMORY.md".into(), handoffs: false, index_cap: None, index_topics: None }];
    settings.tree = Some(spec());
    settings.snapshot_secs = 0;
    settings.model = t.path().join("model.atm");
    let sources = [("memory".to_string(), dir.clone())];
    let mut first = sync::Syncer::new(settings.clone(), &sources).unwrap();
    first.set_loader(model_loads);
    first.check("memory", Some("fp1".into())).unwrap();
    first.check("memory", Some("fp1".into())).unwrap();
    drop(first);
    damage(&dir.join("index"));
    let mut fresh = sync::Syncer::new(settings, &sources).unwrap();
    fresh.set_loader(model_loads);
    fresh.check("memory", Some("fp1".into())).unwrap();
    let rebuilt = fresh.take_rewritten("memory");
    let mut hubs: Vec<(String, String)> = fs::read_dir(dir.join("index")).unwrap().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), fs::read_to_string(e.path()).unwrap_or_default())).collect();
    hubs.sort();
    // Links in the root index to hubs that are not on disk.
    let root = fs::read_to_string(dir.join("MEMORY.md")).unwrap_or_default();
    let dangling: Vec<String> = root
        .split("index/")
        .skip(1)
        .map(|s| s.chars().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.')).collect::<String>())
        .filter(|n| n.ends_with(".md") && !dir.join("index").join(n).exists())
        .collect();
    (rebuilt, hubs, dangling, root)
}

fn first_hub(hubs: &Path) -> PathBuf {
    let mut v: Vec<PathBuf> = fs::read_dir(hubs).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    v.sort();
    v.remove(0)
}

/// The targets of a text's `[title](target)` links.
fn link_targets(s: &str) -> Vec<String> {
    s.split("](").skip(1).filter_map(|r| r.split_once(')').map(|(t, _)| t.to_string())).collect()
}

/// Hub links that name no hub file: the root's `index/x.md` and a hub's
/// sibling `x.md` (a hub's `../x.md` is a memory, not a hub).
fn broken_hub_links(hubs: &[(String, String)], root: &str) -> Vec<String> {
    let has = |n: &str| hubs.iter().any(|(h, _)| h == n);
    let mut v: Vec<String> = link_targets(root).into_iter().filter_map(|t| t.strip_prefix("index/").map(str::to_string)).filter(|n| !has(n)).collect();
    for (h, s) in hubs.iter().filter(|(h, _)| h.ends_with(".md")) {
        v.extend(link_targets(s).into_iter().filter(|t| !t.starts_with("../") && t.ends_with(".md") && !has(t)).map(|t| format!("{h} -> {t}")));
    }
    v
}

/// a_deleted_hub_is_repaired_at_the_same_fingerprint: hubs are the tree's
/// output and sit outside the source fingerprint; the settled mark covers them.
/// The rebuild re-derives the hubs from the memories, so the deleted hub's
/// name need not come back (its group may be named afresh); what must hold
/// is that no hub link is left broken and every memory it held is linked.
#[test]
fn a_deleted_hub_is_repaired_at_the_same_fingerprint() {
    let (_, hubs0, _, root0) = settled_then("tree-hub-ref", |_| {});
    assert!(broken_hub_links(&hubs0, &root0).is_empty(), "the reference tree has broken links");
    assert!(link_targets(&root0).iter().any(|t| t.starts_with("index/")), "the reference root links no hub");
    // The deleted hub: its name and the memories it linked, read before the delete.
    let gone = std::cell::RefCell::new((String::new(), Vec::<String>::new()));
    let (rebuilt, hubs, dangling, root) = settled_then("tree-hub-del", |h| {
        let p = first_hub(h);
        let leaves = link_targets(&fs::read_to_string(&p).unwrap()).into_iter().filter(|t| t.starts_with("../")).collect();
        fs::remove_file(&p).unwrap();
        *gone.borrow_mut() = (p.file_name().unwrap().to_string_lossy().into_owned(), leaves);
    });
    let (name, leaves) = gone.into_inner();
    // The test deletes a hub that some other file links, or it proves nothing.
    assert!(hubs0.iter().any(|(_, s)| link_targets(s).contains(&name)) || link_targets(&root0).contains(&format!("index/{name}")), "nothing linked the deleted hub {name}");
    assert!(!leaves.is_empty(), "the deleted hub {name} linked no memory");
    let broken = broken_hub_links(&hubs, &root);
    assert!(broken.is_empty(), "a deleted hub ({name}): links to missing hubs after the check: {broken:?}");
    let linked: Vec<String> = hubs.iter().flat_map(|(_, s)| link_targets(s)).collect();
    let lost: Vec<&String> = leaves.iter().filter(|l| !linked.contains(l)).collect();
    assert!(lost.is_empty(), "a deleted hub ({name}): memories no hub links after the check: {lost:?}");
    assert!(dangling.is_empty(), "a deleted hub: the root still links {dangling:?}");
    assert!(rebuilt, "a deleted hub: the tree was served broken");
}

/// an_edited_hub_is_repaired_at_the_same_fingerprint
#[test]
fn an_edited_hub_is_repaired_at_the_same_fingerprint() {
    let (_, intact, _, _) = settled_then("tree-hub-ref2", |_| {});
    let (rebuilt, hubs, _, _) = settled_then("tree-hub-edit", |h| {
        let p = first_hub(h);
        let mut s = fs::read_to_string(&p).unwrap();
        s.push_str("\nhand-edited line\n");
        fs::write(&p, s).unwrap();
    });
    assert!(rebuilt, "an edited hub: the tree was served as edited");
    assert_eq!(hubs, intact, "an edited hub: not restored");
}

/// a_hub_rewritten_by_an_older_build_is_repaired_at_the_same_fingerprint: an
/// older build's hubs (other text, one fewer file) at the same fingerprint.
#[test]
fn a_hub_rewritten_by_an_older_build_is_repaired_at_the_same_fingerprint() {
    let (_, _, dangling0, root0) = settled_then("tree-hub-ref3", |_| {});
    assert!(dangling0.is_empty() && root0.contains("](index/"), "the reference root links no hub");
    let (rebuilt, _, dangling, _) = settled_then("tree-hub-old", |h| {
        let p = first_hub(h);
        fs::write(&p, "# older build\n\nan older layout of this hub\n").unwrap();
        let mut v: Vec<PathBuf> = fs::read_dir(h).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
        v.sort();
        if let Some(last) = v.last().filter(|l| **l != p) {
            fs::remove_file(last).unwrap();
        }
    });
    assert!(rebuilt, "an older build's hubs: served as they were");
    assert!(dangling.is_empty(), "an older build's hubs: the root still links {dangling:?}");
}

/// Each hub file in `index/` mapped to the memory stems it links.
fn hub_members(dir: &Path) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for e in fs::read_dir(dir.join("index")).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        let stems = link_targets(&fs::read_to_string(e.path()).unwrap()).into_iter().filter_map(|t| t.strip_prefix("../").and_then(|s| s.strip_suffix(".md")).map(str::to_string)).collect();
        out.insert(name, stems);
    }
    out
}

/// A hub keeps its file name across a rebuild that follows another hub's
/// deletion: a name never moves to a group that is mostly other memories,
/// and links from outside to a surviving hub still resolve.
#[test]
fn a_surviving_hub_keeps_its_name_when_a_sibling_is_deleted() {
    let (_t, dir) = folder("tree-hub-names");
    let s = spec();
    rebuild(&dir, &s);
    let before = hub_members(&dir);
    let subs: Vec<&String> = before.keys().filter(|k| k.starts_with("alpha-")).collect();
    assert!(subs.len() >= 2, "{before:?}");
    let gone = subs[0].clone();
    fs::remove_file(dir.join("index").join(&gone)).unwrap();
    rebuild(&dir, &s);
    let after = hub_members(&dir);
    for (name, old) in &before {
        // A branch hub lists parts, not memories: nothing to compare.
        if *name == gone || old.is_empty() {
            continue;
        }
        let new = after.get(name).unwrap_or_else(|| panic!("surviving hub {name} vanished: {after:?}"));
        let kept = old.iter().filter(|m| new.contains(m)).count();
        assert!(kept * 2 > old.len(), "{name} moved to another group: was {old:?}, now {new:?}");
        // Not only a majority: the surviving hub keeps exactly the members
        // it had (the deleted sibling's were other memories, and nothing
        // was added), so a name that moved would show as lost members.
        assert!(old.iter().all(|m| new.contains(m)), "{name} lost members: was {old:?}, now {new:?}");
    }
    let nav = tree::check(&dir, "MEMORY.md", &s).unwrap();
    assert!(nav.problems.is_empty(), "{:?}", nav.problems);
    assert!(!rebuild(&dir, &s).changed());
}

/// A part that must split and kept none of its old memories gives its old
/// name to no group: every group is named anew and the old name is retired.
#[test]
fn a_split_part_with_none_of_its_old_memories_retires_its_name() {
    let (_t, dir) = folder("tree-hub-retire");
    let s = spec();
    rebuild(&dir, &s);
    let old_parts: Vec<String> = hub_members(&dir).into_keys().filter(|k| k.starts_with("alpha-")).collect();
    assert!(old_parts.len() >= 2, "{old_parts:?}");
    // Every alpha memory goes; more than hub_max new ones arrive, and with
    // no part left holding anything they all land in the first part.
    for i in 0..5 {
        fs::remove_file(dir.join(format!("alpha-cache-{i}.md"))).unwrap();
        fs::remove_file(dir.join(format!("alpha-render-{i}.md"))).unwrap();
    }
    // The cache part also holds the memory placed there by meaning.
    fs::remove_file(dir.join("eviction-warmup.md")).unwrap();
    for i in 0..9 {
        let stem = format!("alpha-fresh-{i}");
        write(&dir.join(format!("{stem}.md")), &mem(&stem, &format!("the fresh {} note number {i}", if i % 2 == 0 { "tunnel lamp" } else { "harbour ferry" }), "project", false, "Body."));
    }
    let churn = rebuild(&dir, &s);
    assert!(churn.splits >= 1, "{churn:?}");
    let after = hub_members(&dir);
    let reused: Vec<&String> = old_parts.iter().filter(|p| after.contains_key(*p)).collect();
    assert!(reused.is_empty(), "old part names given to groups with none of their memories: {reused:?}");
    let nav = tree::check(&dir, "MEMORY.md", &s).unwrap();
    assert!(nav.problems.is_empty(), "{:?}", nav.problems);
    assert!(!rebuild(&dir, &s).changed());
}
