//! Running a [`Query`] over every volume the identity can read.
//!
//! Every hit is re-checked against the live VFS before it is returned: the folder must still
//! belong to the volume whose index produced it (not shadowed by a sub-volume the identity may
//! not read), and dotted paths need `.`. So the index can be stale or wrong without leaking.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use fp_vfs::{Identity, Node, Perms, VPath, Vfs};
use serde::Serialize;

use crate::query::Query;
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
    let (where_sql, params) = q.to_sql();
    run(vfs, id, at, &where_sql, &params, limit, deadline)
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
        "f.hash = ?2",
        &[wark.to_owned().into()],
        MAX_HITS,
        deadline,
    )
}

/// The search core: `where_sql` over `files f`, its parameters numbered from `?2` (`?1` is the
/// scope's vpath). Same scope, mount-shadowing and dotfile rules for every kind of search.
///
/// A share's scope sees `files` through a subquery limited to the shared folder, with `dir`
/// rewritten relative to it, so the query's `path` term and the hits are in share space.
fn run(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    where_sql: &str,
    params: &[rusqlite::types::Value],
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
        // `?1 IS NOT NULL` keeps ?1 (the scope path) referenced when the query has no `path` term.
        let sql = format!(
            "SELECT f.id, f.dir, f.name, f.size, f.mtime FROM {source} f WHERE ?1 IS NOT NULL AND {where_sql}"
        );
        let mut bound: Vec<rusqlite::types::Value> = vec![vtop.clone().into()];
        bound.extend(params.iter().cloned());

        let mut st = conn.prepare(&sql)?;
        let mut tag_st = conn.prepare("SELECT k, v FROM tags WHERE file = ?1")?;
        let mut rows = st.query(rusqlite::params_from_iter(bound.iter()))?;
        while let Some(r) = rows.next()? {
            let (fid, dir, name): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(2)?);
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
                ts: r.get(4)?,
                sz: r.get::<_, i64>(3)?.max(0) as u64,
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
