<script>
  import {
    hasThumb,
    list, login, logout, unlockShare, AuthError, GatewayAuthError, authPortalUrl, authLogoutUrl, authInfo,
    archiveUrl, uploadFile, downloadSelection, downloadUrl,
    mkdir, rename, remove, move, copy, joinVpath, parentVpath, can, saveText, exists,
    search, humanSize, shareRoot, isShareBase, sniffText, canPreview,
    listUps, unpost, setPw, fileUrl, defaultRoot, findCopies,
    crumbs,
    listDownloads,
  } from "./lib/api.js";
  import { currentPath, go, onNavigate, pathUrl } from "./lib/route.js";
  import { openLayer } from "./lib/layers.js";
  import { tick, untrack } from "svelte";
  import AccountMenu from "./lib/AccountMenu.svelte";
  import PhoneTabs from "./lib/PhoneTabs.svelte";
  import Preview from "./lib/Preview.svelte";
  import { phone } from "./lib/phone.svelte.js";
  import Toolbar from "./lib/Toolbar.svelte";
  import Tree from "./lib/Tree.svelte";
  import FileGrid from "./lib/FileGrid.svelte";
  import FileList from "./lib/FileList.svelte";
  import Lightbox from "./lib/Lightbox.svelte";
  import ComicReader from "./lib/ComicReader.svelte";
  import Editor from "./lib/Editor.svelte";
  import OfficeFrame from "./lib/OfficeFrame.svelte";
  import PasswordPrompt from "./lib/PasswordPrompt.svelte";
  import SignIn from "./lib/SignIn.svelte";
  import Dialog from "./lib/Dialog.svelte";
  import ContextMenu from "./lib/ContextMenu.svelte";
  import FolderMenu from "./lib/FolderMenu.svelte";
  import Properties from "./lib/Properties.svelte";
  import Readme from "./lib/Readme.svelte";
  import SettingsDialog from "./lib/SettingsDialog.svelte";
  import BatchRename from "./lib/BatchRename.svelte";
  import SearchForm from "./lib/SearchForm.svelte";
  import { tagCompare } from "./lib/tagcols.js";
  import { STEP, nearEnd } from "./lib/progressive.js";
  import StatusBar from "./lib/StatusBar.svelte";
  import { settings, fileStamp, ownMenu, fmtTs } from "./lib/settings.svelte.js";
  import { chime } from "./lib/chime.js";
  import LifetimeBar from "./lib/LifetimeBar.svelte";
  import { plainError } from "./lib/errors.js";
  import UploadPanel from "./lib/UploadPanel.svelte";
  import FolderPicker from "./lib/FolderPicker.svelte";
  import UnpostPanel from "./lib/UnpostPanel.svelte";
  import ControlPanel from "./lib/ControlPanel.svelte";
  import Downloads from "./lib/Downloads.svelte";
  import ShareDialog from "./lib/ShareDialog.svelte";
  import Icon from "./lib/Icon.svelte";
  import Thumb from "./lib/Thumb.svelte";
  import FileIcon from "./lib/FileIcon.svelte";
  import PlayerBar from "./lib/PlayerBar.svelte";
  import { playTracks } from "./lib/player.svelte.js";
  import { copyText } from "./lib/copy.js";

  // ---- routing: the page's own path is the folder (lib/route.js) ------------
  function pathNow() {
    const p = currentPath();
    // `?root=` picks the folder a bare visit to / opens (kept per browser)
    if (p === "/" && defaultRoot() !== "/") {
      go(defaultRoot(), { replace: true });
      return defaultRoot();
    }
    return p.startsWith("/") ? p : "/";
  }

  // The server hands the app what the stock pages used to answer: a browser opening `file?edit`
  // (the home dashboard's Notes widget), `?h` (control panel) or `?shares`. Open that view,
  // then drop the query from the address.
  const startQ = new URLSearchParams(location.search);
  const startEdit = startQ.has("edit") || startQ.has("edit2");
  const startCpanel = startQ.has("h") ? "overview" : startQ.has("shares") ? "shares" : null;
  let pendingEditName = null;
  let startPath = pathNow();
  if (startEdit && !startPath.endsWith("/")) {
    pendingEditName = startPath.split("/").pop();
    startPath = parentVpath(startPath).replace(/\/?$/, "/");
  }
  const startDownloads = startQ.has("downloads");
  if (startEdit || startCpanel || startDownloads) history.replaceState(null, "", pathUrl(startPath));
  let vpath = $state(startPath);
  let loading = $state(true);
  let error = $state("");
  let needPw = $state(false);
  let needLogin = $state(false);
  // the auth gateway (Authelia) bounced the request: only its portal can sign in
  let gatewayLogin = $state(false);
  // the header's "log in" while a folder is shown (anonymous browsing that may sign in)
  let signInOpen = $state(false);
  // how the server signs people in and how we are signed in (`?h&j` auth); null = unknown
  let auth = $state(null);
  authInfo().then((a) => (auth = a));
  let pwError = $state("");
  let denied = $state(false); // 403 while already logged in (≠ needs login)
  let lastAcct = $state(null); // last known copyparty account name

  // raw: a listing is replaced, never edited in place, and wrapping each of a big folder's
  // entries in a proxy cost more than sorting them
  let listing = $state.raw(null);
  // shares we've already auto-enabled dotfiles for once; persisted so a
  // refresh respects the user's later choice to turn them off (otherwise
  // every reload re-triggers the auto-enable and overrides the storage)
  const SHARE_DOTS_KEY = "cpp-share-dots-seen";
  const loadShareDotsSeen = () => {
    try {
      const a = JSON.parse(localStorage.getItem(SHARE_DOTS_KEY));
      return new Set(Array.isArray(a) ? a : []);
    } catch {
      return new Set();
    }
  };
  let shareDotsSeen = loadShareDotsSeen();
  const markShareDotsSeen = (sr) => {
    shareDotsSeen.add(sr);
    try {
      localStorage.setItem(SHARE_DOTS_KEY, JSON.stringify([...shareDotsSeen]));
    } catch {}
  };
  let sort = $state(((() => {
    try {
      const s = JSON.parse(localStorage.getItem("cpp-sort"));
      if (s && typeof s.key === "string" && (s.dir === 1 || s.dir === -1)) return s;
    } catch {}
    return { key: "name", dir: 1 };
  })())); // key: name|sz|ts|tag:<key>, dir: 1|-1

  // previews / editor
  // The lightbox holds the file by its path, not its position: a position goes stale the
  // moment the listing changes (an upload landing above the open video switched to another
  // file). The index is derived for the lightbox; a file that leaves the listing
  // (deleted, moved) closes it.
  let previewPath = $state(null);
  let comicEntry = $state(null);
  let editEntry = $state(null);
  let officeEntry = $state(null); // office document open in the WOPI editor
  let editorViewer = $state(false);

  // when a hash points at a FILE, we list its parent and open this name
  let pendingPreviewName = null;

  // multi-select
  let selected = $state(new Set()); // of vpath strings
  let lastClickedIndex = -1;

  // keyboard cursor
  let cursor = $state(-1); // index into `entries`
  let cursorAnchor = -1; // shift-selection anchor

  // upload queue (toolbar buttons + drag-and-drop, incl. whole folders)
  let uq = $state([]); // { id, file, dest, name, rel, status, pct, error }
  // uploads still running or waiting: leaving the page stops them, so it asks first (up2k can
  // resume a file added again, but nobody knows that from nothing)
  let uploadsBusy = $derived(uq.some((x) => x.status === "pending" || x.status === "uploading"));
  $effect(() => {
    if (!uploadsBusy) return;
    const ask = (ev) => {
      ev.preventDefault();
      ev.returnValue = "";
    };
    addEventListener("beforeunload", ask);
    return () => removeEventListener("beforeunload", ask);
  });
  let uqRunning = false;
  let treeTick = $state(0); // bump to make the folder tree re-list open nodes
  let lastLiveRefresh = 0;
  function liveRefresh() {
    if (Date.now() - lastLiveRefresh < 1500) return;
    lastLiveRefresh = Date.now();
    refresh();
    treeTick++;
  }
  let uqId = 0;
  const uqAbort = new Map(); // id -> AbortController for the in-flight upload
  let dragDepth = $state(0);

  // compact summary for the toolbar progress pill
  let upload = $derived.by(() => {
    const cur = uq.find((x) => x.status === "uploading");
    if (!cur) return null;
    const finished = uq.filter((x) => x.status === "done" || x.status === "error").length;
    return { name: cur.name, i: finished + 1, n: uq.length, pct: cur.pct };
  });

  // transient toast for operation results / errors
  let toast = $state(null);
  let toastTimer;
  function flash(msg, kind = "info") {
    if (/^[a-z]+[ :—]/.test(msg)) msg = msg[0].toUpperCase() + msg.slice(1);
    toast = { msg, kind };
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => (toast = null), kind === "error" ? 6000 : 3000);
  }

  $effect(() => {
    localStorage.setItem("cpp-sort", JSON.stringify(sort));
  });

  // react to navigation (browser back/forward + our own navigate())
  $effect(() => onNavigate((p) => (vpath = p)));

  // Back closes what is open on top (layers.js): one history entry while anything is, a viewer
  // or a dialog or menu (on a phone Back is how all of them are dismissed). The innermost one
  // closes (a dialog Back closes counts as cancelled); the editor asks first when it has
  // unsaved changes, and whatever stays open gets a new entry, so the next Back closes the next
  // thing rather than leaving the folder.
  let editorRef = $state(null);
  let viewerOpen = $derived(
    (previewIndex >= 0 && !!files[previewIndex]) || !!editEntry || !!comicEntry || !!officeEntry ||
      !!ctxMenu || !!folderMenu || !!dialog || !!picker || !!propsEntry || !!shareEntries ||
      showSettings || unpostOpen || cpanelOpen || downloadsOpen || !!batchRename || searchForm
  );
  function closeTopViewer() {
    // innermost first: menus, then dialogs (opened from a viewer or the listing), then panels
    if (ctxMenu) ctxMenu = null;
    else if (folderMenu) folderMenu = null;
    else if (dialog) dialogDone(null);
    else if (batchRename) batchDone(batchUndo.length || null);
    else if (picker) pickerDone(null);
    else if (propsEntry) propsEntry = null;
    else if (shareEntries) shareEntries = null;
    else if (searchForm) searchForm = false;
    else if (showSettings) showSettings = false;
    else if (unpostOpen) unpostOpen = false;
    else if (cpanelOpen) {
      cpanelOpen = false;
      cpanelTab = "overview";
    } else if (downloadsOpen) downloadsOpen = false;
    else if (editEntry) editorRef?.tryClose();
    else if (officeEntry) {
      officeEntry = null;
      refresh();
    } else if (comicEntry) comicEntry = null;
    else closePreview();
  }
  // the viewer closes on the photo last shown: the cursor goes there (and the grid scrolls to
  // it), so after stepping through twenty photos the listing is where you are, not where you
  // started
  function closePreview() {
    const e = files[previewIndex];
    previewPath = null;
    const i = e ? entries.indexOf(e) : -1;
    if (i >= 0) cursor = i;
  }
  $effect(() => {
    if (!viewerOpen) return;
    let release = openLayer(onBack);
    function onBack() {
      release = null;
      closeTopViewer();
      tick().then(() => {
        if (viewerOpen && !release) release = openLayer(onBack);
      });
    }
    return () => release?.();
  });
  // the Downloads page has an address: it survives a reload and can be bookmarked (closing it
  // goes back to the entry before, the folder's own)
  $effect(() => {
    if (downloadsOpen) tick().then(() => downloadsOpen && history.replaceState(history.state, "", pathUrl(vpath) + "?downloads"));
  });

  // leaving the page mid-upload: abort transfers and best-effort unpost the
  // partial files so they don't linger on the server
  $effect(() => {
    const onHide = () => {
      const live = uq.filter((x) => x.status === "uploading");
      if (!live.length) return;
      for (const ac of uqAbort.values()) ac.abort();
      // decoded paths, see listUps; each to its own share (the folder shown may be another by now)
      const byBase = new Map();
      for (const vp of live.map(upTarget)) byBase.set(upsBase(vp), [...(byBase.get(upsBase(vp)) || []), vp]);
      for (const [base, vps] of byBase) unpost(vps, base, true).catch(() => {}); // keepalive survives the page teardown
    };
    window.addEventListener("pagehide", onHide);
    return () => window.removeEventListener("pagehide", onHide);
  });

  // (re)load whenever vpath / dots changes; drop selection when leaving folder
  let prevFolder = ""; // the folder shown before this one (not reactive)
  let cursorTo = $state(null); // a vpath to put the cursor on once the listing has it
  let revealTo = null; // set by revealHit before navigating: cursor + selection go there (not reactive)
  let revealSel = false; // the pending cursorTo came from revealHit: select it as well
  $effect(() => {
    vpath;
    selected = new Set();
    lastClickedIndex = -1;
    cursor = -1;
    cursorAnchor = -1;
    // going up (Backspace, Back, a breadcrumb): the cursor goes on the folder we came out of,
    // as in a file manager, so the arrows carry on from there
    const trim = (v) => v.replace(/\/+$/, "");
    const from = untrack(() => prevFolder);
    const reveal = untrack(() => revealTo);
    revealTo = null;
    revealSel = !!reveal;
    cursorTo = reveal || (from && parentVpath(trim(from)) === (trim(vpath) || "/") ? trim(from) : null);
    prevFolder = vpath;
    load(vpath, settings.dots);
  });
  $effect(() => {
    if (!cursorTo) return;
    const i = entries.findIndex((e) => e.vpath === cursorTo);
    if (i >= 0) {
      cursor = i;
      // a search hit's "open containing folder": select it too, so it stands out
      if (revealSel) {
        selected = new Set([cursorTo]);
        lastClickedIndex = i;
        revealSel = false;
      }
      cursorTo = null;
    }
  });

  // refetch when the tab regains focus, plus a slow periodic poll while
  // visible — keeps the listing and tree fresh if someone else is touching
  // the same folder. throttled so thumbnails don't blink on hot tabs.
  $effect(() => {
    const FOCUS_GAP_MS = 5000;
    const POLL_MS = 15000;
    const maybe = () => {
      if (document.hidden || needPw || upload) return;
      if (Date.now() - lastLoadAt < FOCUS_GAP_MS) return;
      load(vpath, settings.dots);
      treeTick++;
    };
    const onFocus = () => maybe();
    const onVis = () => { if (!document.hidden) maybe(); };
    const timer = setInterval(maybe, POLL_MS);
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onVis);
    };
  });

  function refresh() {
    load(vpath, settings.dots);
    // make the sidebar re-list any expanded folders too, otherwise tree
    // and main view drift apart after rename / mkdir / delete / paste
    treeTick++;
  }

  // The open folder is read again every 15 s and at every focus. When nothing in it changed, the
  // old entries stay (the free space and the like are still taken from the new answer): new
  // objects would make every row of a big folder draw again.
  function keepSame(old, got) {
    const same = (a, b) =>
      a?.length === b?.length &&
      a.every((x, i) => {
        const y = b[i];
        return x.vpath === y.vpath && x.sz === y.sz && x.ts === y.ts && x.href === y.href && JSON.stringify(x.tags) === JSON.stringify(y.tags);
      });
    if (old && got && same(old.dirs, got.dirs) && same(old.files, got.files)) return { ...got, dirs: old.dirs, files: old.files };
    return got;
  }

  let lastLoadAt = 0;
  // Monotonic navigation token. Folder listings are fetched over the network,
  // and responses can arrive out of order — click A then B on a slow link and
  // A's reply may land last, leaving B's URL showing A's contents. Every write
  // below is gated on this load still being the newest one.
  let navSeq = 0;

  async function load(p, dots) {
    const seq = ++navSeq;
    const current = () => seq === navSeq;
    lastLoadAt = Date.now();
    error = "";
    needLogin = false;
    // `/share/` lists nothing by design (the server answers 404): say what it is instead
    if (isShareBase(p)) {
      listing = null;
      loading = false;
      error = `${p} is not a folder: share links look like ${p}<key>/ — open the link you were given`;
      return;
    }
    loading = true;
    try {
      const got = await list(p, { dots });
      if (!current()) return; // a newer navigation superseded this one
      listing = keepSame(untrack(() => listing), got);
      needPw = false;
      denied = false;
      if (listing.acct && listing.acct !== "*") lastAcct = listing.acct;
      // shares that grant "dot" should show hidden files by default; do it
      // once per share so toggling it off later sticks
      const sr = shareRoot(p);
      if (sr && !shareDotsSeen.has(sr) && listing.perms?.includes("dot") && !dots) {
        markShareDotsSeen(sr);
        settings.dots = true;
        const got2 = await list(p, { dots: true });
        if (!current()) return;
        listing = got2;
      }
      document.title = p === "/" ? "files" : p.replace(/\/+$/, "").split("/").pop();
      if (pendingEditName) {
        const name = pendingEditName;
        pendingEditName = null;
        const f = listing.files.find((x) => x.name === name);
        if (f) doEdit(f);
        else flash(`“${name}” is not in this folder (renamed, moved or deleted?)`, "error");
      }
      if (pendingPreviewName) {
        const name = pendingPreviewName;
        pendingPreviewName = null;
        const f = listing.files.find((x) => x.name === name);
        if (f) openEntry(f);   // a search hit opens like a click (office: the editor)
        // a link to a file that was renamed, moved or deleted: say so instead of showing the
        // folder with no word on why the file did not open
        else flash(`“${name}” is not in this folder (renamed, moved or deleted?)`, "error");
      }
    } catch (e) {
      // a superseded load must not clobber the newer one's error/auth state
      if (!current()) return;
      if (e instanceof GatewayAuthError) {
        // never bounce to the SSO portal automatically — offer it instead.
        // shares are password-only, so never surface SSO there.
        listing = null;
        if (shareRoot(p)) needPw = true;
        else { needLogin = true; gatewayLogin = true; }
      } else if (e instanceof AuthError) {
        // 401/403 from copyparty itself. Only assume "needs login" when we
        // are anonymous — a logged-in user simply lacks permission here.
        listing = null;
        if (lastAcct) {
          denied = true;
          error = `account "${lastAcct}" does not have access to ${p}`;
        } else if (shareRoot(p)) {
          // only shares use copyparty passwords — everything else is SSO
          needPw = true;
        } else {
          needLogin = true;
          gatewayLogin = false;
        }
      } else if (e.status === 404 && fileFallback(p)) {
        return; // moved to the parent folder; reload happens via effect
      } else {
        error = e.message || String(e);
      }
    } finally {
      // only the newest load owns the spinner; an older one finishing must not
      // clear it while the current request is still in flight
      if (current()) loading = false;
    }
  }

  // ?ls on a path that is actually a FILE (single-file share, direct link)
  // doesn't return a listing — show the parent folder and preview the file.
  function fileFallback(p) {
    const seg = p.replace(/\/+$/, "").split("/").pop() || "";
    if (!seg.includes(".") || pendingPreviewName) return false;
    pendingPreviewName = seg;
    go(parentVpath(p), { replace: true });
    return true;
  }

  function navigate(p) {
    if (!p.endsWith("/")) p += "/"; // folders only: their URL ends in a slash, as the server's
    if (p === vpath) refresh(); // same path: treat as refresh
    else go(p);
  }

  async function submitPw(pw) {
    pwError = "";
    const sr = shareRoot(vpath);
    if (sr) {
      // a share: the server answers with the share's unlock cookie (api.js unlockShare)
      const r = await unlockShare(sr, pw);
      if (!r.ok) {
        pwError = r.message;
        return;
      }
    } else if (!(await login(pw, "/"))) {
      pwError = "wrong password";
      return;
    }
    // re-attempt the listing; if it still fails the password lacked access
    try {
      listing = keepSame(untrack(() => listing), await list(vpath, { dots: settings.dots }));
      needPw = false;
      treeTick++; // the tree's root probe failed without the password; retry
    } catch (e) {
      pwError = e instanceof AuthError ? "wrong password" : e.message;
    }
  }

  // Signed in (the sign-in view): stay on this page, re-list it with the new identity.
  async function afterSignIn() {
    needLogin = false;
    signInOpen = false;
    denied = false;
    error = "";
    lastAcct = null;
    auth = await authInfo();
    refresh();
  }

  async function doLogout() {
    await logout();   // this browser's session on the server, and its cookie
    if (auth?.via === "idp") {
      // signed in by the auth gateway: only its portal can sign us out, or the next request
      // carries the identity straight back in
      location.href = authLogoutUrl();
      return;
    }
    lastAcct = null;
    auth = await authInfo();
    refresh();
  }

  // The header's "log in": our own form when the server has accounts, else the portal.
  function startSignIn() {
    if (auth && !auth.accounts && auth.idp) location.href = authPortalUrl();
    else signInOpen = true;
  }

  // ---- derived, sorted entries ---------------------------------------------
  // the listing's two lists on their own: a re-read that brought the same ones (keepSame)
  // sorts and draws nothing again
  let listedDirs = $derived(listing?.dirs);
  let listedFiles = $derived(listing?.files);
  let entries = $derived.by(() => {
    if (!listedDirs) return [];
    // one collator for the whole sort: localeCompare with options sets one up per comparison
    const names = new Intl.Collator(undefined, { numeric: settings.natural });
    const cmp = (a, b) => {
      if (settings.dirsFirst && a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      let r = 0;
      if (sort.key === "sz") r = (a.sz || 0) - (b.sz || 0);
      else if (sort.key === "ts") r = (a.ts || 0) - (b.ts || 0);
      else if (sort.key.startsWith("tag:")) r = tagCompare(a, b, sort.key.slice(4));
      else r = names.compare(String(a.name ?? ""), String(b.name ?? ""));
      return r * sort.dir;
    };
    return [...listedDirs, ...listedFiles].sort(cmp);
  });

  // text files open in the reader (Editor in viewer mode) and audio in the player bar, not
  // the lightbox
  let files = $derived(entries.filter((e) => !e.isDir && e.kind !== "text" && e.kind !== "audio"));
  // previewPath's position in the current list (see previewPath)
  let previewIndex = $derived(previewPath == null ? -1 : files.findIndex((f) => f.vpath === previewPath));
  let cursorV = $derived(entries[cursor]?.vpath ?? null);
  // search hits are selectable too; when results are shown we draw the
  // selection / bulk-action UI from them instead of the folder listing
  let activeEntries = $derived(searchRes?.hits || entries);
  let selectedEntries = $derived(activeEntries.filter((e) => selected.has(e.vpath)));

  // THE way an entry opens — click, Enter, the context menu and a search hit all come
  // here (they were four copies, and the search path skipped them: an office file
  // opened in an empty lightbox).
  function openEntry(entry) {
    if (entry.isDir) navigate(entry.vpath);
    else if (canPreview(entry)) openPreview(entry);
    else openUnknown(entry);
  }

  // unknown file type: sniff the first bytes — text opens in the reader,
  // real binaries download as before
  async function openUnknown(entry) {
    if (entry.kind === "office") {
      officeEntry = entry;
      return;
    }
    if (await sniffText(entry.vpath)) openPreview({ ...entry, kind: "text" });
    else window.location.href = downloadUrl(entry.vpath);
  }

  function openPreview(entry) {
    if (entry.kind === "audio") {
      // the folder's (or the search's) tracks, in on-screen order, from this one
      playTracks(activeEntries.filter((e) => !e.isDir && e.kind === "audio"), entry);
      return;
    }
    if (entry.kind === "comic") {
      comicEntry = entry;
      return;
    }
    if (entry.kind === "text") {
      editorViewer = true;
      editEntry = entry;
      return;
    }
    const i = files.findIndex((f) => f.vpath === entry.vpath);
    if (i >= 0) previewPath = files[i].vpath;
  }

  // ---- selection -------------------------------------------------------------
  // plain click opens; ctrl/cmd toggles; shift selects a range; the hover
  // checkbox always toggles.
  function onselect(entry, ev) {
    const pool = activeEntries;
    const i = pool.findIndex((x) => x.vpath === entry.vpath);
    const next = new Set(selected);
    if (ev?.shiftKey && lastClickedIndex >= 0) {
      const [a, b] = [Math.min(lastClickedIndex, i), Math.max(lastClickedIndex, i)];
      for (let k = a; k <= b; k++) next.add(pool[k].vpath);
    } else {
      if (next.has(entry.vpath)) next.delete(entry.vpath);
      else next.add(entry.vpath);
      lastClickedIndex = i;
    }
    selected = next;
  }
  // a phone selects by tapping once this is on ("Select" in the ⋯ sheet), or anything is selected
  let pickMode = $state(false);
  let picking = $derived(phone.on && (pickMode || selected.size > 0));
  function clearSelection() {
    selected = new Set();
    lastClickedIndex = -1;
    cursorAnchor = -1;
  }

  // ---- rubber-band drag selection (desktop file-explorer style) -----------
  // start a band on mousedown in empty content space; while dragging, any
  // grid card / list row that intersects the rect joins the selection.
  // ctrl/meta/shift while dragging is additive; plain drag replaces.
  let bandStart = $state(null); // viewport coords at mousedown
  let bandEnd = $state(null); // current pointer coords
  let bandActive = $state(false); // armed only after we move past a threshold
  let bandJustEnded = false; // suppresses the click immediately after a drag
  let bandBaseSel = null; // snapshot of selected at drag start (for additive)
  let bandAdditive = false;
  let bandNodes = null; // the rendered rows, resolved once per drag
  let bandFrame = 0; // one recalc per animation frame

  function onContentMouseDown(e) {
    if (e.button !== 0) return;
    if (e.pointerType && e.pointerType !== "mouse") return;
    // only start a rubber-band when the mouse lands on the bare listing
    // surface itself (the body / content wrappers, the grid container, or
    // an empty area of the list tbody). everything else — text inside a
    // readme, breadcrumbs, tree, dialogs, etc. — falls through so the
    // browser's native text selection still works.
    const t = e.target;
    const surface = t.matches?.(".body,.content,.grid,.list,.search-results,.sr-list")
      || (t.tagName === "TBODY" && t.closest(".list,.sr-list"));
    if (!surface) return;
    bandAdditive = e.ctrlKey || e.metaKey || e.shiftKey;
    bandBaseSel = bandAdditive ? new Set(selected) : null;
    bandStart = { x: e.clientX, y: e.clientY };
    bandEnd = { x: e.clientX, y: e.clientY };
    bandActive = false;
    // Snapshot the rows once: the layout does not change during a drag.
    bandNodes = searchRes
      ? [...document.querySelectorAll(".sr-list tbody tr")]
      : settings.view === "grid"
        ? [...document.querySelectorAll(".grid .card")]
        : [...document.querySelectorAll(".list tbody tr")];
    // suppress the browser's native text selection so the drag doesn't
    // smear "12 items · 3.4 GB" / breadcrumbs / filenames as we move
    e.preventDefault();
    window.getSelection?.()?.removeAllRanges?.();
  }

  $effect(() => {
    if (!bandStart) return;
    document.body.classList.add("banding");
    const move = (e) => {
      bandEnd = { x: e.clientX, y: e.clientY };
      if (!bandActive) {
        const dx = Math.abs(bandEnd.x - bandStart.x);
        const dy = Math.abs(bandEnd.y - bandStart.y);
        if (dx + dy < 5) return; // dead zone; lets plain clicks through
        bandActive = true;
        if (!bandAdditive) clearSelection();
      }
      recalcBand();
    };
    const up = () => {
      // Flush a pending frame before the endpoints are cleared, so the final drag position is
      // not lost when the mouse is released between frames.
      if (bandFrame) {
        cancelAnimationFrame(bandFrame);
        bandFrame = 0;
        recalcBandNow();
      }
      const wasActive = bandActive;
      bandStart = null;
      bandEnd = null;
      bandActive = false;
      bandBaseSel = null;
      bandNodes = null;
      if (bandFrame) cancelAnimationFrame(bandFrame);
      bandFrame = 0;
      // tell the trailing click on .content to ignore this mouseup so it
      // doesn't clear the selection we just built with the drag
      if (wasActive) bandJustEnded = true;
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    return () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      if (bandFrame) cancelAnimationFrame(bandFrame);
      bandFrame = 0;
      bandNodes = null;
      document.body.classList.remove("banding");
    };
  });

  function recalcBand() {
    if (bandFrame) return;
    bandFrame = requestAnimationFrame(() => {
      bandFrame = 0;
      recalcBandNow();
    });
  }

  function recalcBandNow() {
    if (!bandStart || !bandEnd) return;
    const x1 = Math.min(bandStart.x, bandEnd.x);
    const x2 = Math.max(bandStart.x, bandEnd.x);
    const y1 = Math.min(bandStart.y, bandEnd.y);
    const y2 = Math.max(bandStart.y, bandEnd.y);
    // The nodes were resolved once when the drag armed: querying 10k rows and their rects on
    // every mousemove was quadratic work.
    const next = bandAdditive ? new Set(bandBaseSel) : new Set();
    const pool = activeEntries;
    (bandNodes || []).forEach((node, i) => {
      const r = node.getBoundingClientRect();
      if (r.right < x1 || r.left > x2 || r.bottom < y1 || r.top > y2) return;
      const vp = pool[i]?.vpath;
      if (vp) next.add(vp);
    });
    // Only reassign when the set really changed: every card re-evaluates `class:selected`.
    if (next.size !== selected.size || [...next].some((v) => !selected.has(v))) selected = next;
  }

  // ---- keyboard navigation ---------------------------------------------------
  // where the cursor lands one line up or down (dir -1 / 1). The grid is one or two blocks,
  // folders above files (FileGrid), each with its own number of columns.
  function lineStep(dir) {
    if (settings.view !== "grid" || cursor < 0) return dir;
    const blocks = [...document.querySelectorAll(".grid")].map((el) => ({
      n: el.children.length,
      cols: getComputedStyle(el).gridTemplateColumns.split(" ").length || 1,
    }));
    let first = 0;
    for (const [i, { n, cols }] of blocks.entries()) {
      const at = cursor - first;
      if (at >= n) {
        first += n;
        continue;
      }
      const col = at % cols;
      if (dir > 0) {
        if (at + cols < n) return cols;
        const last = Math.floor((n - 1) / cols);
        if (Math.floor(at / cols) < last) return n - 1 - at; // the last line is shorter
        const next = blocks[i + 1];
        return next ? n - at + Math.min(col, next.cols - 1, next.n - 1) : 0;
      }
      if (at >= cols) return -cols;
      const prev = blocks[i - 1];
      if (!prev) return 0;
      const line = Math.floor((prev.n - 1) / prev.cols) * prev.cols;
      return first - prev.n + Math.min(line + col, prev.n - 1) - cursor;
    }
    return dir;
  }

  function navCursor(delta, ev, abs = null) {
    if (!entries.length) return;
    ev.preventDefault();
    const from = cursor < 0 ? 0 : cursor;
    const i = abs !== null
      ? abs
      : cursor < 0
        ? 0
        : Math.max(0, Math.min(entries.length - 1, cursor + delta));
    if (ev.shiftKey) {
      if (cursorAnchor < 0) cursorAnchor = from;
      const [a, b] = [Math.min(cursorAnchor, i), Math.max(cursorAnchor, i)];
      selected = new Set(entries.slice(a, b + 1).map((x) => x.vpath));
    } else {
      cursorAnchor = -1;
    }
    cursor = i;
  }

  function openCursor() {
    const c = entries[cursor];
    if (!c) return;
    openEntry(c);
  }
  let showSettings = $state(false);
  // upload lifetime picked in the LifetimeBar (seconds, 0 = the volume's own)
  let upLife = $state(0);

  // the queue finished while this tab was in the background: a system notification, if the
  // settings ask for one and the browser allowed it
  function notifyDone(done, errs) {
    if (!settings.notify || !document.hidden || !("Notification" in window)) return;
    if (Notification.permission !== "granted" || (!done && !errs)) return;
    try {
      new Notification(errs ? `${errs} upload${errs > 1 ? "s" : ""} failed` : "uploads finished", {
        body: `${done} file${done === 1 ? "" : "s"} uploaded`,
      });
    } catch {
      // some mobile browsers allow notifications only from a service worker
    }
  }

  function selectAll() {
    selected = new Set(activeEntries.map((e) => e.vpath));
  }
  // everything visible that is not selected now, and nothing that is (upstream "invert")
  function invertSelection() {
    selected = new Set(activeEntries.filter((e) => !selected.has(e.vpath)).map((e) => e.vpath));
  }

  // ---- clipboard: cut/copy/paste. localStorage + the `storage` event keep
  // already-open tabs synced, but a fresh load (F5) starts with an empty
  // clipboard — a stale cut lingering forever was confusing.
  const CLIP_KEY = "cpp-clip";
  function readClip() {
    try {
      const c = JSON.parse(localStorage.getItem(CLIP_KEY));
      return c?.items?.length ? c : null;
    } catch {
      return null;
    }
  }
  let clip = $state(null);
  $effect(() => {
    const onStorage = (ev) => {
      if (ev.key === CLIP_KEY) clip = readClip();
    };
    window.addEventListener("storage", onStorage);
    return () => window.removeEventListener("storage", onStorage);
  });
  function clearClip() {
    clip = null;
    localStorage.removeItem(CLIP_KEY);
    flash("clipboard cleared");
  }
  function toClip(op, entry) {
    const items = (entry ? [entry] : selectedEntries).map((e) => ({ vpath: e.vpath, name: e.name }));
    if (!items.length) return;
    clip = { op, items };
    localStorage.setItem(CLIP_KEY, JSON.stringify(clip));
    const what = items.length === 1 ? `“${items[0].name}”` : `${items.length} items`;
    flash(`${what} ${op === "cut" ? "cut" : "copied"} — paste anywhere (even another tab)`);
  }
  async function doPaste(dst = vpath) {
    const c = clip;
    if (!c?.items?.length) return;
    const norm = dst.replace(/\/+$/, "") || "/";
    const items = c.op === "cut" ? c.items.filter((it) => parentVpath(it.vpath) !== norm) : c.items;
    if (!items.length) {
      flash("already there", "info");
      return;
    }
    if (c.op === "cut") {
      clip = null;
      localStorage.removeItem(CLIP_KEY);
    }
    const fn = c.op === "cut" ? move : copy;
    const moved = [];
    await bulkOp(items, c.op === "cut" ? "moved" : "copied", async (e) => {
      await fn(e.vpath, joinVpath(norm, e.name));
      if (c.op === "cut") moved.push({ from: joinVpath(norm, e.name), to: e.vpath });
    });
    if (moved.length) pushUndo("move", moved);
    // what could not be moved is still cut, for another try or another folder (unless something
    // else was cut or copied meanwhile)
    const left = c.op === "cut" ? c.items.filter((it) => !moved.some((m) => m.to === it.vpath)) : [];
    if (left.length && moved.length < items.length && !clip) {
      clip = { op: "cut", items: left };
      localStorage.setItem(CLIP_KEY, JSON.stringify(clip));
    }
  }

  // ---- internal drag & drop (move into a folder, also across tabs) ----------
  function dragPayload(entry) {
    const items = selected.has(entry.vpath) ? selectedEntries : [entry];
    return JSON.stringify(items.map((e) => ({ vpath: e.vpath, name: e.name })));
  }
  async function dropMove(dstVpath, items) {
    const norm = dstVpath.replace(/\/+$/, "") || "/";
    items = items.filter((it) => parentVpath(it.vpath) !== norm && it.vpath !== norm);
    if (!items.length) return;
    const moved = [];
    await bulkOp(items, "moved", async (it) => {
      await move(it.vpath, joinVpath(norm, it.name));
      moved.push({ from: joinVpath(norm, it.name), to: it.vpath });
    });
    if (moved.length) pushUndo("move", moved);
  }

  // ---- uploads ---------------------------------------------------------------
  // remember what THIS browser uploaded; anonymous/share visitors can only
  // unpost by IP, so the local list is what lets us scope deletion to them
  const MYUPS_KEY = "cpp-myups";
  function myUps() {
    try {
      return JSON.parse(localStorage.getItem(MYUPS_KEY)) || [];
    } catch {
      return [];
    }
  }
  function recordMyUp(target) {
    const l = myUps().filter((x) => x.vpath !== target);
    l.push({ vpath: target, at: Date.now() });
    localStorage.setItem(MYUPS_KEY, JSON.stringify(l.slice(-500)));
  }
  const upTarget = (it) => (it.dest.endsWith("/") ? it.dest : it.dest + "/") + it.name;
  const upsBase = (at = vpath) => shareRoot(at) || "/";

  // a cancelled up2k upload leaves a partial file on the server; unpost it
  async function unpostPartial(it) {
    try {
      const target = upTarget(it);
      // inside a share `?ups` is refused (management): unpost the known path directly; the
      // server still checks it is this client's own unfinished upload
      if (shareRoot(target)) return void (await unpost([target], upsBase(target)));
      const { ups } = await listUps(it.name, upsBase(target));
      const hit = ups.find((u) => u.vpath === target);
      if (hit) await unpost([hit.vp], upsBase(target));
    } catch {}
  }

  function patchUp(id, p) {
    uq = uq.map((x) => (x.id === id ? { ...x, ...p } : x));
  }

  // items: [{ file, rel }] — rel is a path relative to the CURRENT folder
  // (from webkitRelativePath / directory drag); "" for plain files. up2k
  // handshakes auto-create the missing directories server-side.
  function enqueue(items) {
    const base = vpath.replace(/\/+$/, "");
    const add = items.map(({ file, rel }) => {
      const i = rel.lastIndexOf("/");
      const dir = i > 0 ? rel.slice(0, i) : "";
      return {
        id: ++uqId,
        file,
        name: file.name,
        rel,
        dest: dir ? base + "/" + dir : vpath,
        status: "pending",
        pct: 0,
        sz: file.size,
        sent: 0,
        started: 0,
        error: "",
        // the lifetime picked for this folder's volume when the file was added (0 = the volume's)
        life: listing?.cfg?.lifetime > 0 ? upLife : 0,
      };
    });
    if (!add.length) return;
    // settings: alphabetical by path (folders fill in name order), else as picked / dropped
    if (settings.uploadOrder === "az") {
      const coll = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
      add.sort((a, b) => coll.compare(a.rel || a.name, b.rel || b.name));
    }
    uq = [...uq, ...add];
    pump();
  }

  async function pump() {
    if (uqRunning) return;
    uqRunning = true;
    let authStop = false;
    const uploadOne = async (it) => {
      patchUp(it.id, { status: "uploading", phase: "hash", pct: 0, sent: 0, upTotal: it.sz, started: Date.now() });
      const ac = new AbortController();
      uqAbort.set(it.id, ac);
      try {
        let lastPhase = "hash";
        await uploadFile(it.dest, it.file, (done, total, phase) => {
          // Not a progress phase — a one-shot notice that up2k gave up and
          // this file is going over plain multipart instead. Record and return
          // so it never becomes `lastPhase` or resets the progress clock.
          if (phase.startsWith("fallback:")) {
            patchUp(it.id, { fellBack: phase.slice(9) || "up2k unavailable" });
            return;
          }
          if (phase !== lastPhase) {
            lastPhase = phase;
            // speed/eta only make sense per phase; restart the clock
            patchUp(it.id, { phase, started: Date.now(), sent: 0 });
          }
          patchUp(it.id, { sent: done, upTotal: total, pct: Math.round((done / total) * 100) });
        }, ac.signal, { replace: settings.overwrite, postMiB: settings.postMiB, life: it.life });
        patchUp(it.id, { status: "done", phase: lastPhase, pct: 100, sent: it.sz, upTotal: it.sz });
        recordMyUp(upTarget(it));
        liveRefresh();
      } catch (e) {
        if (e.name === "AbortError") {
          uq = uq.filter((x) => x.id !== it.id);
          flash(`cancelled "${it.name}"`);
          unpostPartial(it); // best effort; don't block the queue
        } else {
          patchUp(it.id, { status: "error", error: plainError(e) });
          if (e instanceof AuthError || e instanceof GatewayAuthError) {
            authStop = true;
            oops(e);
          }
        }
      } finally {
        uqAbort.delete(it.id);
      }
    };
    try {
      const worker = async () => {
        for (;;) {
          if (authStop) return;
          const it = uq.find((x) => x.status === "pending");
          if (!it) return;
          await uploadOne(it);
        }
      };
      // files sent at once (settings; hashing one overlaps sending another)
      const run = () => Promise.all(Array.from({ length: settings.uploadPar }, worker));
      // settings "one tab at a time": a Web Lock held while this tab's queue runs. Another
      // tab's queue waits for it; a tab that closes or crashes releases it by itself. A
      // browser without Web Locks uploads at once (the setting cannot be honoured there).
      if (settings.oneTab && navigator.locks?.request) {
        let waited = false;
        await navigator.locks.request("cpp-uploads", { ifAvailable: true }, async (lock) => {
          if (lock) return run();
          waited = true;
        });
        if (waited) {
          flash("waiting: another tab is uploading");
          await navigator.locks.request("cpp-uploads", run);
        }
      } else {
        await run();
      }
    } finally {
      uqRunning = false;
    }
    lastLiveRefresh = 0;
    liveRefresh();
    const errs = uq.filter((x) => x.status === "error").length;
    const done = uq.filter((x) => x.status === "done").length;
    if (done && !errs && !authStop) flash(`uploaded ${done} file${done > 1 ? "s" : ""}`);
    else if (errs && !authStop) flash(`${errs} upload${errs > 1 ? "s" : ""} failed`, "error");
    if (!authStop) notifyDone(done, errs);
    if (!authStop && settings.doneSound && (done || errs)) chime({ failed: errs > 0 });
  }

  function doUpload(fileList) {
    enqueue([...fileList].map((f) => ({ file: f, rel: f.webkitRelativePath || "" })));
  }

  // Paste to upload: files or an image on the clipboard (a screenshot, files copied in a file
  // manager) pasted into a folder upload there. Our own cut/copy keeps Ctrl+V (the keydown
  // handler takes it first and the paste event never comes); typing fields keep theirs. A
  // pasted image carries the browser's generic name ("image.png"): it gets a dated one instead,
  // so two pastes do not collide.
  function onPaste(e) {
    if (e.target.closest?.("input,textarea,[contenteditable]")) return;
    if (!listing || !can.write(listing.perms) || editEntry || dialog) return;
    const files = [...(e.clipboardData?.files || [])];
    if (!files.length) return;
    e.preventDefault();
    const stamp = fileStamp();
    const named = files.map((f, i) =>
      /^image\.\w+$/i.test(f.name)
        ? new File([f], `pasted ${stamp}${files.length > 1 ? `-${i + 1}` : ""}.${f.name.split(".").pop()}`, { type: f.type, lastModified: Date.now() })
        : f
    );
    doUpload(named);
    flash(`uploading ${named.length === 1 ? named[0].name : named.length + " pasted files"}`);
  }

  function retryUpload(id) {
    // clear fellBack too, else a retry that succeeds over up2k still shows the
    // stale "fallback" badge from the previous attempt
    patchUp(id, { status: "pending", error: "", pct: 0, fellBack: null });
    pump();
  }
  function removeUpload(id) {
    const ac = uqAbort.get(id);
    if (ac) ac.abort(); // in-flight: the AbortError handler removes it from the queue
    else uq = uq.filter((x) => x.id !== id);
  }
  function clearUploads() {
    for (const ac of uqAbort.values()) ac.abort();
    uq = uq.filter((x) => x.status === "uploading"); // these vanish once their abort lands
  }

  // recursively collect files from a dropped directory tree
  function walkEntry(en, prefix, out) {
    if (en.isFile) {
      return new Promise((res) =>
        en.file((f) => {
          out.push({ file: f, rel: prefix + f.name });
          res();
        }, res));
    }
    if (en.isDirectory) {
      const rd = en.createReader();
      const readAll = async () => {
        for (;;) {
          const batch = await new Promise((res) => rd.readEntries(res, () => res([])));
          if (!batch.length) break;
          for (const c of batch) await walkEntry(c, prefix + en.name + "/", out);
        }
      };
      return readAll();
    }
    return Promise.resolve();
  }

  async function ondrop(e) {
    e.preventDefault();
    dragDepth = 0;
    if (!listing || !can.write(listing.perms)) return;
    const dt = e.dataTransfer;
    if (!dt) return;
    // grab the entries synchronously — the DataTransfer dies after an await
    const ents = [...(dt.items || [])]
      .map((i) => i.webkitGetAsEntry?.())
      .filter(Boolean);
    if (ents.some((en) => en.isDirectory)) {
      const out = [];
      for (const en of ents) await walkEntry(en, "", out);
      enqueue(out);
    } else if (dt.files?.length) {
      doUpload(dt.files);
    }
  }

  // ---- mutations ------------------------------------------------------------
  function oops(e) {
    if (e instanceof GatewayAuthError) {
      flash("session expired. reload the page to log in again", "error");
    } else if (e instanceof AuthError) {
      if (lastAcct) {
        flash(`permission denied — “${lastAcct}” can't do that here`, "error");
      } else if (shareRoot(vpath)) {
        needPw = true;
        flash("you need to log in to do that", "error");
      } else {
        flash("you need to log in to do that", "error");
      }
    } else {
      flash(plainError(e), "error");
    }
  }

  let ctxMenu = $state(null); // { entry, x, y }
  let folderMenu = $state(null); // { x, y } when right-clicking empty area
  let propsEntry = $state(null);
  let kbdFileInput = $state(); // hidden picker for the Ctrl+U shortcut
  function openMenu(entry, x, y) {
    ctxMenu = { entry, x, y };
  }
  function openFolderMenu(x, y) {
    // close any per-file menu so we never have two overlapping
    ctxMenu = null;
    folderMenu = { x, y };
  }

  let dialog = $state(null);
  function ask(opts) {
    return new Promise((resolve) => {
      dialog = { ...opts, resolve };
    });
  }
  function dialogDone(result) {
    const r = dialog?.resolve;
    dialog = null;
    r?.(result);
  }

  let unpostOpen = $state(false);
  let cpanelOpen = $state(!!startCpanel);
  let downloadsOpen = $state(startDownloads);

  // the number of downloads under way, beside "Downloads": the page itself reports it while it is
  // open (onactive); closed, it is asked for once at the start and then only while some are running
  let fetching = $state(0);
  $effect(() => {
    if (!listing?.fetch || downloadsOpen) return;
    let stop = false;
    let t = 0;
    const ask = async () => {
      const d = document.hidden ? null : await listDownloads().catch(() => null);
      if (stop) return;
      if (d) fetching = d.rows.filter((r) => ["queued", "downloading", "searching", "checking"].includes(r.state)).length;
      if (fetching) t = setTimeout(ask, 15000);
    };
    ask();
    return () => {
      stop = true;
      clearTimeout(t);
    };
  });

  let who = $derived(listing?.acct && listing.acct !== "*" ? listing.acct : "");
  let account = $derived({
    who,
    onSettings: () => (showSettings = true),
    onPanel: () => (cpanelOpen = true),
    onLogin: startSignIn,
    onLogout: doLogout,
  });

  // srvinf is "fileparty // 1.9 GiB free of 6.7 GiB": the part after the name
  let space = $derived(String(listing?.srvinf || "").replace(/^[^/]*\/\/\s*/, ""));
  let summary = $derived.by(() => {
    const d = entries.filter((e) => e.isDir).length;
    const f = entries.length - d;
    const n = (k, w) => (k ? `${k} ${w}${k === 1 ? "" : "s"}` : "");
    return [n(d, "folder"), n(f, "file")].filter(Boolean).join(", ") || "Empty";
  });

  // the pane beside the list
  let showPreview = $derived(
    !phone.on && !!listing && settings.view === "list" && settings.preview && !searchRes && !searching && !error && !needPw && !needLogin && !signInOpen,
  );
  let previewEntry = $derived(selectedEntries.length === 1 ? selectedEntries[0] : cursor >= 0 ? (entries[cursor] ?? null) : null);
  let cpanelTab = $state(startCpanel || "overview");

  let shareEntries = $state(null);
  let loggedIn = $derived(!!(listing && listing.acct && listing.acct !== "*"));
  function doShare(entry) {
    const items = entry ? [entry] : selectedEntries;
    if (!items.length) return;
    if (items.length > 1) {
      if (items.some((e) => e.isDir)) {
        flash("you can share one folder, or several files — not both", "error");
        return;
      }
      const parents = new Set(items.map((e) => parentVpath(e.vpath)));
      if (parents.size > 1) {
        flash("all shared files must be in the same folder", "error");
        return;
      }
    }
    shareEntries = items;
  }

  let picker = $state(null);
  function pickFolder(opts) {
    return new Promise((resolve) => {
      picker = { ...opts, resolve };
    });
  }
  function pickerDone(result) {
    const r = picker?.resolve;
    picker = null;
    r?.(result);
  }

  // build an m3u playlist of the current folder's audio + video and write it
  // into the folder as a real file, then copy its direct URL. copyparty has no
  // dynamic playlist endpoint, so an actual file is the only way to get a
  // curl-able link. the track URLs are absolute (origin + path) so the file
  // works with mpv / vlc / curl from anywhere with reach to the server.
  async function doPlaylist() {
    if (!listing) return;
    if (!can.write(listing.perms)) {
      flash("need write permission here to save a playlist", "error");
      return;
    }
    // use the current on-screen order (entries is sorted per the active sort),
    // not the server's raw/alphabetical file order
    const tracks = entries.filter((e) => !e.isDir && (e.kind === "audio" || e.kind === "video"));
    if (!tracks.length) {
      flash("no audio or video here", "info");
      return;
    }
    const origin = location.origin;
    // An absolute URL for a track/link, without the session password: `?pw=` in an .m3u
    // written to the server would hand the account password to everyone who reads it.
    const absUrl = (vp) => {
      const u = new URL(fileUrl(vp), origin);
      u.searchParams.delete("pw");
      return u.toString();
    };
    const lines = ["#EXTM3U"];
    for (const t of tracks) {
      const sec = +(t.tags?.[".dur"] ?? -1);
      lines.push(`#EXTINF:${Number.isFinite(sec) ? Math.round(sec) : -1},${t.name}`);
      lines.push(absUrl(t.vpath));
    }
    const folderName = (vpath.replace(/\/+$/, "").split("/").pop() || "playlist").trim();
    // With delete permission the same name can be replaced in place. Without it copyparty
    // renames the new file, so use a fresh name and copy the link that was really written.
    const canReplace = can.delete(listing.perms);
    const stamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\..*/, "");
    const name = folderName + (canReplace ? "" : "-" + stamp) + ".m3u";
    const file = new File([lines.join("\n") + "\n"], name, { type: "audio/x-mpegurl" });
    try {
      await uploadFile(vpath, file, undefined, undefined, { replace: canReplace }); // vpath is the folder; stored as <vpath>/<name>
    } catch (e) {
      flash(e.message || "could not save playlist", "error");
      return;
    }
    const link = absUrl(joinVpath(vpath, name));
    flash((await copyText(link)) ? `playlist saved (${tracks.length} track${tracks.length === 1 ? "" : "s"}) — URL copied` : link);
    refresh();
  }

  async function doMkdir() {
    const name = await ask({
      title: "New folder",
      input: true,
      placeholder: "folder name",
      ok: "create",
      noSlash: true,
    });
    if (!name) return;
    try {
      await mkdir(vpath, name);
      flash(`created “${name}”`);
      refresh();
    } catch (e) {
      oops(e);
    }
  }

  async function doNewFile() {
    const r = await ask({
      title: "New markdown file",
      input: true,
      placeholder: "file name",
      ok: "create",
      noSlash: true,
      check: "this is a readme (README.md)",
    });
    if (!r) return;
    let name = r.checked ? "README.md" : r.value;
    if (!/\.[a-z0-9]+$/i.test(name)) name += ".md";
    const vp = (vpath === "/" ? "" : vpath.replace(/\/+$/, "")) + "/" + name;
    // creating writes an empty file: over an existing one that wiped it without a word
    if (entries.some((e) => e.name === name) || (await exists(vp))) {
      flash(`“${name}” already exists here: open it, or pick another name`, "error");
      return;
    }
    try {
      await saveText(vp, "");
      refresh();
      doEdit({ name, vpath: vp, isDir: false, kind: "text", ext: extOfName(name), sz: 0, tags: {} });
    } catch (e) {
      oops(e);
    }
  }
  function extOfName(n) {
    const i = n.lastIndexOf(".");
    return i < 0 ? "" : n.slice(i + 1).toLowerCase();
  }

  // ---- undo (Ctrl+Z) — rename/move only; copy & delete aren't reversible ----
  let undoStack = [];
  function pushUndo(label, pairs) {
    undoStack.push({ label, pairs }); // revert by moving from -> to
    if (undoStack.length > 20) undoStack.shift();
  }
  async function doUndo() {
    const u = undoStack.pop();
    if (!u) {
      flash("nothing to undo", "info");
      return;
    }
    try {
      for (const p of u.pairs) await move(p.from, p.to);
      flash(`undid ${u.label}`);
    } catch (e) {
      oops(e);
    }
    refresh();
  }

  // several items at once (BatchRename.svelte); null when closed
  let batchRename = $state(null);
  let batchUndo = []; // one undo for the whole batch, the last rename first
  async function renameOne(entry, now, name) {
    const at = (n) => joinVpath(parentVpath(entry.vpath), n);
    await rename(at(now), name);
    batchUndo.unshift({ from: at(name), to: at(now) });
  }
  function batchDone(n) {
    batchRename = null;
    if (batchUndo.length) pushUndo(`rename of ${n ?? 0} item${n === 1 ? "" : "s"}`, batchUndo);
    batchUndo = [];
    if (n != null) {
      if (n) flash(`renamed ${n} item${n === 1 ? "" : "s"}`);
      clearSelection();
      refresh();
    }
  }

  async function doRename(entry) {
    // the context menu on one of several selected items renames them all
    if (selected.size > 1 && selected.has(entry.vpath)) {
      batchRename = selectedEntries;
      return;
    }
    const name = await ask({
      title: "Rename",
      input: true,
      value: entry.name,
      ok: "rename",
      noSlash: true,
      selectMode: entry.isDir ? undefined : "basename",
    });
    if (!name || name === entry.name) return;
    try {
      await rename(entry.vpath, name);
      pushUndo(`rename of “${entry.name}”`, [{ from: joinVpath(parentVpath(entry.vpath), name), to: entry.vpath }]);
      flash(`renamed to “${name}”`);
      refresh();
    } catch (e) {
      oops(e);
    }
  }

  // sticky progress card shown while a bulk copy / move / delete loop runs.
  // null when idle; { label, done, total, current } while in flight.
  let bulkProgress = $state(null);

  async function bulkOp(items, label, fn) {
    let ok = 0;
    const total = items.length;
    // only show the indicator when there's enough work that the user might
    // wonder what's happening (single-item ops are usually instant)
    const showProgress = total > 1;
    if (showProgress) bulkProgress = { label, done: 0, total, current: items[0]?.name || "" };
    // one item refused (a name already taken, a folder into itself) does not stop the rest:
    // they used to stay behind silently after the first failure. A login problem does stop
    // it, since every other item would fail the same way.
    const failed = [];
    try {
      for (const e of items) {
        if (showProgress) bulkProgress = { label, done: ok + failed.length, total, current: e.name };
        try {
          await fn(e);
          ok++;
        } catch (e2) {
          if (e2 instanceof AuthError || e2 instanceof GatewayAuthError) throw e2;
          failed.push(`${e.name} (${plainError(e2)})`);
        }
      }
      if (!failed.length) flash(`${label} ${ok} item${ok > 1 ? "s" : ""}`);
      else
        flash(
          `${ok ? `${label} ${ok} of ${total}; ` : ""}not ${label}: ${failed.slice(0, 3).join(", ")}` +
            (failed.length > 3 ? ` and ${failed.length - 3} more` : ""),
          "error"
        );
    } catch (e2) {
      oops(e2);
    } finally {
      bulkProgress = null;
    }
    clearSelection();
    refresh();
  }

  async function doMove(entry) {
    const items = entry ? [entry] : selectedEntries;
    const dst = await pickFolder({
      title: `Move ${items.length > 1 ? items.length + " items" : "“" + items[0].name + "”"} to…`,
      ok: "move here",
      start: vpath,
    });
    if (!dst) return;
    const moved = [];
    await bulkOp(items, "moved", async (e) => {
      await move(e.vpath, joinVpath(dst, e.name));
      moved.push({ from: joinVpath(dst, e.name), to: e.vpath });
    });
    if (moved.length) pushUndo("move", moved);
  }

  async function doCopy(entry) {
    const items = entry ? [entry] : selectedEntries;
    const dst = await pickFolder({
      title: `Copy ${items.length > 1 ? items.length + " items" : "“" + items[0].name + "”"} to…`,
      ok: "copy here",
      start: vpath,
    });
    if (!dst) return;
    await bulkOp(items, "copied", (e) => copy(e.vpath, joinVpath(dst, e.name)));
  }

  async function doDelete(entry) {
    const items = entry ? [entry] : selectedEntries;
    const what = items.length > 1
      ? items.length + " items"
      : `${items[0].isDir ? "folder" : "file"} “${items[0].name}”`;
    const yes = await ask({
      title: `Delete ${what}?`,
      message: items.some((e) => e.isDir)
        ? "Folders are removed with everything inside them. This cannot be undone."
        : "This cannot be undone.",
      ok: "delete",
      danger: true,
    });
    if (!yes) return;
    await bulkOp(items, "deleted", (e) => remove(e.vpath));
  }

  function archiveSelection(fmt) {
    const here = vpath.replace(/\/+$/, "") || "/";
    // zip/tar posts bare names to `vpath`: a selected search hit in another folder would be
    // dropped, or pack a same-named file from here instead.
    if (selectedEntries.some((e) => parentVpath(e.vpath) !== here)) {
      flash("the selection spans folders — downloading each item", "info");
      downloadEach();
      return;
    }
    downloadSelection(vpath, selectedEntries.map((e) => e.name), fmt);
  }

  // download each selected item as its own file (dirs become a zip each)
  async function downloadEach() {
    for (const e of selectedEntries) {
      const a = document.createElement("a");
      a.href = e.isDir ? archiveUrl(e.vpath, "zip") : downloadUrl(e.vpath);
      a.download = e.name;
      document.body.appendChild(a);
      a.click();
      a.remove();
      // brief gap so the browser doesn't swallow consecutive downloads
      await new Promise((r) => setTimeout(r, 300));
    }
  }

  // ---- search ---------------------------------------------------------------
  let searchQ = $state("");
  let dlQuery = $state(""); // the Downloads page's own search
  let searchRes = $state.raw(null); // { hits, trunc } | null
  // hits are drawn STEP at a time, like a folder (progressive.js); a new search starts again
  let hitLimit = $state(STEP);
  $effect.pre(() => {
    searchRes;
    hitLimit = STEP;
  });
  let searching = $state(false);
  let searchErr = $state("");
  let searchInput = $state();
  let searchAll = $state(false);
  let searchForm = $state(false); // the field-by-field search panel (SearchForm.svelte)

  // "find copies": the search view lists the server's files with the content of local files
  let searchLabel = $state(""); // the results header instead of “query”
  let searchMissing = $state([]); // local files that have no copy on the server
  let searchProgress = $state(""); // "hashing name 40 %" while files are read
  let searchSeq = 0; // a newer search makes an older reply stale
  let searchCtrl = null; // aborts the in-flight search request

  async function doFindCopies(files) {
    searchForm = false;
    const seq = ++searchSeq;
    searchCtrl?.abort();
    searchCtrl = null;
    searching = true;
    searchErr = "";
    searchMissing = [];
    searchLabel = files.length === 1 ? `copies of “${files[0].name}”` : `copies of ${files.length} files`;
    const hits = new Map(); // vpath → entry (one server file can match only one content)
    try {
      for (const f of files) {
        const found = await findCopies(vpath, f, (done, total) => {
          if (seq === searchSeq)
            searchProgress = `hashing ${f.name} ${total ? Math.floor((done / total) * 100) : 100} %`;
        });
        if (seq !== searchSeq) return; // closed or replaced: stop touching the panel
        for (const h of found) hits.set(h.vpath, { ...h, copyOf: f.name });
        if (!found.length) searchMissing = [...searchMissing, f.name];
      }
      if (seq === searchSeq) searchRes = { hits: [...hits.values()], trunc: false };
    } catch (e) {
      if (seq !== searchSeq) return;
      searchRes = { hits: [...hits.values()], trunc: false };
      if (e instanceof AuthError || e instanceof GatewayAuthError) oops(e);
      else searchErr = e.message || String(e);
    } finally {
      if (seq === searchSeq) {
        searching = false;
        searchProgress = "";
      }
    }
  }

  async function doSearch() {
    searchLabel = "";
    searchMissing = [];
    const q = searchQ.trim();
    if (!q) {
      closeSearch();
      return;
    }
    const seq = ++searchSeq;
    searchCtrl?.abort();
    const ctrl = (searchCtrl = new AbortController());
    searching = true;
    searchErr = "";
    try {
      // default: search below the current folder; "everywhere" lifts that.
      // inside a share the server searches that share only (share paths)
      const cur = vpath.replace(/^\/+|\/+$/g, "");
      const r = await search(q, 500, vpath, searchAll ? "" : cur, ctrl.signal);
      if (seq !== searchSeq) return;
      searchRes = r;
    } catch (e) {
      if (seq !== searchSeq) return;
      searchRes = { hits: [], trunc: false };
      if (e instanceof AuthError || e instanceof GatewayAuthError) oops(e);
      else searchErr = e.message || String(e);
    } finally {
      if (seq === searchSeq) {
        searching = false;
        searchProgress = "";
      }
    }
  }

  // the phone's header has only a button for the search: it opens the field in the header's place
  let phoneSearch = $state(false);
  function openPhoneSearch() {
    phoneSearch = true;
    tick().then(() => searchInput?.focus());
  }

  function closeSearch() {
    phoneSearch = false;
    searchSeq++;
    searchCtrl?.abort();
    searchCtrl = null;
    searching = false;
    searchProgress = "";
    searchRes = null;
    searchErr = "";
    searchQ = "";
    searchLabel = "";
    searchMissing = [];
    // hit-vpaths can be anywhere in the tree; drop them when we leave the
    // search view so they don't haunt the folder's selection bar
    selected = new Set();
    lastClickedIndex = -1;
  }

  function openHit(h) {
    closeSearch();
    if (h.isDir) {
      navigate(h.vpath);
    } else {
      // list the parent and open the file in the preview
      pendingPreviewName = h.name;
      navigate(parentVpath(h.vpath));
    }
  }

  // "open containing folder": the hit's folder, with the hit under the cursor and selected
  function revealHit(h) {
    closeSearch();
    revealTo = h.vpath;
    navigate(parentVpath(h.vpath));
  }

  function doEdit(entry) {
    editorViewer = false;
    editEntry = entry;
  }
  // `saved`: something was written; `note`: what to say instead of "saved" (a conflict copy)
  function closeEditor(saved, note = "") {
    editEntry = null;
    if (saved) {
      flash(note || "saved");
      refresh();
    }
  }
