//! Folder listings: `?ls` (JSON), `?tree`, and the basic HTML page (`?b=u`, also the default
//! folder view).
//!
//! Wire format follows upstream's `?ls` (external clients read it), with one quirk
//! fixed: upstream strips `name` and `dt` from `?ls` JSON; we always send them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use fp_vfs::{EntryStat, Identity, Node, Perms, Resolved, VPath, Vfs, Volume};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;

use crate::ctx::Ctx;
use crate::error::ApiError;

/// upstream `quotep`: everything but `A-Za-z0-9_.-~/` is `%XX` (uppercase hex).
pub(crate) const QUOTEP: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~')
    .remove(b'/');

/// `Content-Disposition` for a download named `name`: an ASCII `filename=` (every byte outside
/// `[A-Za-z0-9._-]` becomes `_`, so it needs no quoting rules) for old clients, and the exact
/// name as RFC 6266 `filename*=`, which every current browser and `curl -J` prefer.
/// Upstream sends both too; fileparty sent only `filename*=`.
pub fn attachment_disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{}",
        quotep(name)
    )
}

pub fn quotep(s: &str) -> String {
    utf8_percent_encode(s, QUOTEP).to_string()
}

/// Upload batch policy `target,max` MiB, upstream's `--u2sz` format and default; the UI reads it.
const U2SZ: &str = "64,96";

#[derive(Serialize, Debug, Clone)]
pub struct Entry {
    pub lead: &'static str,
    pub href: String,
    pub name: String,
    pub sz: u64,
    pub ext: String,
    pub dt: String,
    pub ts: i64,
    pub tags: serde_json::Map<String, serde_json::Value>,
}

impl Entry {
    fn new(name: &str, is_dir: bool, sz: u64, mtime: SystemTime) -> Entry {
        let ts = mtime
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        Entry {
            lead: "",
            href: if is_dir {
                format!("{}/", quotep(name))
            } else {
                quotep(name)
            },
            name: name.to_owned(),
            sz,
            ext: if is_dir { "---".into() } else { ext_of(name) },
            dt: jiff::Timestamp::from_second(ts)
                .map(|d| d.strftime("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_default(),
            ts,
            tags: Default::default(),
        }
    }
}

/// upstream: the text after the last dot, HTML-special characters replaced by `@`, max 16
/// chars; `%` when there is no dot.
fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, e)) => e
            .chars()
            .map(|c| if "<>\"'&".contains(c) { '@' } else { c })
            .take(16)
            .collect(),
        None => "%".into(),
    }
}

/// The listing's `cfg`: upstream's per-volume `js_ls`. The stock UI spreads it over the reply
/// (`Object.assign(res, res.cfg)`) and reads every key, so all of them are sent. Keys whose volume
/// flags are not ported carry upstream's defaults ([`StockDefaults`]).
#[derive(Serialize)]
struct LsCfg {
    idx: bool,
    itag: bool,
    unlist: String,
    u2sz: &'static str,
    lifetime: u64,
    #[serde(flatten)]
    display: StockDefaults,
}

/// Upstream's defaults for the display flags not ported yet (`dsort`, `dcrop`, `rw_edit`, …).
#[derive(Serialize, Clone)]
pub(crate) struct StockDefaults {
    pub dlni: bool,
    pub dgrid: bool,
    pub dnsort: bool,
    pub dhsortn: u32,
    pub dsort: &'static str,
    pub dcrop: &'static str,
    pub dth3x: &'static str,
    pub u2ts: &'static str,
    pub shr_who: &'static str,
    pub frand: bool,
    pub sb_lg: &'static str,
    pub sb_md: &'static str,
    pub rw_edit: &'static str,
}

/// Iframe sandbox for prologues/epilogues and markdown (upstream `--lg-sbf`/`--md-sbf`).
pub(crate) const SANDBOX: &str = "downloads forms popups scripts top-navigation-by-user-activation";

pub(crate) const STOCK_DEFAULTS: StockDefaults = StockDefaults {
    dlni: false,
    dgrid: false,
    dnsort: false,
    dhsortn: 2,
    dsort: "href",
    dcrop: "y",
    dth3x: "n",
    u2ts: "c",
    shr_who: "auth",
    frand: false,
    sb_lg: SANDBOX,
    sb_md: SANDBOX,
    rw_edit: "md",
};

