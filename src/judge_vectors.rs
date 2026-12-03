//! Input vectors of briefs, kept in memory for the enforced judge's gate.
//!
//! Scoring a brief the gate has not seen runs the encoder over it, about 1.5 s
//! per 512-token window on one core; a launch's brief is new every time, so
//! that cost fell inside the launch hook and overran its budget about every
//! other launch (the retry hit the score cache). The vector is a pure
//! function of the brief's text, so it is computed once, off the hook path
//! when a brief file is written (see `Hooks::prescore_brief`), and the gate
//! reads it here. A text this cache lacks is encoded by the gate as before.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The most vectors kept; the oldest go first.
const KEEP: usize = 64;

/// The most background encodes running at once (each runs its windows on
/// parallel threads); a brief past this is left for the gate to encode.
const MAX_INFLIGHT: usize = 2;

/// Vectors by the sha256 of the text they encode.
#[derive(Debug, Default)]
pub struct VectorCache {
    rows: Mutex<Rows>,
    /// The encodes running now and the texts whose last encode panicked.
    flight: Mutex<Flight>,
    /// Signalled when an encode ends ([`VectorCache::vector_within`] waits on it).
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Flight {
    /// Keys of the texts being encoded now, by the gate or a prescore: one
    /// limit ([`MAX_INFLIGHT`]) for every encode.
    running: HashSet<String>,
    /// Keys whose encode ended without a vector (a panic): a waiter on one
    /// gives up at once, and the next call for it encodes again.
    failed: HashSet<String>,
}

/// One running encode's place in [`Flight::running`]. Dropping it (also when
/// the encoding thread panics) frees the place, and marks the text failed
/// unless `ok` was set, so a panic never leaves the text running.
struct Slot {
    cache: Arc<VectorCache>,
    key: String,
    ok: bool,
}

impl Slot {
    /// The encode made its vector: dropping the slot is not a failure. A
    /// method, so a closure captures the whole slot and not its field.
    fn succeed(&mut self) {
        self.ok = true;
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        {
            let mut fl = self.cache.flight.lock().unwrap_or_else(|e| e.into_inner());
            fl.running.remove(&self.key);
            if !self.ok {
                // At the bound one failed key makes room, never the whole set:
                // waiters on the others still give up at once.
                if fl.failed.len() >= KEEP {
                    if let Some(old) = fl.failed.iter().next().cloned() {
                        fl.failed.remove(&old);
                    }
                }
                fl.failed.insert(self.key.clone());
            }
        }
        self.cache.changed.notify_all();
    }
}

#[derive(Debug, Default)]
struct Rows {
    by_key: HashMap<String, Arc<Vec<f32>>>,
    order: Vec<String>,
}

fn key(text: &str) -> String {
    crate::sha256::hex(text.as_bytes())
}

impl VectorCache {
    /// The vector kept for `text`.
    pub fn get(&self, text: &str) -> Option<Vec<f32>> {
        let rows = self.rows.lock().ok()?;
        rows.by_key.get(&key(text)).map(|v| v.as_ref().clone())
    }

    /// Whether a vector is kept for `text`.
    pub fn has(&self, text: &str) -> bool {
        self.rows.lock().is_ok_and(|r| r.by_key.contains_key(&key(text)))
    }

    /// Whether no encode is running.
    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        self.flight.lock().is_ok_and(|f| f.running.is_empty())
    }

    /// Claims the background encoding of `text`: `None` when it is kept, one
    /// is running for it, or [`MAX_INFLIGHT`] are running. The slot is
    /// released when dropped.
    fn claim(self: &Arc<Self>, text: &str) -> Option<Slot> {
        if self.has(text) {
            return None;
        }
        let mut fl = self.flight.lock().ok()?;
        let k = key(text);
        if fl.running.len() >= MAX_INFLIGHT || !fl.running.insert(k.clone()) {
            return None;
        }
        fl.failed.remove(&k);
        Some(Slot { cache: self.clone(), key: k, ok: false })
    }

