//! fp-vfs: the volume tree, permission checks, and `resolve()` — the single containment primitive
//! every file access goes through.
//!
//! Design (vs upstream's `VFS`):
//! - A [`Vfs`] is an immutable snapshot built from a [`fp_config::Config`]; reloading builds a new
//!   one (held in an `ArcSwap` by the server).
//! - Permissions are computed per request from the [`Identity`] (user + groups) against the
//!   volume's rules. Upstream pre-expands groups into per-user sets at load time and has to
//!   re-parse the config whenever an IdP user appears; here nothing changes at login.
//! - [`Vfs::resolve`] returns a [`Resolved`] that is the only way to touch the filesystem. Its
//!   opens go through `cap-std`, which resolves every path *beneath* the volume root in the
//!   kernel (`openat2(RESOLVE_BENEATH)`, with a checked fallback): `..` and symlinks may move
//!   around inside the volume but never out of it. Upstream does a userspace `realpath` + prefix
//!   check that is opt-in and racy (a symlink swapped between check and open escapes).
//! - Not-allowed and not-there look the same ([`VfsError::NotFound`]) unless the identity has
//!   *some* permission on the volume, so private volumes (`/log`, `/.deploy`) cannot be probed.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use cap_std::ambient_authority;
use cap_std::fs::Dir;
use sha2::{Digest, Sha256};

pub use fp_config::{
    AccessRule, Containment, Effect, GroupName, Perms, Principal, SizeRange, UploadLimits,
    UserName, VPath, VolFlags, Window,
};

/// Folders the server downloads into before a file gets its place start with this. They are
/// never listed or indexed.
pub const STAGING_PREFIX: &str = ".fileparty-dl-";

/// Who is asking. Produced by fp-auth; `user == None` is anonymous.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub user: Option<UserName>,
    /// Config groups plus IdP-header groups.
    pub groups: BTreeSet<GroupName>,
    /// A password-protected share this request unlocked (its password was presented).
    pub share: Option<ShareKey>,
    /// An API token's limits (fp-auth `tokens`): the owner's permissions narrowed to these.
    pub scope: Option<Arc<Scope>>,
}

/// What an API token may do: at most `perms`, and only at or below `paths` (virtual paths;
/// empty = everywhere). Applied on top of the owner's own permissions, so a token never has
/// more than its owner has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub perms: Perms,
    pub paths: Vec<VPath>,
}

impl Scope {
    /// Whether `vp` is at or below one of the token's folders.
    pub fn allows(&self, vp: &VPath) -> bool {
        self.paths.is_empty() || self.paths.iter().any(|p| within(vp.as_str(), p.as_str()))
    }
}

/// `path` equals `top` or lies below it (segment-wise; `""` is the root).
fn within(path: &str, top: &str) -> bool {
    top.is_empty() || path == top || path.strip_prefix(top).is_some_and(|r| r.starts_with('/'))
}

impl Identity {
    pub const ANONYMOUS: Identity = Identity {
        user: None,
        groups: BTreeSet::new(),
        share: None,
        scope: None,
    };

    fn matches(&self, p: &Principal) -> bool {
        match p {
            Principal::Everyone => true,
            Principal::AnyUser => self.user.is_some(),
            Principal::User(u) => self.user.as_ref() == Some(u),
            Principal::Group(g) => self.groups.contains(g),
        }
    }
}

#[derive(Debug)]
pub struct Volume {
    pub vpath: VPath,
    pub root: PathBuf,
    pub rules: Vec<AccessRule>,
    pub flags: VolFlags,
    /// Where the volume's index (and later thumbnails) live; see [`hist_dir`].
    pub hist: PathBuf,
    /// Server-state folders lying inside this volume's root, relative to it: its own `hist`
    /// (the default `.hist`), and also the global `hist` folder and *other* volumes' `hist`
    /// folders when the config puts them below this root. They hold the indexes (every name,
    /// uploader IPs), password and share-password hashes (`fileparty-chpw.json`, `fileparty-shares.db`) and
    /// WOPI sessions, so they are refused to every identity, left out of listings, and not indexed.
    pub state_rels: Vec<String>,
}

