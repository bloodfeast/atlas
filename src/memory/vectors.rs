//! Record vectors for the recall gate: one vector per recallable record's
//! current version, cached in the store by the model id and the version's
//! SHA-256, held in memory as one row-major matrix.
//!
//! * Only kinds the gate can inject are embedded ([`recallable`]): not
//!   `block` (export layout) and not `journal` (a lane's own log, recalled by
//!   lane, not by relevance).
//! * The cache table, `rec_vec(model, sha, vec)`, is derived data: a record
//!   revised gets a new version SHA and so a new vector; the old row stays
//!   until [`prune`].
//! * A (model, sha) row is immutable; a changed encoder must change the
//!   model id. A row is written once and never rewritten ([`embed_pending`]
//!   inserts with `OR IGNORE`), and [`RecVecs::refresh`] keeps a row it
//!   holds for as long as the record's version SHA is unchanged, so a
//!   rewritten row would not be seen until the process restarts.
//! * Embedding a cold store (about 1,500 records) runs on a background
//!   thread ([`spawn_embedder`]); until a record has a vector, the gate
//!   judges it lexically alone.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::db::params;

use crate::embed::{gemm, Model};
use crate::error::Result;

use super::MemoryStore;

/// The cache table. A (model, sha) row is immutable; a changed encoder must
/// change the model id (see the module doc).
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS rec_vec(model TEXT NOT NULL, sha TEXT NOT NULL, vec BLOB NOT NULL, PRIMARY KEY(model, sha)) WITHOUT ROWID;";

/// True for the kinds the relevance gate may inject.
pub fn recallable(kind: &str) -> bool {
    kind != "block" && kind != "journal"
}

/// The text a record is embedded from: its title, then its body.
pub fn record_text(title: &str, body: &str) -> String {
    format!("{}\n{}", title.trim(), body.trim_matches('\n'))
}

/// Makes the cache table if it is missing.
///
/// # Errors
///
/// [`crate::Error::Db`].
pub fn ensure_schema(store: &MemoryStore) -> Result<()> {
    store.conn().execute_batch(SCHEMA)?;
    Ok(())
}

