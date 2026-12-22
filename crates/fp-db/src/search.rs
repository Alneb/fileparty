//! Running a [`Query`] over every volume the identity can read.
//!
//! Every hit is re-checked against the live VFS before it is returned: the folder must still
//! belong to the volume whose index produced it (not shadowed by a sub-volume the identity may
//! not read), and dotted paths need `.`. So the index can be stale or wrong without leaking.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use fp_vfs::{Identity, Node, Perms, Resolved, VPath, Vfs};
use rusqlite::OptionalExtension as _;
use serde::Serialize;

use crate::query::{Query, SqlOpts};
use crate::tags::TagValue;

/// upstream `DEF_MTE`: the column order the UIs show tags in.
const TAG_ORDER: &[&str] = &[
    ".files", "circle", "album", ".tn", "artist", "title", "tdate", ".bpm", "key", ".dur", ".q",
    ".vq", ".aq", "vc", "ac", "fmt", "res", ".fps", "ahash", "vhash",
];

/// upstream `--srch-hits` default: the most hits one search returns.
pub const MAX_HITS: usize = 7999;

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// Full vpath without the leading `/` (the HTTP layer percent-encodes it as `rp`).
    pub vpath: String,
    pub ts: i64,
    pub sz: u64,
    pub tags: BTreeMap<String, TagValue>,
}

#[derive(Debug, Default)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub tag_order: Vec<String>,
    pub trunc: bool,
    /// The deadline stopped the search after some hits: these are the hits found so far.
    pub partial: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("no index yet for the volumes you can read; try again once the scan has run")]
    NotIndexed,
    #[error("search took too long; make the query more specific")]
    Timeout,
    #[error("index error: {0}")]
    Db(String),
}

impl From<rusqlite::Error> for SearchError {
    fn from(e: rusqlite::Error) -> SearchError {
        match e.sqlite_error_code() {
            Some(rusqlite::ErrorCode::OperationInterrupted) => SearchError::Timeout,
            _ => SearchError::Db(e.to_string()),
        }
    }
}

/// `limit` is clamped to [`MAX_HITS`]; `trunc` says more matched.
/// `at`: the request path; inside a share only that share is searched, with share-space paths.
pub fn search(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    q: &Query,
    limit: usize,
    deadline: Instant,
) -> Result<SearchResult, SearchError> {
    let filter = |mut opts: SqlOpts| {
        let names = q.name_match().filter(|_| opts.fts);
        opts.joined = names.is_some();
        let (sql, params) = q.to_sql_opts(opts);
        Filter { sql, params, names }
    };
    run(vfs, id, at, &filter, limit, deadline)
}

/// upstream's search by up2k hash list (the uploader's "search" mode): files whose content hash
/// is this wark, in every volume `id` can read.
pub fn search_hash(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    wark: &str,
    deadline: Instant,
) -> Result<SearchResult, SearchError> {
    run(
        vfs,
        id,
        at,
        &|_: SqlOpts| Filter {
            sql: "f.hash = ?2".to_owned(),
            params: vec![wark.to_owned().into()],
            names: None,
        },
        MAX_HITS,
        deadline,
    )
}

/// A `WHERE` clause over `files f` and its parameters, numbered from `?2` (`?1` is the scope's
/// vpath).
struct Filter {
    sql: String,
    params: Vec<rusqlite::types::Value>,
    /// Walk the name index's matches for this expression instead of all files.
    names: Option<String>,
}

/// What one volume gave.
#[derive(Default)]
struct VolHits {
    hits: Vec<Hit>,
    /// It has a readable index.
    opened: bool,
    trunc: bool,
    /// The deadline stopped it.
    late: bool,
}

/// Volumes searched at the same time: they are usually on different disks, and one after the
/// other the slow ones added up.
const AT_ONCE: usize = 4;