/// Where a volume's server state lives:
/// - the volume's own `hist` flag: that folder;
/// - else global `hist`: `<hist>/<last root component>-<hash of the root>`, so volumes never
///   collide and two volumes over one folder share it;
/// - else `<volume root>/.hist`.
pub fn hist_dir(root: &Path, vol_hist: Option<&Path>, global_hist: Option<&Path>) -> PathBuf {
    if let Some(h) = vol_hist {
        return h.to_owned();
    }
    let Some(base) = global_hist else {
        return root.join(".hist");
    };
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into())
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    base.join(format!("{name}-{hex}"))
}

impl Volume {
    /// Is `rel` (relative to the root) a server-state folder or inside one (see `state_rels`)?
    pub fn is_hist(&self, rel: &str) -> bool {
        self.state_rels.iter().any(|h| {
            rel.strip_prefix(h.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    /// A location in this volume for server-side work (finishing an upload, the dedup copy
    /// source), with no permission of its own: the caller has authorised the request already.
    /// `rel` must be normalised (as stored in the index); anything else is refused.
    pub fn locate(self: &Arc<Self>, rel: &str) -> Result<Resolved, VfsError> {
        let ok = VPath::parse(rel).is_ok_and(|v| v.as_str() == rel);
        if !ok || self.is_hist(rel) {
            return Err(VfsError::NotFound);
        }
        Ok(Resolved {
            vol: self.clone(),
            rem: RelPath(rel.to_owned()),
            perms: Perms::empty(),
            view: None,
        })
    }

    /// The union of every allow rule that applies to `id`, minus its deny rules.
    pub fn perms(&self, id: &Identity) -> Perms {
        let (mut allow, mut deny) = (Perms::empty(), Perms::empty());
        for r in self.rules.iter().filter(|r| id.matches(&r.principal)) {
            match r.effect {
                Effect::Allow => allow |= r.perms,
                Effect::Deny => deny |= r.perms,
            }
        }
        (allow & !deny) & id.scope.as_ref().map_or(Perms::all(), |s| s.perms)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VfsError {
    /// Missing, or hidden from this identity (no permission at all on the volume, or a dotfile
    /// without `.`). Deliberately indistinguishable.
    #[error("not found")]
    NotFound,
    /// The identity may see the volume but lacks `needed`.
    #[error("missing permission {needed:?}")]
    Forbidden { needed: Perms },
    /// `/<shr>/<key>/…` with no usable share behind the key: never existed, expired, removed, or
    /// its source is gone. One answer for all, so keys cannot be probed for which one it was.
    #[error("no such share")]
    ShareGone,
    /// The share exists and needs its password, which this identity has not given.
    #[error("share password required")]
    ShareLocked,
}

/// What a virtual path refers to.
#[derive(Debug)]
pub enum Node<'a> {
    /// Inside a volume; `rem` is relative to its root (`""` = the root itself).
    Volume { vol: &'a Arc<Volume>, rem: RelPath },
    /// Above all volumes covering it (no root volume): only mount points can be listed.
    Virtual,
}

/// A path relative to a volume root: `/`-separated normal segments, never `..` or absolute.
/// Only built from a [`VPath`] suffix, which is already normalised.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelPath(String);

impl RelPath {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    fn fs_path(&self) -> &Path {
        Path::new(if self.0.is_empty() { "." } else { &self.0 })
    }
    pub fn has_dot_segment(&self) -> bool {
        self.0.split('/').any(|s| s.starts_with('.'))
    }
}

/// The folders of `state` that lie strictly inside `root`, relative to it (deduplicated; a
/// folder equal to the root, or a non-UTF-8 path, is not listed: the root cannot be hidden).
/// Lexical, like the paths in the config: a state folder reached only through a symlink is not
/// detected.
fn state_inside(root: &Path, state: &[&Path]) -> Vec<String> {
    let mut out: Vec<String> = state
        .iter()
        .filter_map(|s| s.strip_prefix(root).ok()?.to_str())
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The immutable volume tree.
#[derive(Debug)]
pub struct Vfs {
    /// Sorted by vpath, deepest first, so the first prefix match is the owning volume.
    volumes: Vec<Arc<Volume>>,
    /// The share prefix (`shr`), if shares are on.
    share_prefix: Option<VPath>,
    shares: Arc<Shares>,
    /// Config groups, for checking a share owner who is not the one asking.
    groups: BTreeMap<GroupName, BTreeSet<UserName>>,
    /// Which account names exist, for identities stored at rest ([`Vfs::stored_identity`]).
    known_users: KnownUsers,
}

/// Which user names are accounts, for an identity that was stored (a share's owner, an office
/// session) rather than authenticated just now.
#[derive(Debug)]
enum KnownUsers {
    /// An IdP header is configured: any name the proxy sends is an account (upstream too), so a
    /// stored name cannot be checked against a list.
    Any,
    /// Only the `[accounts]`: a name that is no longer one holds nothing, even where a rule
    /// grants `@acct` (upstream expands `@acct` to the configured accounts).
    Listed(BTreeSet<UserName>),
}

impl Vfs {
    pub fn new(cfg: &fp_config::Config) -> Vfs {
        let hists: Vec<PathBuf> = cfg
            .volumes
            .iter()
            .map(|v| hist_dir(&v.path, v.flags.hist.as_deref(), cfg.global.hist.as_deref()))
            .collect();
        // every server-state folder, wherever the config puts it
        let mut state: Vec<PathBuf> = hists.clone();
        state.extend(cfg.global.hist.iter().cloned());
        // A custom share/chpw store sits next to its `-wal`/`-shm` siblings: hide the folder
        // holding it, not just the file. The defaults live in the hist dir (already listed).
        for f in [
            cfg.global.share_db.as_deref(),
            cfg.global.chpw.db.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(dir) = f.parent().filter(|p| !p.as_os_str().is_empty()) {
                state.push(dir.to_path_buf());
            }
        }
        let state: Vec<&Path> = state.iter().map(PathBuf::as_path).collect();
        let mut volumes: Vec<Arc<Volume>> = cfg
            .volumes
            .iter()
            .zip(hists.iter())
            .map(|(v, hist)| {
                let state_rels = state_inside(&v.path, &state);
                Arc::new(Volume {
                    vpath: v.vpath.clone(),
                    root: v.path.clone(),
                    rules: v.rules.clone(),
                    flags: v.flags.clone(),
                    hist: hist.clone(),
                    state_rels,
                })
            })
            .collect();
        volumes.sort_by_key(|v| std::cmp::Reverse(v.vpath.segments().count()));
        Vfs {
            volumes,
            share_prefix: cfg.global.shares.clone(),
            shares: Shares::new(),
            groups: cfg.groups.clone(),
            known_users: if cfg.global.idp.user_headers.is_empty() {
                KnownUsers::Listed(cfg.accounts.iter().map(|a| a.name.clone()).collect())
            } else {
                KnownUsers::Any
            },
        }
    }

    /// Use the server's live share table (it outlives snapshots).
    pub fn with_shares(mut self, shares: Arc<Shares>) -> Vfs {
        self.shares = shares;
        self
    }

    pub fn shares(&self) -> &Arc<Shares> {
        &self.shares
    }

    pub fn share_prefix(&self) -> Option<&VPath> {
        self.share_prefix.as_ref()
    }

    /// `vp` under the share prefix → (key, path inside the share). `Some(("", _))` for the prefix
    /// itself.
    pub fn share_part<'v>(&self, vp: &'v VPath) -> Option<(&'v str, &'v str)> {
        let rest = vp.strip_prefix(self.share_prefix.as_ref()?)?;
        Some(rest.split_once('/').unwrap_or((rest, "")))
    }

    pub fn volumes(&self) -> impl Iterator<Item = &Arc<Volume>> {
        self.volumes.iter()
    }

    /// `vp` lies above every volume (only mount points to show). A share path never does: it
    /// resolves into its source even when no volume is mounted at `/`.
    pub fn above_volumes(&self, vp: &VPath) -> bool {
        self.share_part(vp).is_none() && matches!(self.lookup(vp), Node::Virtual)
    }

    /// The volume owning `vp` (longest mount-point prefix), without any permission check.
    pub fn lookup(&self, vp: &VPath) -> Node<'_> {
        for vol in &self.volumes {
            if let Some(rest) = vp.strip_prefix(&vol.vpath) {
                return Node::Volume {
                    vol,
                    rem: RelPath(rest.to_owned()),
                };
            }
        }
        Node::Virtual
    }

    /// Resolve `vp` for `id`, requiring every permission in `need` (`Perms::empty()` = "any").
    pub fn resolve(&self, vp: &VPath, id: &Identity, need: Perms) -> Result<Resolved, VfsError> {
        // a token limited to some folders sees nothing else (not even that the rest exists)
        if id.scope.as_ref().is_some_and(|s| !s.allows(vp)) {
            return Err(VfsError::NotFound);
        }
        if let Some((key, inner)) = self.share_part(vp) {
            return self.resolve_share(key, inner, id, need);
        }
        let Node::Volume { vol, rem } = self.lookup(vp) else {
            return Err(VfsError::NotFound);
        };
        let have = vol.perms(id);
        if have.is_empty()
            || (rem.has_dot_segment() && !have.contains(Perms::DOT))
            || vol.is_hist(&rem.0)
        {
            return Err(VfsError::NotFound);
        }
        if !have.contains(need) {
            return Err(VfsError::Forbidden {
                needed: need - have,
            });
        }
        Ok(Resolved {
            vol: vol.clone(),
            rem,
            perms: have,
            view: None,
        })
    }

    /// `/<shr>/<key>/<inner>`. Missing, expired and orphaned (the owner lost a granted permission
    /// on the source, or the source is gone) all look the same: [`VfsError::ShareGone`]. A share
    /// waiting for its password is [`VfsError::ShareLocked`].
    fn resolve_share(
        &self,
        key: &str,
        inner: &str,
        id: &Identity,
        need: Perms,
    ) -> Result<Resolved, VfsError> {
        let share = self.shares.get(key).ok_or(VfsError::ShareGone)?;
        // a share of a share would resolve recursively (and could loop): never valid
        if share.expired(now()) || self.share_part(&share.src).is_some() {
            return Err(VfsError::ShareGone);
        }
        let have = share.perms_for(id);
        if have.is_empty() {
            return Err(VfsError::ShareLocked);
        }
        // the source, as its owner sees it now
        let src = self
            .resolve(
                &share.src,
                &self.owner_identity(&share).ok_or(VfsError::ShareGone)?,
                share.perms,
            )
            .map_err(|_| VfsError::ShareGone)?;
        let view = View {
            key: share.key.clone(),
            mount: self
                .share_prefix
                .as_ref()
                .ok_or(VfsError::NotFound)?
                .join(share.key.as_str())
                .map_err(|_| VfsError::NotFound)?,
            jail: src.rem.clone(),
            files: share.files.clone(),
            hidden: self
                .volumes
                .iter()
                .filter(|v| !Arc::ptr_eq(v, &src.vol))
                .filter_map(|v| v.vpath.strip_prefix(&share.src).filter(|r| !r.is_empty()))
                .map(|r| join_rel(src.rem.as_str(), r))
                .collect(),
        };
        // inner: normalised already (a VPath suffix)
        let first = inner.split('/').next().unwrap_or("");
        let file_ok = match &view.files {
            None => true,
            Some(f) => inner.is_empty() || (f.contains(inner) && !inner.contains('/')),
        };
        let rem = RelPath(join_rel(src.rem.as_str(), inner));
        if !file_ok
            || (RelPath(inner.to_owned()).has_dot_segment() && !have.contains(Perms::DOT))
            || src.vol.is_hist(&rem.0)
            || (!first.is_empty() && self.mounted_below(&share.src, inner))
        {
            return Err(VfsError::NotFound);
        }
        if !have.contains(need) {
            return Err(VfsError::Forbidden {
                needed: need - have,
            });
        }
        Ok(Resolved {
            vol: src.vol,
            rem,
            perms: have,
            view: Some(Arc::new(view)),
        })
    }

    /// Where whole-server queries (search, `?ups`, `?ru`) look for a request at `at`: inside a
    /// share, that share's root only (paths in share space, the share's permissions); elsewhere
    /// the root of every volume where `id` has `need`.
    pub fn scopes(&self, at: &VPath, id: &Identity, need: Perms) -> Vec<Resolved> {
        if let Some((key, _)) = self.share_part(at) {
            let root = self
                .share_prefix
                .as_ref()
                .and_then(|p| p.join(key).ok())
                .and_then(|vp| self.resolve(&vp, id, need).ok());
            return root.into_iter().collect();
        }
        self.volumes
            .iter()
            // a folder-limited token searches the volumes inside its folders only
            .filter(|v| id.scope.as_ref().is_none_or(|s| s.allows(&v.vpath)))
            .filter_map(|v| {
                let perms = v.perms(id);
                (!perms.is_empty() && perms.contains(need)).then(|| Resolved {
                    vol: v.clone(),
                    rem: RelPath::default(),
                    perms,
                    view: None,
                })
            })
            .collect()
    }

    /// A share's owner as a requester, as the config sees them now; `None` once the owner is no
    /// longer an account (the share is then orphaned).
    pub fn owner_identity(&self, share: &Share) -> Option<Identity> {
        self.stored_identity(&share.owner, &share.owner_groups, None)
    }

    /// An identity stored at rest (a share's owner, an office editor session), rebuilt against
    /// the current config — the one rule for both, so neither outlives a config change:
    /// - `None` when `user` is no longer an account ([`KnownUsers`]);
    /// - groups the config defines are taken from the config *now* (stored ones are ignored, so
    ///   removing someone from a group takes effect at once); other stored groups came from the
    ///   IdP header and are kept (the header is not there to ask again).
    pub fn stored_identity(
        &self,
        user: &UserName,
        stored_groups: &BTreeSet<GroupName>,
        share: Option<ShareKey>,
    ) -> Option<Identity> {
        if let KnownUsers::Listed(names) = &self.known_users
            && !names.contains(user)
        {
            return None;
        }
        let idp = stored_groups
            .iter()
            .filter(|g| !self.groups.contains_key(*g));
        let live = self
            .groups
            .iter()
            .filter(|(_, m)| m.contains(user))
            .map(|(g, _)| g);
        Some(Identity {
            user: Some(user.clone()),
            groups: idp.chain(live).cloned().collect(),
            share,
            scope: None,
        })
    }

    /// Is `base/inner` (or a folder on the way to it) another volume's mount point? Shares do
    /// not show other volumes, at any depth (upstream blanks them only at a volume-root share).
    fn mounted_below(&self, base: &VPath, inner: &str) -> bool {
        let Ok(full) = base.join(inner) else {
            return true;
        };
        match (self.lookup(base), self.lookup(&full)) {
            (Node::Volume { vol: a, .. }, Node::Volume { vol: b, .. }) => !Arc::ptr_eq(a, b),
            _ => true,
        }
    }

    /// Does anything that is not plain content of `r`'s volume lie at or below `r`: another
    /// volume (by mount point, or by its root folder physically inside), or a hist folder?
    /// Recursive deletes and moves refuse such folders: they would act on files the caller's
    /// permissions on this volume say nothing about.
    pub fn has_volume_below(&self, r: &Resolved) -> bool {
        let here = r.ambient_path();
        let vp = if r.rem.as_str().is_empty() {
            r.vol.vpath.clone()
        } else {
            match r.vol.vpath.join(r.rem.as_str()) {
                Ok(v) => v,
                Err(_) => return true,
            }
        };
        self.volumes.iter().any(|v| {
            let mounted_below = !Arc::ptr_eq(v, &r.vol) && v.vpath.strip_prefix(&vp).is_some();
            let root_inside = !Arc::ptr_eq(v, &r.vol) && v.root.starts_with(&here);
            mounted_below || root_inside || v.hist.starts_with(&here)
        }) || r
            .vol
            .state_rels
            .iter()
            .any(|s| r.vol.root.join(s).starts_with(&here))
    }

    /// Mount points directly below `vp` that `id` may know about: volumes (or virtual folders
    /// leading to volumes) on which `id` has some permission. A dot-named mount point is listed
    /// only to identities with `.` on the volume behind it.
    pub fn mount_children(&self, vp: &VPath, id: &Identity) -> BTreeMap<String, Arc<Volume>> {
        let mut out = BTreeMap::new();
        for vol in &self.volumes {
            let Some(rest) = vol.vpath.strip_prefix(vp) else {
                continue;
            };
            let Some(first) = rest.split('/').next().filter(|s| !s.is_empty()) else {
                continue;
            };
            let perms = vol.perms(id);
            if perms.is_empty() || (first.starts_with('.') && !perms.contains(Perms::DOT)) {
                continue;
            }
            out.entry(first.to_owned()).or_insert_with(|| vol.clone());
        }
        out
    }
}

/// One directory entry, as `Resolved::list` reports it.
#[derive(Debug, Clone)]
pub struct EntryStat {
    pub name: String,
    pub is_dir: bool,
    /// The entry itself is a symlink (its metadata is the target's).
    pub is_symlink: bool,
    pub len: u64,
    pub mtime: SystemTime,
}

#[derive(Debug, Default)]
pub struct Listing {
    pub entries: Vec<EntryStat>,
    pub skipped: usize,
}

/// Which file operations an open is for (a subset of `OpenOptions`, mapped to both backends).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    Read,
    /// Create a new file; fails if it exists (uploads write here, then rename).
    CreateNew,
    /// Create or truncate.
    Overwrite,
}

/// A permission-checked location inside a volume. All filesystem access goes through here.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub vol: Arc<Volume>,
    pub rem: RelPath,
    /// Everything `id` may do here (for UI hints: can it write, delete, …).
    pub perms: Perms,
    /// Reached through a share: opens are jailed to the shared folder and paths shown to the
    /// client are in share space. `None`: the volume itself.
    pub view: Option<Arc<View>>,
}

impl Resolved {
    /// The jail (the volume root, or a share's folder) as a capability. Opened per call, not
    /// cached: a disk or FUSE mount that appears on top of the root after startup must be what
    /// we see. A share's folder is opened beneath the volume root, so a symlink there cannot
    /// move the jail out of the volume.
    fn root_dir(&self) -> io::Result<Dir> {
        let root = Dir::open_ambient_dir(&self.vol.root, ambient_authority())?;
        match &self.view {
            Some(v) if !v.jail.as_str().is_empty() => root.open_dir(v.jail.fs_path()),
            _ => Ok(root),
        }
    }

    /// The jail's absolute path (volume root, or a share's folder in it): what an absolute
    /// symlink must point under to be followed ([`abslink`]).
    fn jail_path(&self) -> PathBuf {
        match &self.view {
            Some(v) if !v.jail.as_str().is_empty() => self.vol.root.join(v.jail.fs_path()),
            _ => self.vol.root.clone(),
        }
    }

    /// The path to open, relative to [`Self::root_dir`].
    fn local(&self) -> &Path {
        let rem = self.rem.as_str();
        let inner = match &self.view {
            Some(v) => v.inner(rem).unwrap_or(rem),
            None => rem,
        };
        Path::new(if inner.is_empty() { "." } else { inner })
    }

    /// Shares are always contained, whatever the volume's `follow-symlinks` says.
    fn containment(&self) -> Containment {
        if self.view.is_some() {
            Containment::Beneath
        } else {
            self.vol.flags.containment
        }
    }

    /// This location as the client addresses it (no leading slash): the volume path, or the
    /// share path for a share.
    pub fn vpath(&self) -> String {
        self.vpath_of(self.rem.as_str()).unwrap_or_default()
    }

    /// A volume-relative path (an index row, an upload's folder) as the client addresses it;
    /// `None` if a share cannot see it (outside the jail, or not one of a file share's files).
    pub fn vpath_of(&self, rel: &str) -> Option<String> {
        match &self.view {
            None => Some(join_rel(self.vol.vpath.as_str(), rel)),
            Some(v) => {
                let inner = v.inner(rel)?;
                if !v.file_visible(inner.split('/').next().unwrap_or("")) {
                    return None;
                }
                Some(join_rel(v.mount.as_str(), inner))
            }
        }
    }

    /// Where this is on disk (volume root, a share's folder, the path inside). For *identity*
    /// only (WOPI file ids: one document however it was reached) — never open through it:
    /// opens go through the jail ([`Self::open`]).
    pub fn disk_path(&self) -> PathBuf {
        let mut p = self.vol.root.clone();
        if let Some(v) = &self.view
            && !v.jail.as_str().is_empty()
        {
            p.push(v.jail.fs_path());
        }
        p.push(self.local());
        p
    }

    /// Is this the top of what the client can reach (a volume root, or a share's root)?
    pub fn is_top(&self) -> bool {
        match &self.view {
            None => self.rem.as_str().is_empty(),
            Some(v) => self.rem == v.jail,
        }
    }

    pub fn open(&self, mode: OpenMode) -> io::Result<std::fs::File> {
        match self.containment() {
            Containment::Beneath => {
                let mut o = cap_std::fs::OpenOptions::new();
                match mode {
                    OpenMode::Read => o.read(true),
                    OpenMode::CreateNew => o.write(true).create_new(true),
                    OpenMode::Overwrite => o.write(true).create(true).truncate(true),
                };
                let root = self.root_dir()?;
                let f = abslink::with_abs_links(&root, &self.jail_path(), self.local(), |p| {
                    root.open_with(p, &o)
                })?;
                Ok(f.into_std())
            }
            Containment::FollowSymlinks => {
                let mut o = std::fs::OpenOptions::new();
                match mode {
                    OpenMode::Read => o.read(true),
                    OpenMode::CreateNew => o.write(true).create_new(true),
                    OpenMode::Overwrite => o.write(true).create(true).truncate(true),
                };
                o.open(self.ambient_path())
            }
        }
    }

    /// Metadata of the target (following symlinks, within the containment rules).
    pub fn metadata(&self) -> io::Result<std::fs::Metadata> {
        match self.containment() {
            // Opening also works for directories; the metadata is then the fd's, so what we
            // report is exactly what a following open would get.
            Containment::Beneath => self.open(OpenMode::Read)?.metadata(),
            Containment::FollowSymlinks => std::fs::metadata(self.ambient_path()),
        }
    }

    /// The directory itself as a capability (listings, and creating entries inside it).
    pub fn open_dir(&self) -> io::Result<Dir> {
        match self.containment() {
            Containment::Beneath => {
                let root = self.root_dir()?;
                let local = self.local();
                if local == Path::new(".") {
                    Ok(root)
                } else {
                    abslink::with_abs_links(&root, &self.jail_path(), local, |p| root.open_dir(p))
                }
            }
            Containment::FollowSymlinks => {
                Dir::open_ambient_dir(self.ambient_path(), ambient_authority())
            }
        }
    }

    /// Create this folder and any missing parents (inside the volume, like every other access).
    pub fn create_dir_all(&self) -> io::Result<()> {
        if self.is_top() {
            return Ok(());
        }
        let nf = self.vol.flags.new_files;
        let plain = nf.dir_mode.is_none() && nf.uid.is_none() && nf.gid.is_none();
        match self.containment() {
            Containment::Beneath if plain => self.root_dir()?.create_dir_all(self.local()),
            Containment::FollowSymlinks if plain => std::fs::create_dir_all(self.ambient_path()),
            // `chmod_d` / `uid` / `gid`: one level at a time, so exactly the folders made here
            // get the mode and owner (never one that already existed)
            // Walks down one folder handle at a time (cap-std keeps each inside the volume) and
            // opens a new folder relative to its parent with O_NOFOLLOW: a symlink swapped in
            // cannot redirect the chmod/chown. (cap-std's own directory handles are O_PATH,
            // which fchmod refuses.)
            Containment::Beneath => {
                let mut dir = self.root_dir()?;
                for part in self.local().components() {
                    let name = part.as_os_str();
                    match dir.create_dir(name) {
                        Ok(()) => {
                            use rustix::fs::{Mode, OFlags};
                            let fd = rustix::fs::openat(
                                &dir,
                                name,
                                OFlags::RDONLY
                                    | OFlags::DIRECTORY
                                    | OFlags::NOFOLLOW
                                    | OFlags::CLOEXEC,
                                Mode::empty(),
                            )?;
                            set_new_owner(&fd, nf.dir_mode, nf)?;
                        }
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e),
                    }
                    dir = dir.open_dir(name)?;
                }
                Ok(())
            }
            Containment::FollowSymlinks => {
                let mut cur = self.vol.root.clone();
                for part in self.rem.fs_path().components() {
                    cur.push(part);
                    match std::fs::create_dir(&cur) {
                        Ok(()) => set_new_owner(&std::fs::File::open(&cur)?, nf.dir_mode, nf)?,
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
        }
    }

    /// The parent folder and the last segment (`None` at the volume or share root).
    pub fn split_last(&self) -> Option<(Resolved, &str)> {
        let rem = self.rem.as_str();
        if self.is_top() {
            return None;
        }
        let (parent, name) = rem.rsplit_once('/').unwrap_or(("", rem));
        Some((
            Resolved {
                vol: self.vol.clone(),
                rem: RelPath(parent.to_owned()),
                perms: self.perms,
                view: self.view.clone(),
            },
            name,
        ))
    }

    /// The directory's entries with their (symlink-followed, contained) metadata. Entries that
    /// cannot be shown are counted in `skipped`, not returned: names that are not UTF-8, broken
    /// symlinks, and symlinks leading out of the volume (in `Beneath` mode).
    pub fn list(&self) -> io::Result<Listing> {
        let mut out = self.list_all()?;
        let rem = self.rem.as_str();
        out.entries.retain(|e| {
            let rel = if rem.is_empty() {
                e.name.clone()
            } else {
                format!("{rem}/{}", e.name)
            };
            !self.vol.is_hist(&rel) && self.share_shows(&rel, &e.name)
        });
        Ok(out)
    }

    /// Through a share: only a file share's files, and no other volume's mount point.
    fn share_shows(&self, rel: &str, name: &str) -> bool {
        let Some(v) = &self.view else { return true };
        let top = self.rem == v.jail;
        (!top || v.file_visible(name)) && !v.hidden.contains(rel)
    }

    fn list_all(&self) -> io::Result<Listing> {
        let mut out = Listing::default();
        match self.containment() {
            Containment::Beneath => {
                let dir = self.open_dir()?;
                // only for entries whose metadata failed: absolute links back into the jail
                let mut fallback: Option<(Dir, PathBuf)> = None;
                for e in dir.entries()? {
                    let e = e?;
                    let is_symlink = e.file_type().is_ok_and(|t| t.is_symlink());
                    let Ok(name) = e.file_name().into_string() else {
                        out.skipped += 1;
                        continue;
                    };
                    let md = dir.metadata(&name).or_else(|err| {
                        if !is_symlink {
                            return Err(err);
                        }
                        if fallback.is_none() {
                            fallback = Some((self.root_dir()?, self.jail_path()));
                        }
                        let (root, jail) = fallback.as_ref().expect("set above");
                        let local = self.local().join(&name);
                        abslink::with_abs_links(root, jail, &local, |p| root.metadata(p))
                            .map_err(|_| err)
                    });
                    match md {
                        Ok(m) => out.entries.push(EntryStat {
                            is_dir: m.is_dir(),
                            is_symlink,
                            len: m.len(),
                            mtime: m
                                .modified()
                                .map(|t| t.into_std())
                                .unwrap_or(SystemTime::UNIX_EPOCH),
                            name,
                        }),
                        Err(_) => out.skipped += 1,
                    }
                }
            }
            Containment::FollowSymlinks => {
                for e in std::fs::read_dir(self.ambient_path())? {
                    let e = e?;
                    let (Ok(name), Ok(m)) =
                        (e.file_name().into_string(), std::fs::metadata(e.path()))
                    else {
                        out.skipped += 1;
                        continue;
                    };
                    out.entries.push(EntryStat {
                        is_dir: m.is_dir(),
                        is_symlink: e.file_type().is_ok_and(|t| t.is_symlink()),
                        len: m.len(),
                        mtime: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                        name,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Only for the `follow-symlinks` opt-out and for logging; never open this in Beneath mode.
    pub fn ambient_path(&self) -> PathBuf {
        self.vol.root.join(self.rem.fs_path())
    }
}

mod abslink;
mod walk;
pub use walk::{WalkItem, Walker};

mod share;
pub use share::{GRANTABLE, Share, ShareKey, Shares, View, WeakKey};

/// `a/b` from `a` and `b`, either possibly empty.
pub fn join_rel(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_owned(),
        (_, true) => a.to_owned(),
        _ => format!("{a}/{b}"),
    }
}

/// Unix seconds.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(test)]
mod share_tests;
#[cfg(test)]
mod tests;

/// Give something an upload just created its configured mode and owner (`chmod_f`/`chmod_d`,
/// `uid`, `gid`), through its open fd (no path lookup a symlink swap could redirect). A chown
/// the server may not do (not root, no CAP_CHOWN) is an error the caller reports: silently
/// leaving files with the wrong owner would defeat the setting.
pub fn set_new_owner(
    fd: impl std::os::fd::AsFd,
    mode: Option<u32>,
    nf: fp_config::NewFiles,
) -> io::Result<()> {
    if let Some(m) = mode {
        rustix::fs::fchmod(&fd, rustix::fs::Mode::from_raw_mode(m))?;
    }
    if nf.uid.is_some() || nf.gid.is_some() {
        rustix::fs::fchown(
            &fd,
            nf.uid.map(rustix::fs::Uid::from_raw),
            nf.gid.map(rustix::fs::Gid::from_raw),
        )
        .map_err(|e| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("cannot give the new file uid/gid {:?}/{:?} ({e}): the server needs root or CAP_CHOWN for uid/gid", nf.uid, nf.gid),
            )
        })?;
    }
    Ok(())
}
