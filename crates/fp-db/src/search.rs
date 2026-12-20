//! Running a [`Query`] over every volume the identity can read.
//!
//! Every hit is re-checked against the live VFS before it is returned: the folder must still
//! belong to the volume whose index produced it (not shadowed by a sub-volume the identity may
//! not read), and dotted paths need `.`. So the index can be stale or wrong without leaking.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use fp_vfs::{Identity, Node, Perms, VPath, Vfs};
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
    run(vfs, id, at, &|opts| q.to_sql_opts(opts), limit, deadline)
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
        &|_: SqlOpts| ("f.hash = ?2".to_owned(), vec![wark.to_owned().into()]),
        MAX_HITS,
        deadline,
    )
}

/// The search core: `filter(opts)` gives a `WHERE` clause over `files f` and its parameters,
/// numbered from `?2` (`?1` is the scope's vpath); `opts` says what this volume's index offers
/// (`via_dirs`: `f.dir` is the volume's own column, so the clause may use `dirs`; `fts`: the
/// trigram name index is filled). Same scope, mount-shadowing
/// and dotfile rules for every kind of search.
///
/// A share's scope sees `files` through a subquery limited to the shared folder, with `dir`
/// rewritten relative to it, so the query's `path` term and the hits are in share space.
///
/// Two steps per volume: the filter selects ids only, so SQLite can answer a `name` or `path`
/// filter from a covering index (tens of MB) instead of reading the whole `files` table
/// (1.2 GB on the 2.26 M-file /ssd, 11 s when it is not in the page cache: the 10 s deadline
/// then failed name searches at random); each hit's row is then fetched by id. Both run in the
/// same read transaction (the first statement is open while the second runs).
fn run(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    filter: &dyn Fn(SqlOpts) -> (String, Vec<rusqlite::types::Value>),
    limit: usize,
    deadline: Instant,
) -> Result<SearchResult, SearchError> {
    let limit = limit.clamp(1, MAX_HITS);

    let mut places = vfs.scopes(at, id, Perms::READ);
    places.retain(|p| p.vol.flags.index);
    places.sort_by_key(|p| p.vpath());

    let mut out = SearchResult::default();
    let mut tagset: HashSet<String> = HashSet::new();
    let mut opened = 0;
    'vols: for place in &places {
        let vol = &place.vol;
        let t_open = Instant::now();
        let Some(mut conn) = crate::read_pool::checkout(&crate::vol_db_path(vol)) else {
            continue;
        };
        opened += 1;
        tracing::debug!(vol = %vol.vpath, ms = t_open.elapsed().as_millis() as u64, "search: index opened");
        // The deadline is the DoS guard on slow queries: a volume we cannot bound is skipped, not run unbounded.
        if let Err(e) = conn.progress_handler(10_000, Some(move || Instant::now() > deadline)) {
            tracing::warn!(vol = %vol.vpath, error = %e, "search: cannot set the query deadline; volume skipped");
            continue;
        }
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
        let (where_sql, params) = filter(SqlOpts {
            via_dirs: jail.is_none(),
            fts: crate::fts::ready(&conn),
        });
        // `?1 IS NOT NULL` keeps ?1 (the scope path) referenced when the query has no `path` term.
        let sql = format!("SELECT f.id FROM {source} f WHERE ?1 IS NOT NULL AND {where_sql}");
        let mut bound: Vec<rusqlite::types::Value> = vec![vtop.clone().into()];
        bound.extend(params);

        let mut st = conn.prepare(&sql)?;
        let mut row_st = conn.prepare(&format!(
            "SELECT dir, name, size, mtime FROM {source} f WHERE f.id = ?1"
        ))?;
        let mut tag_st = conn.prepare("SELECT k, v FROM tags WHERE file = ?1")?;
        let mut ids = st.query(rusqlite::params_from_iter(bound.iter()))?;
        loop {
            // the deadline (progress handler) interrupts the scan: with hits in hand, return
            // them marked partial instead of failing the whole search (a busy box starves the
            // scan of CPU; 2026-12-20: load 25 on 4 cores, searches that take 0.5 s timed out)
            let idr = match ids.next() {
                Ok(Some(r)) => r,
                Ok(None) => break,
                Err(e)
                    if e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted)
                        && !out.hits.is_empty() =>
                {
                    out.partial = true;
                    out.trunc = true;
                    break 'vols;
                }
                Err(e) => return Err(e.into()),
            };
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
                break 'vols;
            }
            let mut tags = BTreeMap::new();
            for t in tag_st.query_map([fid], |t| {
                Ok((t.get::<_, String>(0)?, TagValue::from_sql(t.get_ref(1)?)))
            })? {
                if let (k, Some(v)) = t? {
                    tagset.insert(k.clone());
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
        tracing::debug!(vol = %vol.vpath, ms = t_open.elapsed().as_millis() as u64, "search: volume done");
    }
    if opened == 0 && !places.is_empty() {
        return Err(SearchError::NotIndexed);
    }
    out.hits.sort_by(|a, b| a.vpath.cmp(&b.vpath));
    out.tag_order = order_tags(tagset);
    Ok(out)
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