/// The search core: `filter(opts)` gives the clause; `opts` says what a volume's index offers
/// (`via_dirs`: `f.dir` is the volume's own column, so the clause may use `dirs`; `fts`: the
/// trigram name index is filled). Same scope, mount-shadowing and dotfile rules for every kind
/// of search. The volumes are searched side by side and joined in vpath order, so the result
/// does not depend on which finished first.
fn run(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    filter: &(dyn Fn(SqlOpts) -> Filter + Sync),
    limit: usize,
    deadline: Instant,
) -> Result<SearchResult, SearchError> {
    let limit = limit.clamp(1, MAX_HITS);

    let mut places = vfs.scopes(at, id, Perms::READ);
    places.retain(|p| p.vol.flags.index);
    places.sort_by_key(|p| p.vpath());

    let one = |p: &Resolved| in_volume(vfs, p, filter, limit, deadline);
    let found: Vec<Result<VolHits, SearchError>> = if places.len() < 2 {
        places.iter().map(one).collect()
    } else {
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<Result<VolHits, SearchError>>>> =
            places.iter().map(|_| Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..places.len().min(AT_ONCE) {
                s.spawn(|| {
                    while let Some((p, slot)) = {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        places.get(i).zip(slots.get(i))
                    } {
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(one(p));
                    }
                });
            }
        });
        slots
            .into_iter()
            .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
            .collect()
    };

    let mut out = SearchResult::default();
    let (mut opened, mut late) = (false, false);
    for v in found {
        let mut v = v?;
        opened |= v.opened;
        late |= v.late;
        out.trunc |= v.trunc || v.late;
        let room = limit - out.hits.len();
        if v.hits.len() > room {
            v.hits.truncate(room);
            out.trunc = true;
        }
        out.hits.append(&mut v.hits);
    }
    if !opened && !places.is_empty() {
        return Err(SearchError::NotIndexed);
    }
    // the deadline interrupts a scan: with hits in hand, return them marked partial instead of
    // failing the whole search
    if late && out.hits.is_empty() {
        return Err(SearchError::Timeout);
    }
    out.partial = late;
    out.hits.sort_by(|a, b| a.vpath.cmp(&b.vpath));
    out.tag_order = order_tags(out.hits.iter().flat_map(|h| h.tags.keys().cloned()));
    Ok(out)
}

/// The hits of one volume, `limit` at most.
///
/// A share's scope sees `files` through a subquery limited to the shared folder, with `dir`
/// rewritten relative to it, so the query's `path` term and the hits are in share space.
///
/// Two steps: the filter selects ids only, so SQLite can answer a `name` or `path` filter from a
/// covering index (tens of MB) instead of reading the whole `files` table (over 1 GB for a few
/// million files); each hit's row is then fetched by id. Both run in the same read transaction
/// (the first statement is open while the second runs).
fn in_volume(
    vfs: &Vfs,
    place: &Resolved,
    filter: &(dyn Fn(SqlOpts) -> Filter + Sync),
    limit: usize,
    deadline: Instant,
) -> Result<VolHits, SearchError> {
    let vol = &place.vol;
    let mut out = VolHits::default();
    let t_open = Instant::now();
    let Some(mut conn) = crate::read_pool::checkout(&crate::vol_db_path(vol)) else {
        return Ok(out);
    };
    out.opened = true;
    // The deadline is the DoS guard on slow queries: a volume we cannot bound is skipped, not run unbounded.
    if let Err(e) = conn.progress_handler(10_000, Some(move || Instant::now() > deadline)) {
        tracing::warn!(vol = %vol.vpath, error = %e, "search: cannot set the query deadline; volume skipped");
        return Ok(out);
    }
    match collect(vfs, place, &conn, filter, limit, &mut out) {
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) => {
            out.late = true;
        }
        r => r?,
    }
    tracing::debug!(vol = %vol.vpath, hits = out.hits.len(), ms = t_open.elapsed().as_millis() as u64, "search: volume done");
    Ok(out)
}