/// Recallable active records whose current version has no vector for
/// `model`, as (version sha, text), at most `limit`.
///
/// # Errors
///
/// [`crate::Error::Db`].
pub fn pending(store: &MemoryStore, model: &str, limit: usize) -> Result<Vec<(String, String)>> {
    ensure_schema(store)?;
    let mut st = store.conn().prepare_cached(
        "SELECT DISTINCT v.sha, v.title, v.body FROM records r JOIN versions v ON v.vid = r.head
         WHERE r.status = 'active' AND r.kind NOT IN ('block', 'journal')
           AND NOT EXISTS (SELECT 1 FROM rec_vec x WHERE x.model = ?1 AND x.sha = v.sha) LIMIT ?2",
    )?;
    let rows = st.query_map(params![model, limit as i64], |r| Ok((r.get::<_, String>(0)?, record_text(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?))))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Embeds up to `limit` pending records and stores their vectors.
///
/// # Returns
///
/// How many were embedded (0 when none are pending).
///
/// # Errors
///
/// [`crate::Error::Db`]; [`crate::Error::InvalidArgument`] if the model
/// returns a different number of vectors than texts.
pub fn embed_pending(store: &MemoryStore, model: &Model, limit: usize, threads: usize) -> Result<usize> {
    let todo = pending(store, &model.id, limit)?;
    if todo.is_empty() {
        return Ok(0);
    }
    store_vectors(store, model, &todo, threads)
}

/// Embeds `todo` (as [`pending`] returns it) and stores the vectors. A row
/// another embedder stored since `todo` was read is left as it is: a
/// (model, sha) row is never rewritten.
fn store_vectors(store: &MemoryStore, model: &Model, todo: &[(String, String)], threads: usize) -> Result<usize> {
    let texts: Vec<String> = todo.iter().map(|t| t.1.clone()).collect();
    let vecs = model.embed_many(&texts, threads);
    // `embed_many` returns one vector per text today. A short batch would
    // leave records pending while this reported them embedded, and
    // `embed_all_pending` (xtask memory_eval.rs), which loops until this
    // returns 0, would never end: fail instead.
    if vecs.len() != todo.len() {
        return Err(crate::Error::InvalidArgument(format!("embedded {} vectors for {} texts", vecs.len(), todo.len())));
    }
    let tx = crate::db::Transaction::new_unchecked(store.conn(), crate::db::TransactionBehavior::Immediate)?;
    // A store a newer atlas upgraded since this one opened it is not written.
    super::check_locked(&tx, store.path())?;
    {
        let mut st = tx.prepare_cached("INSERT OR IGNORE INTO rec_vec(model, sha, vec) VALUES(?1, ?2, ?3)")?;
        for ((sha, _), v) in todo.iter().zip(&vecs) {
            let blob: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            st.execute(params![model.id, sha, blob])?;
        }
    }
    tx.commit()?;
    Ok(todo.len())
}

/// Deletes cached vectors of `model` that no record's current version has.
///
/// # Errors
///
/// [`crate::Error::StoreTooNew`] (nothing deleted, no table made), or
/// [`crate::Error::Db`].
pub fn prune(store: &MemoryStore, model: &str) -> Result<usize> {
    // The table is made inside the checked transaction too: a store a newer
    // atlas upgraded is not written, its schema included.
    super::guarded(store.conn(), store.path(), || {
        ensure_schema(store)?;
        Ok(store.conn().execute(
            "DELETE FROM rec_vec WHERE model = ?1 AND sha NOT IN (SELECT v.sha FROM records r JOIN versions v ON v.vid = r.head)",
            [model],
        )?)
    })
}

/// Embeds every pending record on a background thread with its own store
/// connection, in batches of 128.
///
/// # Arguments
///
/// * `path` - the store file.
/// * `model` - the encoder.
/// * `threads` - encoder threads.
///
/// # Returns
///
/// A flag set when the thread is done (whether it succeeded or not; an
/// error is written to stderr, and the gate stays lexical for the records
/// left without a vector).
pub fn spawn_embedder(path: PathBuf, model: Arc<Model>, threads: usize) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let d = done.clone();
    let run = move || -> Result<()> {
        let store = MemoryStore::open(&path)?;
        while embed_pending(&store, &model, 128, threads)? > 0 {}
        prune(&store, &model.id)?;
        Ok(())
    };
    let spawned = std::thread::Builder::new().name("atlas-rec-embed".into()).spawn(move || {
        if let Err(e) = run() {
            eprintln!("atlas recall vectors: {e}");
        }
        d.store(true, Ordering::Release);
    });
    if spawned.is_err() {
        done.store(true, Ordering::Release);
    }
    done
}

/// The vectors of every recallable active record, loaded at one store state.
#[derive(Debug, Default)]
pub struct RecVecs {
    /// Record row ids, one per matrix row.
    pub rids: Vec<i64>,
    /// Row-major unit vectors, `dim` floats each.
    pub mat: Vec<f32>,
    /// The vector width.
    pub dim: usize,
    /// Recallable active records with no vector yet.
    pub missing: usize,
    /// Rows looked up again (records with a new version or no vector) by
    /// the last [`RecVecs::load`] or [`RecVecs::refresh`]; a row kept from
    /// before is not looked up.
    pub read: usize,
    row: HashMap<i64, usize>,
    /// The version SHA each row's vector is for.
    shas: Vec<String>,
    model: String,
    stamp: (i64, u64),
}

impl RecVecs {
    /// Loads the vectors of `model` for every recallable active record.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Db`].
    pub fn load(store: &MemoryStore, model: &str, dim: usize) -> Result<RecVecs> {
        let mut v = RecVecs { dim, model: model.to_string(), ..RecVecs::default() };
        v.refresh(store)?;
        Ok(v)
    }

