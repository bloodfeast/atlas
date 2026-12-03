//! S3 of fix round 3 (#461): a skipped stop is retried a bounded number of
//! times whatever the cause (a held lock, a permanently refused rename).

use atlas::judge_outcome::next_skip_try;

#[test]
fn skipped_stops_are_capped() {
    let mut tries = 0u8;
    let mut n = 0;
    while let Some(t) = next_skip_try(tries) {
        tries = t;
        n += 1;
        assert!(n < 50, "a skipped stop is retried a bounded number of times");
    }
    assert!(n >= 1, "at least one retry");
}
