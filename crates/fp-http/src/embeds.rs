//! Folder documents embedded into a listing (upstream `_add_logues`): `logues` =
//! `[.prologue.html, .epilogue.html]` (raw HTML) and `readmes` = `[PREADME.md, README.md]`
//! (markdown, rendered by the client). Index 0 goes above the listing, 1 below; a logue wins
//! over the readme in the same slot.
//!
//! These files are written by whoever may upload into the folder, so the server sends them as
//! text and the clients must not trust them: the stock UI puts logues in a sandboxed iframe
//! (`sb_lg`), the native UI renders readmes with raw HTML escaped and logues in a sandboxed
//! iframe (see `web/src/lib/Readme.svelte`).
//!
//! Differences from upstream: only the default names (the `readmes`/`preadmes`/`prologues`/
//! `epilogues` volflags, `plainreadme`/`plainlogues` and `exp` expansion are not ported), and a
//! file over [`MAX_LEN`] is skipped instead of being sent inside every listing.

use fp_vfs::Resolved;

/// Bigger documents are skipped (a listing is fetched on every navigation).
pub const MAX_LEN: u64 = 1 << 20;

const PROLOGUES: &[&str] = &[".prologue.html"];
const EPILOGUES: &[&str] = &[".epilogue.html"];
const PREADMES: &[&str] = &["preadme.md", "PREADME.md"];
const READMES: &[&str] = &["readme.md", "README.md"];

#[derive(Default)]
pub struct Embeds {
    pub logues: [String; 2],
    pub readmes: [String; 2],
}

/// The documents of folder `r`. `names`: the folder's entry names when the viewer may list it
/// (then names match case-insensitively, like upstream); `None` = only the exact default names.
pub fn read(r: &Resolved, names: Option<&[String]>) -> Embeds {
    let flags = &r.vol.flags;
    let mut out = Embeds::default();
    let Ok(dir) = r.open_dir() else { return out };
    let find = |wanted: &[&str]| -> Option<String> {
        wanted.iter().find_map(|w| {
            match names {
                Some(ns) => ns.iter().find(|n| n.eq_ignore_ascii_case(w)).cloned(),
                None => Some((*w).to_owned()),
            }
            .and_then(|n| load(&dir, &n))
        })
    };
    if !flags.no_logues {
        for (n, w) in [PROLOGUES, EPILOGUES].into_iter().enumerate() {
            out.logues[n] = find(w).unwrap_or_default();
        }
    }
    if !flags.no_readme {
        for (n, w) in [PREADMES, READMES].into_iter().enumerate() {
            if out.logues[n].is_empty() {
                out.readmes[n] = find(w).unwrap_or_default();
            }
        }
    }
    out
}

/// A regular file's text (lossy UTF-8), or `None` when missing, not a file, or too big.
fn load(dir: &cap_std::fs::Dir, name: &str) -> Option<String> {
    let md = dir.metadata(name).ok()?;
    if !md.is_file() {
        return None;
    }
    if md.len() > MAX_LEN {
        tracing::info!("not embedding {name}: {} bytes (limit {MAX_LEN})", md.len());
        return None;
    }
    let bytes = dir.read(name).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
