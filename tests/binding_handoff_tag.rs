//! RICHER-BINDING (journal:ATLAS-V03:0526): the Binding's handoff line names
//! the handoffs it replaces, in the room its title had, so a reader asked
//! about an older handoff's state finds the one that holds and the Binding
//! is no longer. All lanes and text here are invented.

use atlas::memory::{Draft, MemoryStore};

const LANE: &str = "WIDGET-CACHE";

fn handoff(store: &mut MemoryStore, n: u32, title: &str) {
    let d = Draft {
        title: title.into(),
        body: "State and steps.".into(),
        reason: "test".into(),
        author: "test".into(),
        client: "test".into(),
        time: Some(format!("2026-01-{n:02}T10:00:00.000Z")),
        ..Draft::default()
    };
    let mut w = store.writer().unwrap();
    w.create(&format!("handoff:{LANE}:{n:03}"), "handoff", "", LANE, &d, None).unwrap();
    w.commit().unwrap();
}

fn handoff_line(store: &MemoryStore) -> String {
    let b = atlas::binding::compile(store, &format!("Lane: {LANE}\n"), LANE).unwrap().unwrap();
    b.text.lines().find(|l| l.starts_with("handoff: ")).unwrap().to_string()
}

const LONG: &str =
    "Widget cache eviction: the LRU pass is pushed and green, the bench row is placed, gates and the PR are left for the next agent";

#[test]
fn the_newest_handoff_names_what_it_replaces_within_its_old_length() {
    let mut s = MemoryStore::in_memory().unwrap();
    handoff(&mut s, 1, "Widget cache: first pass");
    handoff(&mut s, 2, "Widget cache: second pass");
    handoff(&mut s, 3, LONG);
    let line = handoff_line(&s);
    assert!(line.starts_with(&format!("handoff: handoff:{LANE}:003@")), "{line}");
    assert!(line.ends_with(&format!(" [replaces handoff:{LANE}:002 and 1 earlier]")), "{line}");
    // As long as the line without the tag: the title gives up the room.
    let plain = format!("handoff: handoff:{LANE}:003@{}: {LONG}", &s.head(&format!("handoff:{LANE}:003")).unwrap().unwrap().sha[..12]);
    assert!(line.chars().count() <= plain.chars().count().min(160), "{} > {}", line.chars().count(), plain.chars().count());
}

#[test]
fn a_lone_handoff_or_a_short_title_keeps_the_plain_line() {
    let mut s = MemoryStore::in_memory().unwrap();
    handoff(&mut s, 1, LONG);
    assert!(!handoff_line(&s).contains("[replaces"));
    handoff(&mut s, 2, "Short");
    assert!(!handoff_line(&s).contains("[replaces"), "{}", handoff_line(&s));
}

/// `recall.richer_binding` off (journal:ATLAS-V03:0548) gives the Binding
/// as it was before the tag, byte for byte: the same block with the plain
/// handoff line, its pointer title as before.
#[test]
fn richer_binding_off_gives_the_plain_binding_byte_for_byte() {
    let mut s = MemoryStore::in_memory().unwrap();
    handoff(&mut s, 1, "Widget cache: first pass");
    handoff(&mut s, 2, "Widget cache: second pass");
    handoff(&mut s, 3, LONG);
    let brief = format!("Lane: {LANE}\n");
    let on = atlas::binding::compile(&s, &brief, LANE).unwrap().unwrap().text;
    let off = atlas::binding::compile_as(&s, &brief, LANE, false).unwrap().unwrap().text;
    let tagged = handoff_line(&s);
    assert!(tagged.contains("[replaces"), "{tagged}");
    // Today's line: the pointer title, under LINE_CHARS here, uncut.
    let h3 = s.head(&format!("handoff:{LANE}:003")).unwrap().unwrap();
    let plain = format!("handoff: handoff:{LANE}:003@{}: {}", &h3.sha[..12], atlas::hooks::pointer_title(&h3));
    assert!(plain.chars().count() <= atlas::binding::LINE_CHARS, "{plain}");
    assert_eq!(off, on.replace(&tagged, &plain));
    assert_eq!(atlas::binding::compile_as(&s, &brief, LANE, true).unwrap().unwrap().text, on);
}

/// A mid-length title never gives the tag its room down to a few
/// characters: the tagged line keeps at least
/// [`atlas::binding::TAG_TITLE_CHARS`] of the title, else the plain line.
#[test]
fn a_mid_length_title_is_never_cut_to_a_few_characters() {
    let mut s = MemoryStore::in_memory().unwrap();
    handoff(&mut s, 1, "Widget cache: first pass");
    for (n, len) in [(2u32, 50usize), (3, 60), (4, 75), (5, 90), (6, 110)] {
        let title: String = "Widget cache eviction pass with the bench row placed and gates green ".repeat(2).chars().take(len).collect();
        handoff(&mut s, n, title.trim_end());
        let line = handoff_line(&s);
        let Some((text, _)) = line.split_once(" [replaces") else { continue };
        let title_kept = text.split_once('@').and_then(|(_, t)| t.split_once(": ")).map(|(_, t)| t).unwrap_or("");
        assert!(title_kept.chars().count() >= atlas::binding::TAG_TITLE_CHARS, "title {len} cut to {title_kept:?}: {line}");
    }
}