</script>

<svelte:window
  onpaste={onPaste}
  onkeydown={(e) => {
    const mod = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    const inText = e.target.closest("input,textarea");
    // What owns the keyboard, and what must not be shadowed by listing shortcuts behind it.
    // One list for the Ctrl branch, Escape and arrow navigation.
    const blocked =
      !!editEntry || !!dialog || !!picker || unpostOpen || !!shareEntries || showSettings ||
      cpanelOpen || downloadsOpen || !!batchRename || !!folderMenu || !!ctxMenu || !!propsEntry || searchForm ||
      needPw;
    if (mod && k === "k" && !blocked) {
      e.preventDefault();
      searchInput?.focus();
      searchInput?.select();
      return;
    }
    if (mod && !inText && !blocked) {
      if (k === "a" && entries.length) {
        e.preventDefault();
        selectAll();
      } else if (k === "c" && (selected.size || cursor >= 0) && !getSelection()?.toString()) {
        e.preventDefault();
        toClip("copy", selected.size ? null : entries[cursor]);
      } else if (k === "x" && (selected.size || cursor >= 0)) {
        e.preventDefault();
        toClip("cut", selected.size ? null : entries[cursor]);
      } else if (k === "v" && clip && listing && can.write(listing.perms)) {
        e.preventDefault();
        doPaste();
      } else if (k === "u" && listing && can.write(listing.perms)) {
        e.preventDefault();
        kbdFileInput?.click();
      } else if (k === "z" && !e.shiftKey && listing && can.move(listing.perms)) {
        e.preventDefault();
        doUndo();
      }
    } else if (e.key === "Escape" && !blocked && selected.size && previewIndex < 0 && !comicEntry) {
      clearSelection();
      return;
    }

    // listing navigation — only when nothing else has the keyboard
    const overlay = previewIndex >= 0 || !!comicEntry || blocked || searchRes || searching;
    if (mod || inText || overlay || !listing) return;
    if (e.key === "ArrowDown") navCursor(lineStep(1), e);
    else if (e.key === "ArrowUp") navCursor(lineStep(-1), e);
    else if (e.key === "ArrowRight" && settings.view === "grid") navCursor(1, e);
    else if (e.key === "ArrowLeft" && settings.view === "grid") navCursor(-1, e);
    else if (e.key === "ArrowRight" && cursor >= 0) {
      e.preventDefault();
      openCursor();
    } else if (e.key === "ArrowLeft" && vpath !== "/" && vpath !== shareRoot(vpath)) {
      e.preventDefault();
      navigate(parentVpath(vpath));
    } else if (e.key === "PageDown") navCursor(10, e);
    else if (e.key === "PageUp") navCursor(-10, e);
    else if (e.key === "Home") navCursor(0, e, 0);
    else if (e.key === "End") navCursor(0, e, entries.length - 1);
    else if (e.key === "Enter" && cursor >= 0) {
      e.preventDefault();
      openCursor();
    } else if (e.key === " " && cursor >= 0) {
      e.preventDefault();
      onselect(entries[cursor], e);
    } else if (e.key === "F2" && listing && can.move(listing.perms)) {
      // F2 renames the cursor entry if there is one, otherwise the only
      // selected entry (works in search too, where there's no cursor).
      // several selected: the batch rename dialog.
      if (selected.size > 1) {
        e.preventDefault();
        batchRename = selectedEntries;
        return;
      }
      let target = cursor >= 0 ? entries[cursor] : null;
      if (!target && selected.size === 1) {
        const vp = [...selected][0];
        target = activeEntries.find((x) => x.vpath === vp);
      }
      if (target) {
        e.preventDefault();
        doRename(target);
      }
    } else if (e.key === "Delete" && can.delete(listing.perms) && (selected.size || cursor >= 0)) {
      e.preventDefault();
      doDelete(selected.size ? null : entries[cursor]);
    } else if (k === "g") {
      settings.view = settings.view === "grid" ? "list" : "grid";
    } else if (e.key === "Backspace" && vpath !== "/" && vpath !== shareRoot(vpath)) {
      e.preventDefault();
      navigate(parentVpath(vpath));
    }
  }}
  oncontextmenu={(e) => {
    // global fallback: open the folder context menu on any right-click that
    // wasn't claimed by a file row, dialog, tree node, etc. (each of those
    // already calls stopPropagation in its own handler, so we never see them)
    if (!listing || !ownMenu(e)) return;
    if (folderMenu || ctxMenu) return; // a menu is already open
    if (e.target.closest("tr,.card,.tree,button,a,input,label,select,textarea,thead,th,.dlg-wrap,.lightbox,.editor-wrap,.toast,.bulk-progress,.bulkbar,.upq,.cp-share-card,.ctx,.dropzone,.readme,.player,.toolbar,.tabs,.preview")) return;
    e.preventDefault();
    openFolderMenu(e.clientX, e.clientY);
  }}