/// Fills `out.hits` and `out.trunc`; on an error the hits found so far stay.
fn collect(
    vfs: &Vfs,
    place: &Resolved,
    conn: &rusqlite::Connection,
    filter: &(dyn Fn(SqlOpts) -> Filter + Sync),
    limit: usize,
    out: &mut VolHits,
) -> rusqlite::Result<()> {
    let vol = &place.vol;
    let perms = place.perms;
    let vtop = place.vpath();
    let jail = place
        .view
        .as_ref()
        .map(|v| v.jail.as_str())
        .filter(|j| !j.is_empty());
    let source = match jail {
        None => "files".to_owned(),
        Some(j) => {
            let j = j.replace('\'', "''"); // a vpath: no other SQL-significant character
            // A range (`dir >= 'j/' AND dir < 'j0'`, '/'+1 is '0') lets SQLite seek the
            // (dir,name) index; `substr(...) = ...` scans the whole volume.
            format!(
                "(SELECT id, CASE WHEN dir = '{j}' THEN '' ELSE substr(dir, length('{j}') + 2) END AS dir,
                         name, size, mtime, ino, hash, up_at, up_ip, up_by, tagged
                  FROM files WHERE dir = '{j}' OR (dir >= '{j}/' AND dir < '{j}0'))"
            )
        }
    };
    let Filter { sql, params, names } = filter(SqlOpts {
        via_dirs: jail.is_none(),
        fts: crate::fts::ready(conn),
        joined: false,
    });
    let mut bound: Vec<rusqlite::types::Value> = vec![vtop.clone().into()];
    bound.extend(params);
    // CROSS JOIN: SQLite keeps this order, the name index first.
    // `?1 IS NOT NULL` keeps ?1 (the scope path) referenced when the query has no `path` term.
    let sql = match names {
        None => format!("SELECT f.id FROM {source} f WHERE ?1 IS NOT NULL AND {sql}"),
        Some(m) => {
            bound.push(m.into());
            format!(
                "SELECT f.id FROM files_fts n CROSS JOIN {source} f ON f.id = n.rowid
                 WHERE n.files_fts MATCH ?{} AND ?1 IS NOT NULL AND {sql}",
                bound.len()
            )
        }
    };
    let mut st = conn.prepare(&sql)?;
    let mut row_st = conn.prepare(&format!(
        "SELECT dir, name, size, mtime FROM {source} f WHERE f.id = ?1"
    ))?;
    let mut tag_st = conn.prepare_cached("SELECT k, v FROM tags WHERE file = ?1")?;
    let mut ids = st.query(rusqlite::params_from_iter(bound.iter()))?;
    while let Some(idr) = ids.next()? {
        let fid: i64 = idr.get(0)?;
        let Some((dir, name, size, mtime)) = row_st
            .query_row([fid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .optional()?
        else {
            continue;
        };
        let rel = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        let full = if vtop.is_empty() {
            rel.clone()
        } else {
            format!("{vtop}/{rel}")
        };
        let Ok(vp) = VPath::parse(&full) else {
            continue;
        };
        // still this volume's (not shadowed by a mount; for a share, one of its files and
        // not under another volume's mount point), and dotfiles only with `.`
        let visible = match &place.view {
            None => {
                matches!(vfs.lookup(&vp), Node::Volume { vol: owner, .. } if Arc::ptr_eq(owner, vol))
            }
            Some(v) => {
                let src = fp_vfs::join_rel(v.jail.as_str(), &rel);
                place.vpath_of(&src).is_some()
                    && !v
                        .hidden
                        .iter()
                        .any(|h| src == *h || src.starts_with(&format!("{h}/")))
            }
        };
        if !visible {
            continue;
        }
        if !(vol.flags.dot_search && perms.contains(Perms::DOT))
            && rel.split('/').any(|s| s.starts_with('.'))
        {
            continue;
        }
        if out.hits.len() == limit {
            out.trunc = true;
            break;
        }
        let mut tags = BTreeMap::new();
        for t in tag_st.query_map([fid], |t| {
            Ok((t.get::<_, String>(0)?, TagValue::from_sql(t.get_ref(1)?)))
        })? {
            if let (k, Some(v)) = t? {
                tags.insert(k, v);
            }
        }
        out.hits.push(Hit {
            vpath: vp.as_str().to_owned(),
            ts: mtime,
            sz: size.max(0) as u64,
            tags,
        });
    }
    Ok(())
}

/// Tag names in the order the UIs show them: upstream's list first, the rest by name.
pub fn order_tags(tagset: impl IntoIterator<Item = String>) -> Vec<String> {
    let set: HashSet<String> = tagset.into_iter().collect();
    let mut out: Vec<String> = TAG_ORDER
        .iter()
        .filter(|t| set.contains(**t))
        .map(|t| (*t).to_owned())
        .collect();
    let mut rest: Vec<_> = set
        .into_iter()
        .filter(|t| !TAG_ORDER.contains(&t.as_str()))
        .collect();
    rest.sort();
    out.extend(rest);
    out
}