#[derive(Serialize)]
pub struct Ls {
    pub(crate) dirs: Vec<Entry>,
    pub(crate) files: Vec<Entry>,
    taglist: Vec<String>,
    pub(crate) srvinf: String,
    pub(crate) acct: String,
    pub(crate) perms: Vec<&'static str>,
    /// The viewer may use the Downloads page (fetch.rs); not a key of upstream's.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    fetch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cfg: Option<LsCfg>,
    /// See [`crate::embeds`]: `[prologue, epilogue]` HTML, `[preadme, readme]` markdown.
    pub(crate) logues: [String; 2],
    pub(crate) readmes: [String; 2],
}

/// upstream's permission words, in its order.
fn perm_words(p: Perms) -> Vec<&'static str> {
    [
        (Perms::READ, "read"),
        (Perms::WRITE, "write"),
        (Perms::MOVE, "move"),
        (Perms::DELETE, "delete"),
        (Perms::DOT, "dot"),
        (Perms::GET, "get"),
        (Perms::UPGET, "upget"),
        (Perms::ADMIN, "admin"),
    ]
    .into_iter()
    .filter(|(f, _)| p.contains(*f))
    .map(|(_, w)| w)
    .collect()
}

/// Build the listing of `ctx.vpath`. Blocking (directory I/O).
pub fn build(ctx: &Ctx) -> Result<Ls, ApiError> {
    let vfs = &ctx.snap.vfs;
    let show_dots_wanted = ctx.query.has("dots");
    let mut embeds = crate::embeds::Embeds::default();
    let mut disk = None;
    let above = vfs.above_volumes(&ctx.vpath);
    // The folder as the VFS resolved it: a share's URL (`/share/Games/`) is not a volume path,
    // so the index must be read through this, never by looking `ctx.vpath` up again.
    let mut src: Option<(Arc<Volume>, String)> = None;
    let (mut dirs, mut files, perms, cfg) = if above {
        (Vec::new(), Vec::new(), Perms::empty(), None)
    } else {
        {
            let r = ctx.resolve(Perms::empty())?;
            src = Some((r.vol.clone(), r.rem.as_str().to_owned()));
            disk = crate::diskfree::of(&r, ctx.signed_in());
            let flags = &r.vol.flags;
            let cfg = LsCfg {
                idx: flags.index,
                itag: flags.tags,
                unlist: flags
                    .unlist
                    .as_ref()
                    .map(|p| p.0.as_str().to_owned())
                    .unwrap_or_default(),
                u2sz: U2SZ,
                display: STOCK_DEFAULTS,
                lifetime: flags.lifetime.map_or(0, |d| d.as_secs()),
            };
            // `h`/`g` without `r`: the folder answers (perms, cfg) but lists nothing.
            // `h`/`g` without `r` still get the folder's documents, by their exact names only
            let (d, f) = if r.perms.contains(Perms::READ) {
                let listing = r.list().map_err(ApiError::from_io)?;
                // every name, dotfiles too: `.prologue.html` is hidden but still embedded
                let names: Vec<String> = listing.entries.iter().map(|e| e.name.clone()).collect();
                embeds = crate::embeds::read(&r, Some(&names));
                read_dir(
                    &r,
                    listing,
                    show_dots_wanted && r.perms.contains(Perms::DOT),
                )
            } else {
                embeds = crate::embeds::read(&r, None);
                (Vec::new(), Vec::new())
            };
            (d, f, crate::diskfree::writable_perms(&r), Some(cfg))
        }
    };

    // Mount points below this folder (volumes, or virtual folders leading to them).
    let unlist = match vfs.lookup(&ctx.vpath) {
        Node::Volume { vol, rem } => vol
            .flags
            .unlist
            .clone()
            .map(|p| (p, rem.as_str().to_owned())),
        Node::Virtual => None,
    };
    let mounts = vfs.mount_children(&ctx.vpath, &ctx.id);
    for (name, vol) in &mounts {
        if let Some((pat, rem)) = &unlist {
            let rel = if rem.is_empty() {
                format!("{name}/")
            } else {
                format!("{rem}/{name}/")
            };
            if pat.0.is_match(&rel) {
                continue;
            }
        }
        dirs.retain(|d| &d.name != name);
        let mtime = std::fs::metadata(&vol.root)
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        dirs.push(Entry::new(name, true, 0, mtime));
    }
    if above && dirs.is_empty() {
        return Err(ApiError::NotFound);
    }

    dirs.sort_by(|a, b| a.name.cmp(&b.name));
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let taglist = if perms.contains(Perms::READ) || above {
        from_index(
            src.as_ref().map(|(v, rem)| (&**v, rem.as_str())),
            &mounts,
            &mut dirs,
            &mut files,
        )
    } else {
        Vec::new()
    };
    Ok(Ls {
        dirs,
        files,
        taglist,
        srvinf: srvinf(ctx, disk),
        acct: ctx.acct().to_owned(),
        perms: perm_words(perms),
        fetch: crate::fetch::allowed(ctx),
        cfg,
        logues: embeds.logues,
        readmes: embeds.readmes,
    })
}