    /// Brings the vectors up to the store's current state. Only the records
    /// whose current version changed, or that had no vector, are read again:
    /// a vector is keyed by its version's SHA, and a (model, sha) row is
    /// never rewritten (see the module doc), so a kept row is still right.
    /// After a commit that touched no recallable record (a journal entry, a
    /// token log line) this is one pass over the record heads, no vector read.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Db`].
    pub fn refresh(&mut self, store: &MemoryStore) -> Result<()> {
        // A `RecVecs::default()` has no width, so every record would count
        // as missing: build one with `load`.
        debug_assert!(self.dim > 0, "RecVecs::refresh needs a width: build it with RecVecs::load");
        ensure_schema(store)?;
        let dim = self.dim;
        // Taken first: a commit during the pass leaves these stale, so the
        // next refresh looks again.
        let mut next = RecVecs { dim, stamp: store.stamp()?, ..RecVecs::default() };
        let model = self.model.clone();
        let mut heads = store.conn().prepare_cached(
            "SELECT r.rid, v.sha FROM records r JOIN versions v ON v.vid = r.head
             WHERE r.status = 'active' AND r.kind NOT IN ('block', 'journal') ORDER BY r.rid",
        )?;
        let mut get = store.conn().prepare_cached("SELECT vec FROM rec_vec WHERE model = ?1 AND sha = ?2")?;
        let mut rows = heads.query([])?;
        while let Some(r) = rows.next()? {
            let rid: i64 = r.get(0)?;
            let sha: String = r.get(1)?;
            if let Some(&i) = self.row.get(&rid).filter(|&&i| self.shas[i] == sha) {
                next.push(rid, sha, |mat| mat.extend_from_slice(&self.mat[i * dim..(i + 1) * dim]));
                continue;
            }
            next.read += 1;
            let mut vecs = get.query(params![model, sha])?;
            match vecs.next()?.map(|x| x.get_ref(0)).transpose()? {
                Some(crate::db::types::ValueRef::Blob(b)) if b.len() == dim * 4 => {
                    let floats = b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c));
                    next.push(rid, sha, |mat| mat.extend(floats));
                }
                _ => next.missing += 1,
            }
        }
        next.model = model;
        *self = next;
        Ok(())
    }

    fn push(&mut self, rid: i64, sha: String, vector: impl FnOnce(&mut Vec<f32>)) {
        self.row.insert(rid, self.rids.len());
        self.rids.push(rid);
        self.shas.push(sha);
        vector(&mut self.mat);
    }

    /// True when the store changed since these vectors were loaded.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Db`].
    pub fn stale(&self, store: &MemoryStore) -> Result<bool> {
        Ok(store.stamp()? != self.stamp)
    }

    /// The cosine of a record with the (unit) query vector, if it has a vector.
    pub fn cos(&self, isa: gemm::Isa, rid: i64, q: &[f32]) -> Option<f32> {
        let &i = self.row.get(&rid)?;
        Some(gemm::dot(isa, q, &self.mat[i * self.dim..(i + 1) * self.dim]))
    }

    /// The cosine of two records, when both have a vector.
    pub fn pair(&self, isa: gemm::Isa, a: i64, b: i64) -> Option<f32> {
        let (&i, &j) = (self.row.get(&a)?, self.row.get(&b)?);
        Some(gemm::dot(isa, &self.mat[i * self.dim..(i + 1) * self.dim], &self.mat[j * self.dim..(j + 1) * self.dim]))
    }

    /// The `k` records nearest the query, best first, as (rid, cosine).
    pub fn top(&self, isa: gemm::Isa, q: &[f32], k: usize) -> Vec<(i64, f32)> {
        let mut scored: Vec<(i64, f32)> =
            self.rids.iter().enumerate().map(|(i, &rid)| (rid, gemm::dot(isa, q, &self.mat[i * self.dim..(i + 1) * self.dim]))).collect();
        let k = k.min(scored.len());
        if k == 0 {
            return Vec::new();
        }
        scored.select_nth_unstable_by(k - 1, |a, b| b.1.total_cmp(&a.1));
        scored.truncate(k);
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        scored
    }
}

/// The tree's text vectors, cached in the store by encoder key and the
/// text's SHA-256: a rebuild after one new memory embeds that memory only
/// (placing a leaf by meaning embedded every memory, on every rebuild).
/// A row is immutable, like `rec_vec`; the key names the encoder.
#[derive(Default)]
pub struct TreeVecs {
    known: HashMap<String, Vec<f32>>,
    fresh: Vec<String>,
}

/// The table. A (key, sha) row is immutable.
pub const TREE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS tree_vec(model TEXT NOT NULL, sha TEXT NOT NULL, vec BLOB NOT NULL, PRIMARY KEY(model, sha)) WITHOUT ROWID;";

