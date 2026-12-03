//! Fix round 3 of the outcome writer (#461): a held write is never lost and
//! never doubled, whatever interleaves with a drain or crashes in one.

use atlas::judge_outcome::{gates_of, hold, lock_and_drain};

fn log_in(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("atlas-outcome-fix3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("log.jsonl")
}

fn lines(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
}

/// S1: holds made while drains run all land, each once.
#[test]
fn holds_racing_drains_are_never_lost() {
    let log = log_in("race");
    std::fs::write(&log, "").unwrap();
    let n = 4usize;
    let per = 150usize;
    let holders: Vec<_> = (0..n)
        .map(|t| {
            let log = log.clone();
            std::thread::spawn(move || {
                for i in 0..per {
                    hold(&log, &format!("A\trow-{t}-{i}")).unwrap();
                }
            })
        })
        .collect();
    let drainer = {
        let log = log.clone();
        std::thread::spawn(move || {
            for _ in 0..400 {
                if let Ok(g) = lock_and_drain(&log) {
                    drop(g);
                }
                std::thread::yield_now();
            }
        })
    };
    for h in holders {
        h.join().unwrap();
    }
    drainer.join().unwrap();
    drop(lock_and_drain(&log).unwrap());
    let got = lines(&log);
    for t in 0..n {
        for i in 0..per {
            let want = format!("row-{t}-{i}");
            assert_eq!(got.iter().filter(|l| **l == want).count(), 1, "{want} lands exactly once");
        }
    }
    assert_eq!(got.len(), n * per);
}

/// S2: a drain that died after landing some lines leaves its taken file; a
/// later drain lands the rest and doubles nothing.
#[test]
fn a_crashed_drain_is_recovered_without_duplicates() {
    let log = log_in("crash");
    std::fs::write(&log, "rowX\n").unwrap();
    let name = log.file_name().unwrap().to_string_lossy().into_owned();
    // What a drain of an older build left: rowX landed, rowY did not.
    std::fs::write(log.with_file_name(format!("{name}.pending4242")), "A\trowX\nA\trowY\n").unwrap();
    drop(lock_and_drain(&log).unwrap());
    assert_eq!(lines(&log), vec!["rowX", "rowY"]);
    drop(lock_and_drain(&log).unwrap());
    assert_eq!(lines(&log), vec!["rowX", "rowY"], "a second drain finds nothing to land");
    let left: Vec<_> = std::fs::read_dir(log.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".pending"))
        .collect();
    assert!(left.is_empty(), "nothing orphaned");
}

/// A drain that lands a line and is then run again (crash before removal)
/// lands it once.
#[test]
fn a_held_line_landed_twice_is_one_row() {
    let log = log_in("twice");
    std::fs::write(&log, "").unwrap();
    hold(&log, "A\trowZ").unwrap();
    let name = log.file_name().unwrap().to_string_lossy().into_owned();
    let copy = log.with_file_name(format!("{name}.pending7"));
    let held: Vec<_> = std::fs::read_dir(log.parent().unwrap())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".pending"))
        .collect();
    std::fs::copy(held[0].path(), &copy).unwrap();
    drop(lock_and_drain(&log).unwrap());
    assert_eq!(lines(&log), vec!["rowZ"]);
}

/// N2: "red log" after "gates" with no red-first before it is a red gate.
#[test]
fn gates_red_log_is_a_red_gate() {
    assert_eq!(gates_of("gates red log at Z:/x"), Some("fail"));
    assert_ne!(gates_of("gates pass; red-first shown, red log at Z:/x"), Some("fail"));
}