/// The info line in the UI's corner, HTML (the stock UI inserts it as markup): the server name
/// (unless `nih`) and the folder's free space (when `du_who` lets the viewer see it), joined
/// like upstream's `srv_info`.
fn srvinf(ctx: &Ctx, disk: Option<(u64, u64)>) -> String {
    let g = &ctx.snap.config.global;
    let name = (!g.hide_name && !g.name.is_empty()).then(|| crate::pages::hesc(&g.name));
    let disk = disk.map(|(free, total)| crate::diskfree::line(free, total));
    name.into_iter()
        .chain(disk)
        .collect::<Vec<_>>()
        .join("</span> // <span>")
}

/// Media tags of files, recursive size and file count (`.files`) of folders, from the index
/// when the volume has one; returns the `taglist`. Without an index (off, or not scanned yet)
/// the listing is unchanged. `src` is the listed folder as resolved (volume, path inside it):
/// looked up from the URL instead, a share listed every folder as 0 B.
fn from_index(
    src: Option<(&Volume, &str)>,
    mounts: &BTreeMap<String, Arc<Volume>>,
    dirs: &mut [Entry],
    files: &mut [Entry],
) -> Vec<String> {
    let open = |vol: &Volume| {
        vol.flags
            .index
            .then(|| fp_db::read_pool::checkout(&fp_db::vol_db_path(vol)))
            .flatten()
    };
    let mut tagset: BTreeSet<String> = BTreeSet::new();
    let set_dir = |e: &mut Entry, (sz, n): (u64, u64)| {
        e.sz = sz;
        e.tags.insert(".files".into(), n.into());
    };
    if let Some((vol, rem)) = src
        && let Some(c) = open(vol)
    {
        match fp_db::dir_info(&c, rem) {
            Ok(info) => {
                tagset.insert(".files".into());
                for f in files.iter_mut() {
                    for (k, v) in info.file_tags.get(&f.name).into_iter().flatten() {
                        tagset.insert(k.clone());
                        f.tags
                            .insert(k.clone(), serde_json::to_value(v).unwrap_or_default());
                    }
                }
                for d in dirs.iter_mut() {
                    if let Some(&t) = info.subdirs.get(&d.name) {
                        set_dir(d, t);
                    }
                }
            }
            Err(e) => tracing::warn!(vol = %vol.vpath, "index read failed: {e}"),
        }
    }
    for d in dirs.iter_mut() {
        if let Some(vol) = mounts.get(&d.name)
            && let Some(c) = open(vol)
            && let Ok(Some(t)) = fp_db::root_totals(&c)
        {
            tagset.insert(".files".into());
            set_dir(d, t);
        }
    }
    fp_db::order_tags(tagset)
}

/// The entries of a folder a client may be shown: dotfiles only with `show_dots`, `unlist`
/// matches left out. Shared by `?ls` and WebDAV PROPFIND.
pub(crate) fn visible_entries(r: &Resolved, show_dots: bool) -> Result<Vec<EntryStat>, ApiError> {
    let listing = r.list().map_err(ApiError::from_io)?;
    Ok(filter_visible(r, listing, show_dots))
}

/// [`visible_entries`] of a listing already read.
fn filter_visible(r: &Resolved, listing: fp_vfs::Listing, show_dots: bool) -> Vec<EntryStat> {
    if listing.skipped > 0 {
        tracing::debug!(vol = %r.vol.vpath, rem = r.rem.as_str(), skipped = listing.skipped, "entries not listed");
    }
    let unlist = r.vol.flags.unlist.as_ref();
    let mut out = listing.entries;
    out.retain(|e| {
        if (e.name.starts_with('.') && !show_dots) || e.name.starts_with(fp_vfs::STAGING_PREFIX) {
            return false;
        }
        let Some(p) = unlist else { return true };
        let rel = match (r.rem.as_str(), e.is_dir) {
            ("", true) => format!("{}/", e.name),
            ("", false) => e.name.clone(),
            (rem, true) => format!("{rem}/{}/", e.name),
            (rem, false) => format!("{rem}/{}", e.name),
        };
        !p.0.is_match(&rel)
    });
    out
}

fn read_dir(r: &Resolved, listing: fp_vfs::Listing, show_dots: bool) -> (Vec<Entry>, Vec<Entry>) {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for e in filter_visible(r, listing, show_dots) {
        let entry = Entry::new(&e.name, e.is_dir, if e.is_dir { 0 } else { e.len }, e.mtime);
        if e.is_dir {
            dirs.push(entry)
        } else {
            files.push(entry)
        }
    }
    (dirs, files)
}