impl TreeVecs {
    /// The cached vectors for `key`.
    ///
    /// # Errors
    ///
    /// [`crate::Error::StoreTooNew`] or [`crate::Error::Db`].
    pub fn load(store: &MemoryStore, key: &str) -> Result<TreeVecs> {
        super::guarded(store.conn(), store.path(), || {
            store.conn().execute_batch(TREE_SCHEMA)?;
            Ok(())
        })?;
        let mut st = store.conn().prepare_cached("SELECT sha, vec FROM tree_vec WHERE model = ?1")?;
        let rows = st.query_map([key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        let mut known = HashMap::new();
        for r in rows {
            let (sha, blob) = r?;
            known.insert(sha, blob.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect());
        }
        Ok(TreeVecs { known, fresh: Vec::new() })
    }

    /// Vectors for `texts`: a cached one is reused, the rest are embedded
    /// together by `inner` (not called when all are cached).
    ///
    /// # Errors
    ///
    /// [`crate::Error::Db`] when `inner` returns a vector count other than
    /// the texts it was given (nothing from that batch is cached).
    pub fn embed(&mut self, texts: &[String], inner: &mut dyn FnMut(&[String]) -> Vec<Vec<f32>>) -> Result<Vec<Vec<f32>>> {
        let shas: Vec<String> = texts.iter().map(|t| crate::sha256::hex(t.as_bytes())).collect();
        let mut miss: Vec<usize> = Vec::new();
        let mut seen = HashSet::new();
        for (i, s) in shas.iter().enumerate() {
            if !self.known.contains_key(s) && seen.insert(s.clone()) {
                miss.push(i);
            }
        }
        if !miss.is_empty() {
            let todo: Vec<String> = miss.iter().map(|&i| texts[i].clone()).collect();
            let out = inner(&todo);
            if out.len() != todo.len() {
                return Err(crate::Error::Db(format!("tree encoder returned {} vectors for {} texts", out.len(), todo.len())));
            }
            for (&i, v) in miss.iter().zip(out) {
                self.fresh.push(shas[i].clone());
                self.known.insert(shas[i].clone(), v);
            }
        }
        Ok(shas.iter().map(|s| self.known.get(s).cloned().unwrap_or_default()).collect())
    }

    /// Deletes the rows of `key` whose text hash is not in `live` (a memory
    /// edited or removed) and every row of another tree encoder's key
    /// (`tree1:` prefix). Returns the rows deleted.
    ///
    /// # Errors
    ///
    /// [`crate::Error::StoreTooNew`] (nothing deleted), or [`crate::Error::Db`].
    pub fn prune(&mut self, store: &MemoryStore, key: &str, live: &HashSet<String>) -> Result<usize> {
        let stale: Vec<String> = self.known.keys().filter(|s| !live.contains(*s)).cloned().collect();
        let n = super::guarded(store.conn(), store.path(), || {
            store.conn().execute_batch(TREE_SCHEMA)?;
            let mut n = store.conn().execute("DELETE FROM tree_vec WHERE model LIKE 'tree1:%' AND model <> ?1", [key])?;
            let mut st = store.conn().prepare_cached("DELETE FROM tree_vec WHERE model = ?1 AND sha = ?2")?;
            for sha in &stale {
                n += st.execute(params![key, sha])?;
            }
            Ok(n)
        })?;
        for s in &stale {
            self.known.remove(s);
        }
        Ok(n)
    }

    /// Stores the vectors embedded since the load. A row another process
    /// stored meanwhile is left as it is.
    ///
    /// # Errors
    ///
    /// [`crate::Error::StoreTooNew`] (nothing written), or [`crate::Error::Db`].
    pub fn save(&mut self, store: &MemoryStore, key: &str) -> Result<()> {
        if self.fresh.is_empty() {
            return Ok(());
        }
        super::guarded(store.conn(), store.path(), || {
            store.conn().execute_batch(TREE_SCHEMA)?;
            let mut st = store.conn().prepare_cached("INSERT OR IGNORE INTO tree_vec(model, sha, vec) VALUES(?1, ?2, ?3)")?;
            for sha in &self.fresh {
                if let Some(v) = self.known.get(sha) {
                    let blob: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
                    st.execute(params![key, sha, blob])?;
                }
            }
            Ok(())
        })?;
        self.fresh.clear();
        Ok(())
    }
}

#[cfg(test)]
mod immutable_tests {
    use super::*;

    /// A second embedder that read the same pending set stores nothing over
    /// the row the first one wrote: a (model, sha) row is never rewritten.
    #[test]
    fn a_stored_vector_is_never_rewritten() {
        let mut store = MemoryStore::in_memory().unwrap();
        let mut w = store.writer().unwrap();
        let d = super::super::Draft {
            title: "widget cache".into(),
            body: "the cat sat on the mat.\n".into(),
            reason: "t".into(),
            author: "t".into(),
            client: "t".into(),
            ..Default::default()
        };
        w.create("widget-cache", "memory", "", "feedback", &d, None).unwrap();
        w.commit().unwrap();
        let first = Model::parse(&crate::embed::tiny_model_bytes(false, 7), gemm::Isa::detect()).unwrap();
        // Another encoder under the same id: what a rewrite would store.
        let mut second = Model::parse(&crate::embed::tiny_model_bytes(false, 8), gemm::Isa::detect()).unwrap();
        second.id = first.id.clone();
        let todo = pending(&store, &first.id, 10).unwrap();
        assert_eq!(todo.len(), 1);
        let row = |s: &MemoryStore| -> Vec<u8> {
            s.conn().query_row("SELECT vec FROM rec_vec WHERE model = ?1", [&first.id], |r| r.get(0)).unwrap()
        };
        assert_eq!(store_vectors(&store, &first, &todo, 1).unwrap(), 1);
        let before = row(&store);
        let other: Vec<u8> = second.embed_many(&[todo[0].1.clone()], 1)[0].iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_ne!(other, before, "the two encoders differ");
        store_vectors(&store, &second, &todo, 1).unwrap();
        assert_eq!(row(&store), before, "the stored row was rewritten");
        assert_eq!(embed_pending(&store, &second, 10, 1).unwrap(), 0, "nothing is pending");
        assert_eq!(row(&store), before);
    }
}

#[cfg(test)]
mod storeguard_tests {
    use super::*;
    use crate::store::skew_support::dump;

    /// `prune` on a store a newer atlas upgraded since this one opened it
    /// deletes nothing and makes no table; at the current version it prunes.
    #[test]
    fn prune_checks_the_version_under_the_lock() {
        let newer = format!("PRAGMA user_version = {};", super::super::SCHEMA_VERSION + 1);
        let store = MemoryStore::in_memory().unwrap();
        store.conn().execute_batch(&newer).unwrap();
        let before = dump(store.conn());
        assert!(prune(&store, "m").expect_err("refused").is_store_too_new());
        assert_eq!(dump(store.conn()), before, "no table made");
        let store = MemoryStore::in_memory().unwrap();
        ensure_schema(&store).unwrap();
        store.conn().execute("INSERT INTO rec_vec(model, sha, vec) VALUES('m', 'gone', x'00')", []).unwrap();
        store.conn().execute_batch(&newer).unwrap();
        let before = dump(store.conn());
        assert!(prune(&store, "m").expect_err("refused").is_store_too_new());
        assert!(store.conn().is_autocommit(), "rolled back");
        assert_eq!(dump(store.conn()), before, "the stale vector stays");
        store.conn().execute_batch(&format!("PRAGMA user_version = {};", super::super::SCHEMA_VERSION)).unwrap();
        assert_eq!(prune(&store, "m").unwrap(), 1);
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    fn texts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Rows for a text that no memory holds any more, and rows of another
    /// encoder's key, are pruned; the live ones stay.
    #[test]
    fn stale_tree_vectors_are_pruned() {
        let store = MemoryStore::in_memory().unwrap();
        let mut cache = TreeVecs::load(&store, "tree1:1:1").unwrap();
        let mut inner = |m: &[String]| m.iter().map(|_| vec![1.0f32, 0.0]).collect::<Vec<_>>();
        cache.embed(&texts(&["old text", "live text"]), &mut inner).unwrap();
        cache.save(&store, "tree1:1:1").unwrap();
        let mut other = TreeVecs::load(&store, "tree1:2:2").unwrap();
        other.embed(&texts(&["x"]), &mut inner).unwrap();
        other.save(&store, "tree1:2:2").unwrap();
        let live: HashSet<String> = [crate::sha256::hex(b"live text")].into_iter().collect();
        let mut cur = TreeVecs::load(&store, "tree1:1:1").unwrap();
        assert_eq!(cur.prune(&store, "tree1:1:1", &live).unwrap(), 2, "one stale sha and one other key");
        let left: i64 = store.conn().query_row("SELECT count(*) FROM tree_vec", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 1);
    }

    /// A short batch from the encoder is an error, not misaligned vectors.
    #[test]
    fn a_short_batch_is_an_error() {
        let store = MemoryStore::in_memory().unwrap();
        let mut cache = TreeVecs::load(&store, "k").unwrap();
        let mut short = |_: &[String]| vec![vec![1.0f32]];
        assert!(cache.embed(&texts(&["a", "b"]), &mut short).is_err());
    }
}