/>

<input
  type="file"
  multiple
  bind:this={kbdFileInput}
  style="display:none"
  onchange={(e) => { doUpload(e.currentTarget.files); e.currentTarget.value = ""; }} />

<div
  class="app"
  role="application"
  ondragenter={(e) => { e.preventDefault(); if (!downloadsOpen && e.dataTransfer?.types?.includes("Files")) dragDepth++; }}
  ondragleave={() => { dragDepth = Math.max(0, dragDepth - 1); }}
  ondragover={(e) => e.preventDefault()}
  oncontextmenu={(e) => {
    // safety-net at the app root: if no descendant intercepted the right-
    // click and we're sitting in a folder, surface the folder context menu.
    // anything interactive (file row/card, dialog, breadcrumb, tree node,
    // form control) has already stopPropagation'd or matched the filter.
    if (!listing || !ownMenu(e)) return;
    if (e.defaultPrevented) return;
    if (e.target.closest(".tree,tr,.card,button,a,input,label,select,textarea,thead,th,.dlg-wrap,.lightbox,.editor-wrap,.toast,.bulk-progress,.bulkbar,.upq,.cp-share-card,.ctx,.dropzone,.readme,.player,.toolbar,.tabs,.preview")) return;
    e.preventDefault();
    openFolderMenu(e.clientX, e.clientY);
  }}
  {ondrop}>
  {#if !phone.on || phoneSearch || searchRes || searching || !listing}
  <header class="topbar">
    {#if phone.on && (phoneSearch || searchRes || searching)}
      <button class="icon-btn" title="close the search" aria-label="close the search" onclick={closeSearch}><Icon name="chevron-left" size={22} /></button>
    {:else}
      <div class="brand">
        <button class="logo" title="go to the top folder" onclick={() => { downloadsOpen = false; navigate(shareRoot(vpath) || "/"); }}>fileparty</button>
      </div>
    {/if}
    {#if downloadsOpen}
      <!-- the same field, for the page that is open -->
      <div class="searchbox" role="search">
        <Icon name="search" size={17} />
        <input type="search" placeholder="Search the downloads" aria-label="search the downloads" bind:value={dlQuery} bind:this={searchInput}
          onkeydown={(e) => { if (e.key === "Escape") { e.stopPropagation(); dlQuery = ""; e.currentTarget.blur(); } }} />
        <kbd>Ctrl K</kbd>
      </div>
    {:else if listing || !phone.on}
    <form class="searchbox" onsubmit={(e) => { e.preventDefault(); doSearch(); }}>
      <Icon name="search" size={17} />
      <input
        type="search"
        placeholder={searchAll ? "Search everywhere" : `Search in ${crumbs(vpath).at(-1).name}`}
        bind:value={searchQ}
        bind:this={searchInput}
        onkeydown={(e) => { if (e.key === "Escape") { closeSearch(); e.currentTarget.blur(); } }}
      />
      <button
        type="button"
        class="scope-tgl"
        class:on={searchAll}
        title={searchAll ? "searching everywhere — click to search below this folder" : "searching below this folder — click to search everywhere"}
        onclick={() => { searchAll = !searchAll; if (searchRes || searching) doSearch(); }}>
        {searchAll ? "Everywhere" : "This folder"}
      </button>
      <kbd>Ctrl K</kbd>
      <button
        type="button"
        class="link"
        class:on={searchForm}
        title="search by size, date, path, tags…"
        aria-label="search form"
        onclick={() => (searchForm = !searchForm)}><Icon name="sliders" size={16} /></button>
      {#if searchRes}
        <button type="button" class="link" onclick={closeSearch} title="close results"><Icon name="x" size={13} /></button>
      {/if}
    </form>
    {/if}
    {#if searchForm}
      <SearchForm
        onfind={doFindCopies}
        taglist={listing?.taglist || []}
        onclose={() => (searchForm = false)}
        onsearch={(q) => { searchQ = q; searchForm = false; doSearch(); }} />
    {/if}
    {#if !phone.on}
      <nav class="account" aria-label="places">
        {#if listing}
          <button class="link" class:on={!downloadsOpen} aria-current={downloadsOpen ? undefined : "page"} onclick={() => (downloadsOpen = false)}>Files</button>
          {#if listing.fetch}
            <button class="link" class:on={downloadsOpen} aria-current={downloadsOpen ? "page" : undefined} title="downloads: have the server fetch a link or a torrent" onclick={() => (downloadsOpen = true)}>Downloads{#if fetching}<i class="tab-n">{fetching}</i>{/if}</button>
          {/if}
          <button class="link" title="control panel (volumes, shares, sessions)" onclick={() => (cpanelOpen = true)}>Control panel</button>
          {#if !who}<button class="link" onclick={startSignIn}>Log in</button>{/if}
          <AccountMenu {...account} />
        {/if}
      </nav>
    {/if}
  </header>
  {/if}

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <div
    class="body"
    onmousedown={onContentMouseDown}
    oncontextmenu={(e) => {
      if (e.target.closest(".tree,tr,.card,button,a,input,label,select,textarea,thead,th")) return;
      if (!listing || !ownMenu(e)) return;
      e.preventDefault();
      openFolderMenu(e.clientX, e.clientY);
    }}
    onclick={(e) => {
      if (bandJustEnded) { bandJustEnded = false; return; }
      if (e.target.closest(".tree")) return;
      if (selected.size && !e.target.closest("tr,.card,button,a,input,label,select,textarea")) clearSelection();
    }}>
    {#if !phone.on}<Tree {vpath} {navigate} onmenu={openMenu} tick={treeTick} {space} />{/if}

    <div class="pane">
    {#if listing && !(phone.on && (phoneSearch || searchRes || searching))}
      <Toolbar
        {vpath}
        {navigate}
        onmenu={openMenu}
        {summary}
        perms={listing.perms}
        bind:view={settings.view}
        bind:showDots={settings.dots}
        bind:sort
        downloadHref={archiveUrl(vpath, "zip")}
        tarHref={archiveUrl(vpath, "tar")}
        onUpload={doUpload}
        onMkdir={doMkdir}
        onNewFile={doNewFile}
        onRefresh={refresh}
        onSearch={openPhoneSearch}
        onPick={() => (pickMode = true)}
        {clip}
        onPaste={() => doPaste()}
        onClearClip={clearClip}
        onShareFolder={loggedIn && vpath !== "/" && !shareRoot(vpath)
          ? () => doShare({ name: vpath.replace(/\/+$/, "").split("/").pop(), vpath: vpath.replace(/\/+$/, ""), isDir: true })
          : null}
        onUnpost={shareRoot(vpath) ? null : () => (unpostOpen = true)}
      />
      {#if listing.cfg?.lifetime > 0 && can.write(listing.perms)}
        <LifetimeBar max={listing.cfg.lifetime} bind:life={upLife} />
      {/if}
    {/if}

    <main class="content" class:listing={!!listing && !searchRes && !searching && settings.view === "list"}>
      {#if loading && !listing}
        <div class="state">Loading…</div>
      {:else if needLogin && gatewayLogin}
        <div class="pw-wrap">
          <div class="pw-card">
            <div class="pw-lock"><Icon name="lock" size={26} /></div>
            <h2>Login required</h2>
            <p class="pw-sub">You must be logged in to view this page</p>
            <button class="btn primary" onclick={() => (location.href = authPortalUrl())}>Log in</button>
          </div>
        </div>
      {:else if needLogin || signInOpen}
        <SignIn {auth} portalUrl={authPortalUrl()} onsignedin={afterSignIn}
          oncancel={listing && signInOpen ? () => (signInOpen = false) : null} />
      {:else if needPw}
        <PasswordPrompt onsubmit={submitPw} error={pwError}
          oncancel={listing ? () => (needPw = false) : null} />
      {:else if error}
        <div class="state error">
          <Icon name="warn" size={18} /> {error}
          {#if denied}
            <div class="denied-actions">
              {#if shareRoot(vpath)}
                <button class="btn" onclick={() => { denied = false; error = ""; needPw = true; }}>Try a password</button>
              {/if}
              <button class="btn ghost" onclick={doLogout}>Log out</button>
            </div>
          {/if}
        </div>
      {:else if searchRes || searching}
        <div class="search-results">
          <div class="sr-head">
            {#if searching}
              {searchProgress || "Searching…"}
            {:else if searchErr}
              <span class="sr-err"><Icon name="warn" size={14} /> {searchErr}</span>
            {:else}
              {searchRes.hits.length} result{searchRes.hits.length === 1 ? "" : "s"} {searchLabel ? `— ${searchLabel}` : `for “${searchQ.trim()}”`}
              {#if searchRes.partial}<span class="muted" title="the server was too busy to finish in time; search again or narrow it for the rest">(partial: the search ran out of time)</span>
              {:else if searchRes.trunc}<span class="muted">(truncated)</span>{/if}
            {/if}
            <span class="spacer"></span>
            <button class="link" onclick={closeSearch}>Back to folder</button>
          </div>
          {#if searchMissing.length && !searching}
            <div class="sr-missing">Not on the server: {searchMissing.join(", ")}</div>
          {/if}
          {#if searchRes && !searching}
            {#if searchRes.hits.length === 0 && !searchErr}
              <div class="state muted"><span class="state-ico"><Icon name="search" size={36} /></span>Nothing found</div>
            {:else}
              <table class="list fixed sr-list" class:picking>
                <tbody>
                  {#each searchRes.hits.slice(0, hitLimit) as h}
                    <tr
                      class:selected={selected.has(h.vpath)}
                      onclick={(ev) => onselect(h, ev)}
                      oncontextmenu={(ev) => { if (!ownMenu(ev)) return; ev.preventDefault(); ev.stopPropagation(); openMenu(h, ev.clientX, ev.clientY); }}>
                      <td class="c-sel">
                        <input
                          type="checkbox"
                          checked={selected.has(h.vpath)}
                          aria-label="select {h.name}"
                          onclick={(ev) => { ev.stopPropagation(); onselect(h, ev); }} />
                      </td>
                      <td class="c-icon" onclick={(ev) => { ev.stopPropagation(); if (picking || ev.ctrlKey || ev.metaKey || ev.shiftKey) onselect(h, ev); else openHit(h); }}>
                        {#if h.isDir || hasThumb(h)}<Thumb entry={h} small />{:else}<FileIcon kind={h.kind} ext={h.ext} small />{/if}
                      </td>
                      <td class="c-name">
                        <button
                          class="name namebtn sr-namebtn"
                          title={h.name}
                          onclick={(ev) => { ev.stopPropagation(); if (picking || ev.ctrlKey || ev.metaKey || ev.shiftKey) onselect(h, ev); else openHit(h); }}>
                          {h.name}
                        </button>
                        <button
                          class="sr-path sr-pathbtn"
                          title="open the containing folder"
                          onclick={(ev) => { ev.stopPropagation(); revealHit(h); }}>
                          {#if phone.on}{h.isDir ? "" : `${humanSize(h.sz)} · `}{:else}<Icon name="folder-open" size={11} />{/if}
                          {shareRoot(vpath) ? parentVpath(h.vpath).slice(shareRoot(vpath).length) || "/" : parentVpath(h.vpath)}
                        </button>
                        {#if h.copyOf && h.copyOf !== h.name}<span class="sr-of">= {h.copyOf}</span>{/if}
                      </td>
                      <td class="c-size">{h.isDir ? "" : humanSize(h.sz)}</td>
                      <td class="c-date">{h.ts ? fmtTs(h.ts) : h.dt}</td>
                      <td class="c-menu">
                        <button
                          class="menu-btn"
                          title="more actions"
                          aria-label="actions for {h.name}"
                          onclick={(ev) => { ev.stopPropagation(); const r = ev.currentTarget.getBoundingClientRect(); openMenu(h, r.left, r.bottom + 4); }}>
                          <Icon name="more" size={14} />
                        </button>
                      </td>
                    </tr>
                  {/each}
                </tbody>
              </table>
              {#if hitLimit < searchRes.hits.length}
                <div class="more-rows" use:nearEnd={() => (hitLimit += STEP)}>showing {hitLimit} of {searchRes.hits.length}…</div>
              {/if}
            {/if}
          {/if}
        </div>
      {:else if listing}
        {#if settings.readmes && (listing.logues?.[0] || listing.readmes?.[0])}
          <Readme html={listing.logues?.[0]} md={listing.readmes?.[0]} sandbox={listing.cfg?.sb_lg} top />
        {/if}

        {#if entries.length === 0}
          {#if !(listing.logues?.[0] || listing.readmes?.[0] || listing.logues?.[1] || listing.readmes?.[1])}
            <div class="state muted">
              <span class="state-ico"><Icon name="folder-open" size={40} /></span>
              This folder is empty
              {#if can.write(listing.perms)}<p>{phone.on ? "Upload puts files here" : "Drop files here, or use Upload"}</p>{/if}
            </div>
          {/if}
        {:else if settings.view === "grid"}
          <FileGrid
            {entries}
            {selected}
            {onselect}
            {navigate}
            onopen={openEntry}
            onmenu={openMenu}
            {cursorV}
            {dragPayload}
            {picking}
            ondropmove={dropMove} />
        {:else}
          <FileList
            {entries}
            {selected}
            {onselect}
            {navigate}
            {sort}
            onsort={(s) => (sort = s)}
            onopen={openEntry}
            onmenu={openMenu}
            {cursorV}
            {dragPayload}
            ondropmove={dropMove}
            {picking}
            taglist={listing.taglist || []} />
        {/if}

        {#if settings.readmes && (listing.logues?.[1] || listing.readmes?.[1])}
          <Readme html={listing.logues?.[1]} md={listing.readmes?.[1]} sandbox={listing.cfg?.sb_lg} />
        {/if}
      {/if}
    </main>
    </div>
    {#if showPreview}
      <Preview entry={previewEntry} picked={selectedEntries} onopen={openEntry} />
    {/if}
  </div>

  <PlayerBar onlocate={(t) => navigate(t.vpath.replace(/[^/]+$/, ""))} />

  {#if phone.on && listing}
    <PhoneTabs
      page={downloadsOpen ? "downloads" : "files"}
      canUpload={can.write(listing.perms)}
      hasDownloads={!!listing.fetch}
      active={fetching}
      onFiles={() => { if (downloadsOpen) downloadsOpen = false; else { closeSearch(); navigate(shareRoot(vpath) || "/"); } }}
      onDownloads={() => (downloadsOpen = true)}
      onUpload={(f) => { downloadsOpen = false; doUpload(f); }}
      onMkdir={() => { downloadsOpen = false; doMkdir(); }}
      onNewFile={() => { downloadsOpen = false; doNewFile(); }}
      {...account} />
  {:else if listing}
    <StatusBar entries={activeEntries} selected={selectedEntries.length} {listing} {uq} />
  {/if}

  {#if batchRename}
    <BatchRename entries={batchRename} onrename={renameOne} ondone={batchDone} />
  {/if}

  {#if showSettings}
    <SettingsDialog onclose={() => (showSettings = false)} />
  {/if}

  {#if (selected.size > 0 || pickMode) && listing}
    <div class="bulkbar" role="toolbar" aria-label="selection">
      <div class="bb-top">
        <span class="bb-count">{selected.size} selected</span>
        <button class="bb-btn ghost" title="select everything visible (Ctrl+A)" onclick={selectAll}>All</button>
        <button class="bb-btn ghost" title="select what is not selected, and unselect what is" onclick={invertSelection}>Invert</button>
        <button class="bb-btn ghost" title="clear selection (Esc)" onclick={() => { pickMode = false; clearSelection(); }}><Icon name="x" size={16} /></button>
      </div>
      <div class="bb-acts">
        <button class="bb-btn" title="download each item separately" onclick={downloadEach}><Icon name="download" size={14} /> Download</button>
        {#if selected.size > 1}
          <button class="bb-btn" onclick={() => archiveSelection("zip")}><Icon name="archive" size={14} /> Zip</button>
          <button class="bb-btn" onclick={() => archiveSelection("tar")}><Icon name="archive" size={14} /> Tar</button>
        {/if}
        {#if can.move(listing.perms)}
          <button class="bb-btn" title="cut — paste in any folder or tab (Ctrl+X)" onclick={() => toClip("cut", null)}><Icon name="scissors" size={14} /> Cut</button>
        {/if}
        {#if can.write(listing.perms)}
          <button class="bb-btn" title="copy — paste in any folder or tab (Ctrl+C)" onclick={() => toClip("copy", null)}><Icon name="copy" size={14} /> Copy</button>
        {/if}
        {#if can.move(listing.perms)}
          <button class="bb-btn" title="rename the selection with find/replace or a pattern (F2)" onclick={() => (batchRename = selectedEntries)}><Icon name="pencil" size={14} /> Rename</button>
          <button class="bb-btn" onclick={() => doMove(null)}><Icon name="folder-input" size={14} /> Move to</button>
        {/if}
        {#if can.write(listing.perms)}
          <button class="bb-btn" onclick={() => doCopy(null)}><Icon name="copy-plus" size={14} /> Copy to</button>
        {/if}
        {#if loggedIn}
          <button class="bb-btn" onclick={() => doShare(null)}><Icon name="share" size={14} /> Share</button>
        {/if}
        {#if can.delete(listing.perms)}
          <button class="bb-btn danger" onclick={() => doDelete(null)}><Icon name="trash" size={14} /> Delete</button>
        {/if}
      </div>
    </div>
  {/if}

  {#if dragDepth > 0 && listing && can.write(listing.perms)}
    <div class="dropzone">
      <div class="dz-inner"><Icon name="upload" size={20} /> Drop to upload to <b>{vpath}</b></div>
    </div>
  {/if}

  {#if previewIndex >= 0 && files[previewIndex]}
    <Lightbox
      {files}
      siblings={entries}
      bind:index={() => previewIndex, (i) => (previewPath = files[i]?.vpath ?? null)}
      onclose={closePreview}
      onedit={listing && can.write(listing.perms)
        ? (e) => { previewPath = null; doEdit(e); }
        : null}
      onrename={listing && can.move(listing.perms) ? doRename : null}
      onmoveto={listing && can.move(listing.perms) ? (e) => doMove(e) : null}
      onshare={loggedIn ? (e) => doShare(e) : null}
      ondelete={listing && can.delete(listing.perms) ? (e) => doDelete(e) : null}
      {flash}
    />
  {/if}

  {#if comicEntry}
    <ComicReader entry={comicEntry} {flash} onclose={() => (comicEntry = null)} />
  {/if}

  {#if officeEntry}
    <OfficeFrame
      entry={officeEntry}
      onrename={listing && can.move(listing.perms) ? doRename : null}
      onmoveto={listing && can.move(listing.perms) ? (e) => doMove(e) : null}
      onshare={loggedIn ? (e) => doShare(e) : null}
      ondelete={listing && can.delete(listing.perms) ? (e) => doDelete(e) : null}
      {flash}
      onclose={() => {
        officeEntry = null;
        refresh(); // a legacy .doc may have produced a converted .docx beside it
      }} />
  {/if}

  {#if editEntry}
    <Editor
      bind:this={editorRef}
      entry={editEntry}
      onclose={closeEditor}
      viewer={editorViewer}
      canEdit={!!(listing && can.write(listing.perms))} />
  {/if}

  {#if ctxMenu && listing}
    <ContextMenu
      menu={ctxMenu}
      perms={listing.perms}
      {navigate}
      onopen={openEntry}
      onedit={doEdit}
      onrename={doRename}
      onmove={doMove}
      oncopy={doCopy}
      ondelete={doDelete}
      oncut={(e) => toClip("cut", e)}
      oncopyclip={(e) => toClip("copy", e)}
      onpaste={doPaste}
      onshare={loggedIn ? doShare : null}
      onprops={(e) => (propsEntry = e)}
      onopentext={(e) => openPreview({ ...e, kind: "text" })}
      onreveal={searchRes ? revealHit : null}
      onpick={phone.on ? (e) => onselect(e) : null}
      hasClip={!!clip}
      {flash}
      onclose={() => (ctxMenu = null)} />
  {/if}

  {#if folderMenu && listing}
    <FolderMenu
      menu={folderMenu}
      perms={listing.perms}
      {vpath}
      hasClip={!!clip}
      onpaste={doPaste}
      onnewfolder={doMkdir}
      onnewfile={doNewFile}
      onupload={() => kbdFileInput?.click()}
      onuploaddir={() => kbdFileInput?.click()}
      onrefresh={refresh}
      onshareFolder={loggedIn && vpath !== "/" && !shareRoot(vpath)
        ? () => doShare({ name: vpath.replace(/\/+$/, "").split("/").pop(), vpath: vpath.replace(/\/+$/, ""), isDir: true })
        : null}
      onplaylist={can.write(listing.perms) ? doPlaylist : null}
      onprops={(e) => (propsEntry = e)}
      ontoggleview={() => (settings.view = settings.view === "grid" ? "list" : "grid")}
      ontoggledots={() => (settings.dots = !settings.dots)}
      showDots={settings.dots}
      view={settings.view}
      onclose={() => (folderMenu = null)} />
  {/if}

  {#if propsEntry}
    <Properties entry={propsEntry} {flash} onclose={() => (propsEntry = null)} />
  {/if}

  {#if downloadsOpen}
    <Downloads bind:query={dlQuery} onclose={() => (downloadsOpen = false)} {navigate} {flash} {ask} {pickFolder}
      onactive={(n) => (fetching = n)}
      here={vpath.replace(/\/+$/, "") || "/"} canWrite={!!listing?.perms?.includes("write") && !shareRoot(vpath)}
      onfinished={(d) => { if (d === (vpath.replace(/\/+$/, "") || "/")) refresh(); }} />
  {/if}

  {#if dialog}
    <Dialog {dialog} ondone={dialogDone} />
  {/if}

  {#if picker}
    <FolderPicker {picker} ondone={pickerDone} />
  {/if}

  {#if shareEntries}
    <ShareDialog entries={shareEntries} onclose={() => (shareEntries = null)} {flash}
      onmanage={() => { cpanelTab = "shares"; cpanelOpen = true; }} />
  {/if}

  {#if unpostOpen}
    <UnpostPanel onclose={() => (unpostOpen = false)} {flash} onchanged={refresh} base={upsBase()}
      onlyMine={!listing?.acct || listing.acct === "*" ? myUps() : null} />
  {/if}

  {#if cpanelOpen}
    <ControlPanel onclose={() => { cpanelOpen = false; cpanelTab = "overview"; }} {navigate} {flash} initialTab={cpanelTab}
      onUnpost={() => (unpostOpen = true)}
      onDownloads={listing?.fetch ? () => { cpanelOpen = false; cpanelTab = "overview"; downloadsOpen = true; } : null} />
  {/if}

  {#if uq.length}
    <!-- the unpost list needs ?ups, which a share link refuses -->
    <UploadPanel queue={uq} onretry={retryUpload} onremove={removeUpload} onclear={clearUploads} onunpost={shareRoot(vpath) ? null : () => (unpostOpen = true)} />
  {/if}

  {#if bulkProgress}
    <div class="bulk-progress" role="status" aria-live="polite">
      <div class="bp-line">
        <span class="bp-label">{bulkProgress.label}</span>
        <span class="bp-count">{bulkProgress.done}/{bulkProgress.total}</span>
      </div>
      <div class="bp-bar">
        <div class="bp-fill" style="width: {Math.round((bulkProgress.done / bulkProgress.total) * 100)}%"></div>
      </div>
      {#if bulkProgress.current}
        <div class="bp-current" title={bulkProgress.current}>{bulkProgress.current}</div>
      {/if}
    </div>
  {/if}

  {#if toast}
    <div class="toast {toast.kind}" role="status">{toast.msg}</div>
  {/if}

  {#if bandActive && bandStart && bandEnd}
    <div
      class="rubber-band"
      style="left: {Math.min(bandStart.x, bandEnd.x)}px; top: {Math.min(bandStart.y, bandEnd.y)}px; width: {Math.abs(bandEnd.x - bandStart.x)}px; height: {Math.abs(bandEnd.y - bandStart.y)}px;">
    </div>
  {/if}
</div>