/// `?tree=<top>`: the subfolders of `top`, and recursively of each folder on the way down to
/// the requested path: `{"a": [names], "k<name>": {...}}` (upstream's format).
/// Recursion (and serde_json) at most this deep; `VPath` allows far deeper, and a stack overflow
/// would take the runtime down.
const MAX_TREE_DEPTH: usize = 128;

pub fn tree(ctx: &Ctx) -> Result<serde_json::Value, ApiError> {
    let mut top = VPath::parse(ctx.query.get("tree").unwrap_or(""))
        .map_err(|_| ApiError::BadRequest("bad tree"))?;
    if ctx.in_share() {
        // A share is its own top: walking from the server root would list every mount name the
        // visitor's anonymous identity can see, across the login boundary.
        let (key, _) = ctx
            .snap
            .vfs
            .share_part(&ctx.vpath)
            .ok_or(ApiError::NotFound)?;
        let root = ctx
            .snap
            .vfs
            .share_prefix()
            .ok_or(ApiError::NotFound)?
            .join(key)
            .map_err(|_| ApiError::NotFound)?;
        if top.strip_prefix(&root).is_none() {
            top = root;
        }
    }
    let target = ctx
        .vpath
        .strip_prefix(&top)
        .ok_or(ApiError::BadRequest("tree is not above the path"))?;
    let segs: Vec<&str> = target.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() > MAX_TREE_DEPTH {
        return Err(ApiError::BadRequest("tree is too deep"));
    }
    let dots = ctx.query.has("dots");
    Ok(tree_level(&ctx.snap.vfs, &ctx.id, &top, &segs, dots))
}

fn tree_level(
    vfs: &Vfs,
    id: &Identity,
    at: &VPath,
    down: &[&str],
    dots: bool,
) -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    let excl = down.first().copied();
    if let Some(first) = excl
        && let Ok(next) = at.join(first)
    {
        obj.insert(
            format!("k{}", quotep(first)),
            tree_level(vfs, id, &next, &down[1..], dots),
        );
    }
    let mut names: Vec<String> = Vec::new();
    if let Ok(r) = vfs.resolve(at, id, Perms::READ)
        && let Ok(l) = r.list()
    {
        let show_dots = dots && r.perms.contains(Perms::DOT);
        names.extend(
            l.entries
                .into_iter()
                .filter(|e| e.is_dir && (show_dots || !e.name.starts_with('.')))
                .map(|e| e.name),
        );
    }
    names.extend(vfs.mount_children(at, id).into_keys());
    names.sort();
    names.dedup();
    let a: Vec<serde_json::Value> = names
        .into_iter()
        .filter(|n| Some(n.as_str()) != excl)
        .map(|n| quotep(&n).into())
        .collect();
    obj.insert("a".into(), a.into());
    obj.into()
}

/// Minimal HTML listing (`?b=u`): tools scrape its `<a href>`s.
pub fn basic_html(ctx: &Ctx, ls: &Ls) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let mut h = format!(
        "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{t}</title></head><body>\n<h1>{t}</h1>\n<table>\n",
        t = esc(&ctx.vpath.to_string())
    );
    if !ctx.vpath.is_root() {
        h.push_str("<tr><td><a href=\"../\">../</a></td><td></td><td></td></tr>\n");
    }
    for e in ls.dirs.iter().chain(&ls.files) {
        let shown = if e.href.ends_with('/') {
            format!("{}/", e.name)
        } else {
            e.name.clone()
        };
        h.push_str(&format!(
            "<tr><td><a href=\"{}\">{}</a></td><td>{}</td><td>{}</td></tr>\n",
            esc(&e.href),
            esc(&shown),
            e.sz,
            esc(&e.dt)
        ));
    }
    h.push_str("</table>\n</body></html>\n");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_disposition_has_an_ascii_fallback() {
        assert_eq!(
            attachment_disposition("réport 1.txt"),
            "attachment; filename=\"r_port_1.txt\"; filename*=UTF-8''r%C3%A9port%201.txt"
        );
    }

    #[test]
    fn quotep_matches_upstream() {
        assert_eq!(quotep("a b&c/ü~_.-"), "a%20b%26c/%C3%BC~_.-");
        assert_eq!(quotep("100%"), "100%25");
    }

    #[test]
    fn ext_like_upstream() {
        assert_eq!(ext_of("a.tar.gz"), "gz");
        assert_eq!(ext_of("README"), "%");
        assert_eq!(ext_of("x.<b>"), "@b@");
    }
}