    /// The vector kept for `text`, else the one `encode` makes on a thread of
    /// its own, waited for at most `within`. `None` when it is not ready then
    /// (or the encode panicked): the encoding goes on and is kept, so a retry
    /// finds it. This is what keeps the gate from holding the hook worker past
    /// its budget (#473: every other hook queued behind a slow gate). One
    /// encode runs per text, and at most [`MAX_INFLIGHT`] at all: past that
    /// the call waits for a place within its budget.
    pub fn vector_within(
        self: &Arc<Self>,
        text: &str,
        within: Duration,
        encode: impl FnOnce() -> Vec<f32> + Send + 'static,
    ) -> Option<Vec<f32>> {
        if let Some(v) = self.get(text) {
            return Some(v);
        }
        let deadline = Instant::now() + within;
        let k = key(text);
        let mut encode = Some(encode);
        let mut fl = self.flight.lock().ok()?;
        // A call is a retry: an earlier failure does not count against it.
        fl.failed.remove(&k);
        loop {
            if let Some(v) = self.get(text) {
                return Some(v);
            }
            if fl.failed.contains(&k) {
                return None;
            }
            if !fl.running.contains(&k) && fl.running.len() < MAX_INFLIGHT {
                if let Some(run) = encode.take() {
                    fl.running.insert(k.clone());
                    drop(fl);
                    let c = self.clone();
                    let t = text.to_string();
                    let mut slot = Slot { cache: self.clone(), key: k.clone(), ok: false };
                    // A failed spawn drops the closure, and with it the slot.
                    let _ = std::thread::Builder::new().name("atlas-gate-encode".into()).spawn(move || {
                        let v = run();
                        c.put(&t, v);
                        slot.succeed();
                    });
                    fl = self.flight.lock().ok()?;
                    continue;
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return self.get(text);
            }
            fl = self.changed.wait_timeout(fl, left).ok()?.0;
        }
    }

    /// Keeps `v` for `text`, dropping the oldest past [`KEEP`].
    pub fn put(&self, text: &str, v: Vec<f32>) {
        let Ok(mut rows) = self.rows.lock() else { return };
        let k = key(text);
        if rows.by_key.insert(k.clone(), Arc::new(v)).is_none() {
            rows.order.push(k);
        }
        while rows.order.len() > KEEP {
            let old = rows.order.remove(0);
            rows.by_key.remove(&old);
        }
    }
}

/// The text the gate would score for the brief file at `path`: the file and
/// the briefs it builds on, as `read_brief_for` reads them. `None` when the
/// file is not a brief the gate reads.
pub fn gate_text(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.to_ascii_uppercase();
    if !name.starts_with("BRIEF") || !name.ends_with(".MD") {
        return None;
    }
    let kind = if name.starts_with("BRIEF_REVIEW") { "reviewer" } else { "builder" };
    let prompt = format!("Your brief is {}.", path.to_str()?.replace('\\', "/"));
    crate::taskjudge::read_brief_for(&prompt, kind).ok().flatten().map(|b| b.text)
}

/// Encodes the brief file at `path` into `cache` on a background thread,
/// unless it is kept already. Nothing waits on it: a launch that arrives
/// first encodes its own copy.
pub fn prescore(cache: &Arc<VectorCache>, model: &Arc<crate::embed::Model>, path: &Path) -> Option<std::thread::JoinHandle<()>> {
    // Claimed before the thread starts, so a burst of writes starts at most
    // MAX_INFLIGHT threads and never two for one text.
    let text = gate_text(path)?;
    let mut slot = cache.claim(&text)?;
    let (cache, model) = (cache.clone(), model.clone());
    // A failed spawn drops the closure, and with it the slot.
    std::thread::Builder::new()
        .name("atlas-prescore".into())
        .spawn(move || {
            let v = crate::taskjudge::input_vector(&model, &text, &mut Default::default());
            cache.put(&text, v);
            slot.succeed();
        })
        .ok()
}

/// The vector of `text` with the windows encoded one after another on this
/// thread, and how many there were: the reference the parallel encoding must
/// equal to the bit.
#[cfg(test)]
pub(crate) fn sequential_vector(m: &crate::embed::Model, text: &str) -> (Vec<f32>, usize) {
    let pieces = m.tok.encode_all(&crate::taskjudge::strip_judge(text));
    let window = crate::taskjudge::WINDOW.min(m.max_seq.saturating_sub(2)).max(1);
    let chunks: Vec<&[u32]> = pieces.chunks(window).take(crate::taskjudge::MAX_WINDOWS).collect();
    let mut sum = vec![0f32; m.dim];
    let mut s = Default::default();
    for c in &chunks {
        let mut ids = vec![m.tok.cls];
        ids.extend_from_slice(c);
        ids.push(m.tok.sep);
        let mut one = vec![0f32; m.dim];
        m.bert.encode(m.isa, &ids, &mut s, &mut one);
        sum.iter_mut().zip(&one).for_each(|(a, b)| *a += b);
    }
    let n = chunks.len() as f32;
    sum.iter_mut().for_each(|a| *a /= n);
    let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
    sum.iter_mut().for_each(|a| *a /= norm);
    (sum, chunks.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Arc<crate::embed::Model> {
        Arc::new(crate::embed::Model::parse(&crate::embed::tiny_model_bytes(true, 7), crate::embed::gemm::Isa::Scalar).unwrap())
    }

    fn brief(name: &str, body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("atlas-judge-vectors-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        p
    }

    /// Many windows: the tiny model's window is 30 tokens.
    fn long_text() -> String {
        "the cat sat on the mat , the dog ran fast . ".repeat(30)
    }

    #[test]
    fn windows_in_parallel_sum_to_the_sequential_vector() {
        let m = tiny();
        let text = long_text();
        let got = crate::taskjudge::input_vector(&m, &text, &mut Default::default());
        let (sum, windows) = sequential_vector(&m, &text);
        assert!(windows > 2, "{windows} windows");
        assert_eq!(got, sum, "bit-identical to the sequential sum");
    }

    #[test]
    fn a_written_brief_is_encoded_for_the_gate_off_its_path() {
        let m = tiny();
        let path = brief("BRIEF_PRESCORE.md", &format!("Kind: builder\n{}", long_text()));
        let cache = Arc::new(VectorCache::default());
        let text = gate_text(&path).expect("a brief file");
        assert!(cache.get(&text).is_none());
        prescore(&cache, &m, &path).unwrap().join().unwrap();
        // The gate's lookup, by the text it reads for the launch.
        let kept = cache.get(&text).expect("kept");
        assert_eq!(kept, crate::taskjudge::input_vector(&m, &text, &mut Default::default()));
        // A file that is not a brief is left alone, and so is a changed brief.
        let other = brief("NOTES.md", "x");
        assert!(gate_text(&other).is_none());
        std::fs::write(&path, "Kind: builder\nchanged\n").unwrap();
        assert!(!cache.has(&gate_text(&path).unwrap()));
    }

    #[test]
    fn a_prescored_launch_encodes_nothing_in_the_gate() {
        let c = Arc::new(VectorCache::default());
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = |n: f32| {
            let calls = calls.clone();
            move || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                vec![n]
            }
        };
        c.put("brief text", vec![1.0, 2.0]);
        let v = c.vector_within("brief text", Duration::from_secs(5), counted(9.0));
        assert_eq!((v, calls.load(std::sync::atomic::Ordering::SeqCst)), (Some(vec![1.0, 2.0]), 0));
        // An unseen text is encoded once, then kept.
        let w = c.vector_within("new text", Duration::from_secs(5), counted(3.0));
        assert_eq!((w, calls.load(std::sync::atomic::Ordering::SeqCst)), (Some(vec![3.0]), 1));
        assert!(c.vector_within("new text", Duration::ZERO, counted(4.0)).is_some());
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// #473: a gate whose encode outlasts its budget gives the worker back at
    /// the budget (not when the encode ends), and the retry finds the vector.
    #[test]
    fn a_slow_encode_does_not_hold_the_gate_past_its_budget() {
        let c = Arc::new(VectorCache::default());
        let (release, held) = std::sync::mpsc::channel::<()>();
        // An encode that cannot end until the test says so: the call can only
        // return because its budget ran out, never because the encode ended.
        let slow = move || {
            let _ = held.recv();
            vec![7.0]
        };
        assert!(c.vector_within("slow brief", Duration::from_millis(1), slow).is_none());
        release.send(()).unwrap();
        // The same text is not encoded twice while it runs; the retry waits it out.
        let again = c.vector_within("slow brief", Duration::from_secs(10), || unreachable!("one encode per text"));
        assert_eq!(again, Some(vec![7.0]));
    }

    #[test]
    fn background_encoding_is_deduped_and_bounded() {
        let c = Arc::new(VectorCache::default());
        let a = c.claim("a");
        assert!(a.is_some());
        assert!(c.claim("a").is_none(), "one in flight per text");
        let b = c.claim("b");
        assert!(b.is_some());
        assert!(c.claim("c").is_none(), "at most {MAX_INFLIGHT} at once");
        drop(a);
        let cc = c.claim("c");
        assert!(cc.is_some());
        c.put("b", vec![1.0]);
        drop(b);
        assert!(c.claim("b").is_none(), "kept: nothing to encode");
        drop(cc);
    }

    #[test]
    fn writing_a_brief_twice_starts_one_encode() {
        let m = tiny();
        let path = brief("BRIEF_TWICE.md", &format!("Kind: builder\n{}", long_text()));
        let cache = Arc::new(VectorCache::default());
        let first = prescore(&cache, &m, &path);
        let second = prescore(&cache, &m, &path);
        // The second finds it running or kept; never a second thread.
        assert!(first.is_some());
        assert!(second.is_none());
        first.unwrap().join().unwrap();
        assert!(prescore(&cache, &m, &path).is_none(), "kept");
    }

    #[test]
    fn the_cache_keeps_the_newest_vectors() {
        let c = VectorCache::default();
        for i in 0..KEEP + 5 {
            c.put(&format!("t{i}"), vec![i as f32]);
        }
        assert!(!c.has("t0") && c.has(&format!("t{}", KEEP + 4)));
        assert_eq!(c.rows.lock().unwrap().by_key.len(), KEEP);
    }

    /// A panicking encode frees its place and marks the text failed: the retry
    /// encodes again, and two panics do not turn encoding off.
    #[test]
    fn a_panicking_encode_frees_its_slot() {
        let c = Arc::new(VectorCache::default());
        for t in ["p1", "p2", "p1"] {
            assert!(c.vector_within(t, Duration::from_secs(10), || panic!("encoder bug")).is_none());
        }
        assert!(c.flight.lock().unwrap().running.is_empty(), "no place stays taken");
        let v = c.vector_within("p1", Duration::from_secs(10), || vec![5.0]);
        assert_eq!(v, Some(vec![5.0]), "the retry encodes again");
        assert!(c.claim("p3").is_some(), "background encoding is still on");
    }

    /// At the failed set's bound one key makes room: the others stay, so
    /// their waiters still give up at once (red before: the set was emptied).
    #[test]
    fn the_failed_set_evicts_one_key_at_its_bound() {
        let c = Arc::new(VectorCache::default());
        for i in 0..KEEP {
            c.flight.lock().unwrap().failed.insert(format!("old{i}"));
        }
        drop(c.claim("newest").unwrap());
        let fl = c.flight.lock().unwrap();
        assert_eq!(fl.failed.len(), KEEP, "one evicted, one added");
        assert!(fl.failed.contains(&key("newest")));
    }

    /// One limit for every encode: gate encodes count with prescores.
    #[test]
    fn gate_encodes_count_under_the_same_cap() {
        let c = Arc::new(VectorCache::default());
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slow = |n: f32| {
            let (held, calls) = (held.clone(), calls.clone());
            move || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = held.lock().unwrap().recv();
                vec![n]
            }
        };
        assert!(c.vector_within("g1", Duration::from_millis(1), slow(1.0)).is_none());
        assert!(c.vector_within("g2", Duration::from_millis(1), slow(2.0)).is_none());
        // Both places are taken: a third encode does not start, and a prescore is refused.
        assert!(c.vector_within("g3", Duration::from_millis(1), slow(3.0)).is_none());
        assert!(c.claim("g4").is_none());
        release.send(()).unwrap();
        release.send(()).unwrap();
        // The third waits for a place within its budget, then encodes.
        let v = c.vector_within("g3", Duration::from_secs(10), || vec![3.0]);
        assert_eq!(v, Some(vec![3.0]));
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) <= MAX_INFLIGHT, "the third never ran beside two");
    }
}
