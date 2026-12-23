<script>
  import { modal } from "./modal.js";
  import { copySay } from "./copy.js";
  import { fmtTs } from "./settings.svelte.js";
  import {
    controlPanel, rescanVol, dedupeAll, reloadCfg, stackUrl, logoutEverywhere, changePassword,
    listShares, editShare, listIdp, idpForget, shrPrefix, API_BASE, setCk,
    listRecentUploads, humanSize, remove, unpost,
  } from "./api.js";
  import Icon from "./Icon.svelte";
  import TokensTab from "./TokensTab.svelte";
  import DownloadsTab from "./DownloadsTab.svelte";
  import { renderSVG } from "uqr";
  import { untrack } from "svelte";

  let { onclose, navigate, flash, onUnpost = null, onDownloads = null, initialTab = "overview" } = $props();

  // we only ever want the initial value of initialTab; untrack silences
  // svelte's warning about reading a reactive prop synchronously at top level
  // The areas: a column of them on the left, one page each. Server and
  // IdP cache are for admins (the server answers `admin` in `?h&j`).
  const AREAS = [
    {
      title: "You",
      areas: [
        { id: "overview", title: "Activity", icon: "info", blurb: "what is moving right now" },
        { id: "account", title: "Account", icon: "folder", blurb: "your folders, password and sessions; this browser's settings" },
        { id: "downloads", title: "Downloads", icon: "download", blurb: "links and torrents the server fetches for you" },
        { id: "shares", title: "Shares", icon: "share", blurb: "links you made: copy, extend or delete them" },
        { id: "uploads", title: "Recent uploads", icon: "upload", blurb: "the latest files uploaded anywhere you can see" },
        { id: "tokens", title: "API tokens", icon: "link", blurb: "keys for scripts and apps, each limited to what you allow" },
      ],
    },
    {
      title: "Server",
      admin: true,
      areas: [
        { id: "server", title: "Server", icon: "settings", blurb: "indexing status, volumes and maintenance" },
        { id: "idp", title: "IdP cache", icon: "eye", blurb: "users the identity provider has signed in, and their groups" },
      ],
    },
  ];
  const ALL_AREAS = AREAS.flatMap((g) => g.areas);
  // `?h&j` stats keys (upstream's names) in words
  const STAT_NAMES = { scanning: "scanning folders", "hash-q": "files waiting to be hashed", "tag-q": "files waiting for tags" };
  // The indexer's state per volume (`vols[].ix`, fileparty only) in words; upstream servers
  // send no `ix`, and the panel falls back to the plain `status` text.
  const IX_WORDS = { queued: "waiting its turn", scanning: "reading folders", tagging: "reading media tags", hashing: "hashing new files", verifying: "integrity check", deduping: "sharing duplicates", idle: "up to date", failed: "failed" };
  // The three indexing tiles as plain statements (fileparty's `ix`): what the folder scan is
  // doing and when it last finished, then the two queues. Upstream's bare "no / scanning folders"
  // read like an error; these say what is going on.
  let scanTile = $derived.by(() => {
    if (!ixVols.length) return null;
    const busy = ixVols.filter((v) => v.ix.state === "scanning");
    const queued = ixVols.filter((v) => v.ix.state === "queued");
    const last = Math.max(0, ...ixVols.map((v) => v.ix.last_scan || 0));
    if (busy.length) return { big: "reading folders", small: busy.map((v) => v.vp).join(", ") + " — looking for new, changed and deleted files" };
    if (queued.length) return { big: "about to scan", small: queued.length + " volume" + (queued.length === 1 ? "" : "s") + " waiting their turn" };
    return { big: "done", small: last ? "every folder checked · last scan " + fmtTs(last) : "every folder checked" };
  });
  // integrity checks (e2v / scrub) over every volume that has them
  let scrubs = $derived(ixVols.map((v) => v.ix.scrub).filter(Boolean));
  let scrubTile = $derived.by(() => {
    if (!scrubs.length) return null;
    const files = scrubs.reduce((a, x) => a + x.files, 0);
    const ver = scrubs.reduce((a, x) => a + x.files_verified, 0);
    const bad = scrubs.reduce((a, x) => a + (x.last?.mismatched || 0), 0);
    const next = Math.min(...scrubs.map((x) => x.next_at || Infinity));
    return {
      big: bad ? `${bad.toLocaleString()} mismatch${bad === 1 ? "" : "es"}` : files ? `${Math.floor((100 * ver) / files)} % checked` : "not run yet",
      small: (bad ? "see the volumes below · " : "") + (isFinite(next) ? "next run " + fmtTs(next) : "no run planned"),
      bad,
    };
  });
  function every(secs) {
    if (!secs) return "at start only";
    const d = secs / 86400;
    return d >= 1 ? `every ${+d.toFixed(1)} day${d === 1 ? "" : "s"}` : `every ${Math.round(secs / 3600)} h`;
  }
  let hashQ = $derived(ixVols.reduce((a, v) => a + (v.ix.unhashed || 0), 0));
  let tagQ = $derived(ixVols.reduce((a, v) => a + (v.ix.untagged || 0), 0));
  let ixVols = $derived((data?.vols || []).filter((v) => v.ix));
  // totals over the volumes with a hash pass running
  let hashing = $derived.by(() => {
    const hs = ixVols.map((v) => v.ix.hashing).filter(Boolean);
    if (!hs.length) return null;
    const sum = (k) => hs.reduce((a, h) => a + h[k], 0);
    const t = { files_done: sum("files_done"), files_total: sum("files_total"), bytes_done: sum("bytes_done"), bytes_total: sum("bytes_total"), rate: sum("rate") };
    t.eta = t.rate > 0 ? (t.bytes_total - t.bytes_done) / t.rate : null;
    return t;
  });
  function pct(done, total) {
    return total > 0 ? Math.min(100, (100 * done) / total) : 100;
  }
  function dur(s) {
    if (s == null || !isFinite(s)) return "–";
    s = Math.round(s);
    if (s < 90) return s + " s";
    if (s < 5400) return Math.round(s / 60) + " min";
    if (s < 172800) return (s / 3600).toFixed(1) + " h";
    return Math.round(s / 86400) + " days";
  }
  // which volume's details are open ("" = none)
  let openVol = $state("");
  // "1 file", "2 files" (and irregular plurals)
  function plural(n, one, many = one + "s") {
    return `${(n || 0).toLocaleString()} ${n === 1 ? one : many}`;
  }
  function phaseWord(ix) {
    return IX_WORDS[ix.state] || ix.state;
  }
  let tab = $state(untrack(() => initialTab)); // an AREAS id
  let area = $derived(ALL_AREAS.find((a) => a.id === tab) ?? ALL_AREAS[0]);
  let data = $state(null);
  let loading = $state(true);
  let err = $state("");
  let busy = $state("");

  async function reload() {
    loading = true;
    err = "";
    try {
      data = await controlPanel();
    } catch (e) {
      err = e.message || String(e);
    } finally {
      loading = false;
    }
  }
  reload();

  // shares tab
  let shares = $state(null);
  let shErr = $state("");
  async function loadShares() {
    shErr = "";
    try {
      shares = await listShares();
    } catch (e) {
      shares = [];
      shErr = e.message || String(e);
    }
  }

  // recent uploads tab (server-wide ?ru, not just our own files)
  let rups = $state(null);
  let ruErr = $state("");
  let ruFilter = $state("");
  async function loadRups() {
    ruErr = "";
    try {
      rups = await listRecentUploads(ruFilter.trim());
    } catch (e) {
      rups = [];
      ruErr = e.message || String(e);
    }
  }

  // idp tab
  let idp = $state(null);
  let idpErr = $state("");
  async function loadIdp() {
    idpErr = "";
    try {
      idp = await listIdp();
    } catch (e) {
      idp = [];
      idpErr = e.message || String(e);
    }
  }

  function setTab(t) {
    tab = t;
    if (t === "shares" && shares === null) loadShares();
    if (t === "uploads" && rups === null) loadRups();
    if (t === "idp" && idp === null) loadIdp();
  }
  untrack(() => {
    if (initialTab !== "overview") setTab(initialTab);
  });

  // delete a recent upload: normal ?delete if we have the permission,
  // otherwise try unpost (works on your own uploads even without delete)
  async function delRup(u) {
    busy = "ru" + u.vp;
    try {
      try {
        await remove(u.vpath);
      } catch {
        await unpost([u.vpath]);
      }
      flash?.(`deleted "${u.name}"`);
      await loadRups();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  async function shareAct(k, act, msg) {
    busy = "sh" + k;
    try {
      await editShare(k, act);
      flash?.(msg);
      await loadShares();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  async function forget(un) {
    busy = "idp" + un;
    try {
      await idpForget(un);
      flash?.(`forgot "${un}"`);
      await loadIdp();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  let qrShare = $state(null); // share record { k, vp, href, ... }
  let qrSvg = $derived(qrShare ? renderSVG(shareUrl(qrShare), { border: 2 }) : "");

  // one link per share: the server answers a browser with this app and curl, players or "save
  // link as" with the file or listing itself, so there is no separate "app link" any more
  function shareUrl(s) {
    // the server's link (it honours shr-site), else this origin
    return s.url || location.origin + s.href;
  }
  const copyText = (txt, what) => copySay(txt, what, flash);

  function ago(t) {
    if (!t) return "?";
    let d = Math.max(0, Date.now() / 1000 - t);
    if (d < 60) return Math.round(d) + "s ago";
    if (d < 3600) return Math.round(d / 60) + "m ago";
    if (d < 86400) return (d / 3600).toFixed(1) + "h ago";
    return (d / 86400).toFixed(1) + "d ago";
  }

  function fmtT(t) {
    return t ? fmtTs(t, { seconds: true }) : "never";
  }
  // the share's permission letters (r w m d g .) in words; "get" alone is direct links only
  const PERM_WORDS = { r: "read", w: "upload", m: "move", d: "delete", g: "get", ".": "dotfiles" };
  function permWords(letters = "") {
    const w = [...letters].map((c) => PERM_WORDS[c]).filter(Boolean);
    // read implies get: say it once
    return (w.includes("read") ? w.filter((x) => x !== "get") : w).join(" · ") || letters;
  }

  function leftLabel(s) {
    if (s.minLeft === "inf") return "never expires";
    if (s.minLeft === "dead") return "expired: +1h or +1d revives it";
    const m = +s.minLeft;
    if (m >= 1440) return (m / 1440).toFixed(1) + "d left";
    if (m >= 60) return (m / 60).toFixed(1) + "h left";
    return Math.round(m) + "m left";
  }

  // what sharing duplicates could free, over all volumes the index sees
  let dupTotal = $derived(ixVols.reduce((a, v) => a + (v.ix.duplicates?.bytes || 0), 0));
  async function doDedupe() {
    busy = "dedupe";
    try {
      await dedupeAll();
      flash?.("rescanning, then sharing duplicate files — progress shows per volume");
      await reload();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  async function scan(vp) {
    busy = vp;
    try {
      await rescanVol(vp);
      flash?.(`rescan started for ${vp}`);
      await reload();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  async function doReloadCfg() {
    busy = "cfg";
    try {
      const msg = await reloadCfg();
      flash?.(msg || "config reloaded");
      await reload();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  // change password: typed twice (a typo here locks the account out), sent once both match
  let pwForm = $state(false);
  let pw1 = $state("");
  let pw2 = $state("");
  let pwErr = $state("");
  async function doChpw(e) {
    e.preventDefault();
    pwErr = "";
    if (!pw1) return;
    if (pw1 !== pw2) {
      pwErr = "the two passwords differ";
      return;
    }
    busy = "pw";
    try {
      await changePassword(pw1);
      pwForm = false;
      pw1 = pw2 = "";
      flash?.("password changed; your other sessions were logged out");
    } catch (err) {
      pwErr = err.message || String(err);
    } finally {
      busy = "";
    }
  }

  async function doLogoutAll() {
    busy = "lo";
    try {
      await logoutEverywhere();
      flash?.("logged out everywhere");
      location.reload();
    } catch (e) {
      flash?.(e.message || String(e), "error");
      busy = "";
    }
  }

  async function resetClient() {
    localStorage.clear();
    await fetch((API_BASE || "") + "/?reset", { credentials: "include", redirect: "manual" }).catch(() => {});
    flash?.("client settings reset");
  }

  function go(vp) {
    onclose();
    navigate(vp);
  }

  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }}>
  <div class="cp-panel" use:modal role="dialog" aria-modal="true" aria-label="control panel">
    <nav class="cp-nav">
      <div class="cp-title">Control panel</div>
      {#if data}
        <div class="cp-who" title={data.acct ? "signed in" : "not signed in"}>
          <span class="cp-dot" class:on={!!data.acct}></span>{data.acct || "not signed in"}
        </div>
      {/if}
      {#each AREAS as grp (grp.title)}
        {#if !grp.admin || data?.admin}
          <div class="cp-group">{grp.title}</div>
          {#each grp.areas.filter((a) => a.id !== "downloads" || onDownloads) as ar (ar.id)}
            <button class="cp-navbtn" class:on={tab === ar.id} onclick={() => setTab(ar.id)}>
              <span class="cp-ico"><Icon name={ar.icon} size={14} /></span>{ar.title}
            </button>
          {/each}
        {/if}
      {/each}
      <div class="cp-fill"></div>
      {#if data?.version}<div class="cp-ver" title={"fileparty " + data.version}>fileparty {data.version.replace(/\(([0-9a-f]{8})[0-9a-f]+\)/, "($1)")}</div>{/if}
    </nav>

    <main class="cp-main">
      <div class="cp-tools">
        <button class="cp-tool" title="refresh all panel data" onclick={() => { reload(); if (shares !== null) loadShares(); if (rups !== null) loadRups(); if (idp !== null) loadIdp(); }}><Icon name="refresh" size={15} /></button>
        <button class="cp-tool" title="close (Esc)" aria-label="close" onclick={onclose}><Icon name="x" size={16} /></button>
      </div>
      <header class="cp-pagehead">
        <h2><Icon name={area.icon} size={18} /> {area.title}</h2>
        <p>{area.blurb}</p>
      </header>
    {#if tab === "overview"}
      {#if loading}
        <div class="state muted">Loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        {#if data.msg}
          <div class="dlg-msg">{data.msg}</div>
        {/if}
        {#if !data.ups.length && !data.dls.length}
          <div class="cp-card cp-quiet">No uploads are coming in and no large files are going out</div>
        {/if}
        {#if onDownloads}<DownloadsTab brief onopen={onDownloads} />{/if}
        {#if data.ups.length}<div class="cp-card">
        {#if data.ups.length}
          <h3>Incoming files</h3>
          <table class="cp-tbl cp-xfer">
            <thead><tr><th>%</th><th>Speed</th><th>Time left</th><th>Idle</th><th>Folder</th><th>File</th></tr></thead>
            <tbody>
              {#each data.ups as u}
                <tr>
                  <td>{u.pct}</td><td>{u.speed}</td><td>{u.eta}</td><td>{u.idle}</td>
                  <td><button class="link" onclick={() => go(u.dir)}>{u.dirName}</button></td>
                  <td class="cp-status">{u.file}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        {/if}
        </div>{/if}
        {#if data.dls.length}<div class="cp-card">
        {#if data.dls.length}
          <h3>Files going out</h3>
          <table class="cp-tbl cp-xfer">
            <thead><tr><th>%</th><th>Sent</th><th>Speed</th><th>Time left</th><th>Idle</th><th>Folder</th><th>File</th></tr></thead>
            <tbody>
              {#each data.dls as u}
                <tr>
                  <td>{u.pct}</td><td>{u.sent}</td><td>{u.speed}</td><td>{u.eta}</td><td>{u.idle}</td>
                  <td><button class="link" onclick={() => go(u.dir)}>{u.dirName}</button></td>
                  <td class="cp-status">{u.file}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        {/if}
        </div>{/if}
      {/if}

    {:else if tab === "downloads"}
      <DownloadsTab onopen={onDownloads} />

    {:else if tab === "account"}
      {#if loading}
        <div class="state muted">Loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        {#if data.browse.length || data.upload.length}
          <div class="cp-card cp-cols2">
          {#if data.browse.length}
            <div class="cp-col">
              <h3>You can browse</h3>
              <ul class="cp-ul">
                {#each data.browse as vp}
                  <li><button class="link" onclick={() => go(vp)}>{vp}</button></li>
                {/each}
              </ul>
            </div>
          {/if}
          {#if data.upload.length}
            <div class="cp-col">
              <h3>You can upload to</h3>
              <ul class="cp-ul">
                {#each data.upload as vp}
                  <li><button class="link" onclick={() => go(vp)}>{vp}</button></li>
                {/each}
              </ul>
            </div>
          {/if}
          </div>
        {/if}
        <div class="cp-card">
          <h3>Account</h3>
        <div class="cp-actions">
          <a class="btn" title="instructions for mounting this server as a local disk (WebDAV/FTP/rclone)" href={(API_BASE || "") + "/?hc"} target="_blank" rel="noopener">connect (WebDAV)</a>
          {#if data.chpw}
            <button class="btn" title="set a new password for this account" onclick={() => { pwForm = !pwForm; pwErr = ""; }}>Change password</button>
          {/if}
          {#if data.acct}
            <button class="btn danger" title="end this account's session in every browser, not just here" disabled={busy === "lo"} onclick={doLogoutAll}>
              {busy === "lo" ? "…" : `log out "${data.acct}" everywhere`}
            </button>
          {/if}
        </div>
        {#if pwForm}
          <form class="cp-pw" onsubmit={doChpw}>
            <input type="password" autocomplete="new-password" placeholder="New password" bind:value={pw1} />
            <input type="password" autocomplete="new-password" placeholder="Repeat it" bind:value={pw2} />
            <button class="btn primary" type="submit" disabled={busy === "pw" || !pw1}>{busy === "pw" ? "…" : "save"}</button>
            {#if pwErr}<div class="cp-pw-err">{pwErr}</div>{/if}
          </form>
        {/if}
        </div>
        <div class="cp-card">
          <h3>This browser</h3>
          <div class="cp-actions">
            <button class="btn" title="clear saved UI preferences and server-side display cookies" onclick={resetClient}>Reset client settings</button>
          </div>
          {#if data.k304 !== null || data.no304 !== null}
            <p class="cp-note">Cache workarounds, for a buggy proxy between you and the server</p>
          <div class="cp-actions">
            {#if data.k304 !== null}
              <button class="btn" title="disconnect on every HTTP 304; helps with some buggy proxies" onclick={async () => { await setCk("k304", !data.k304); reload(); }}>
                {data.k304 ? "disable" : "enable"} k304
              </button>
            {/if}
            {#if data.no304 !== null}
              <button class="btn" title="disable all caching; wastes a lot of traffic" onclick={async () => { await setCk("no304", !data.no304); reload(); }}>
                {data.no304 ? "disable" : "enable"} no304
              </button>
            {/if}
          </div>
          {/if}
        </div>
      {/if}

    {:else if tab === "server"}
      {#if loading}
        <div class="state muted">Loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        <div class="cp-card">
          <h3>Indexing</h3>
          {#if ixVols.length}
            <!-- what the indexer does, in plain words: the phase, then the numbers -->
            <p class="cp-ixnow">
              {#if ixVols.some((v) => v.ix.state === "verifying")}
                <b>Verifying file contents</b> — re-reading files to check they still match their checksums (e2v).
              {:else if hashing}
                <b>Hashing file contents</b> — checksums for finding duplicates and resuming uploads.
              {:else if ixVols.some((v) => v.ix.state === "scanning" || v.ix.state === "queued")}
                <b>Reading folders</b> — looking for new, changed and deleted files.
              {:else if ixVols.some((v) => v.ix.state === "tagging")}
                <b>Reading media tags</b> — artist, album, duration… for search.
              {:else}
                <b>Everything is indexed.</b> New files are picked up on the next scan.
              {/if}
              <!-- only while something runs: the panel's own request counts as "browsing" -->
              {#if data.ixheld && ixVols.some((v) => v.ix.state !== "idle" && v.ix.state !== "failed")}<span class="cp-held">{data.ixheld}</span>{/if}
            </p>
            {#if hashing}
              <div class="cp-bar" title="{pct(hashing.bytes_done, hashing.bytes_total).toFixed(1)} %"><i style="width: {pct(hashing.bytes_done, hashing.bytes_total)}%"></i></div>
              <div class="cp-stats">
                <div class="cp-stat"><b>{humanSize(hashing.bytes_done)}</b><span>of {humanSize(hashing.bytes_total)} hashed</span></div>
                <div class="cp-stat"><b>{hashing.files_done.toLocaleString()}</b><span>of {hashing.files_total.toLocaleString()} files</span></div>
                <div class="cp-stat"><b>{humanSize(hashing.rate)}/s</b><span>about {dur(hashing.eta)} left</span></div>
              </div>
            {/if}
          {/if}
          <div class="cp-stats cp-stats-sm">
            {#if scanTile}
              <div class="cp-stat" title="the folder scan finds new, changed and deleted files by size and date; it reads no file contents"><span>folder scan</span><b>{scanTile.big}</b><span>{scanTile.small}</span></div>
              <div class="cp-stat" title="content checksums, for finding duplicates and resuming uploads"><span>waiting to be hashed</span><b>{hashQ.toLocaleString()}</b><span>{hashQ ? "files" : "nothing left"}</span></div>
              <div class="cp-stat" title="artist, album, duration… of audio and video, for search"><span>waiting for media tags</span><b>{tagQ.toLocaleString()}</b><span>{tagQ ? "files" : "nothing left"}</span></div>
              {#if scrubTile}
                <div class="cp-stat" class:cp-bad={scrubTile.bad} title="e2v / scrub: files are re-read and compared with their checksums, to catch silent disk corruption"><span>integrity checks</span><b>{scrubTile.big}</b><span>{scrubTile.small}</span></div>
              {/if}
            {:else}
              {#each data.stats as [k, v]}
                <div class="cp-stat"><b>{v}</b><span>{STAT_NAMES[k] || k}</span></div>
              {/each}
            {/if}
          </div>
        </div>
        <div class="cp-card">
          <h3>Volumes</h3>
              <!-- one compact row per volume: what it is doing in a line, a bar while it works,
                   everything else behind "details" -->
              <div class="cp-vlist">
                {#each data.vols as v (v.vp)}
                  {@const ix = v.ix}
                  {@const act = ix?.hashing}
                  {@const sc = ix?.scrub}
                  {@const bad = sc?.last?.mismatched || 0}
                  <div class="cp-vrow">
                    <div class="cp-vhead">
                      <button class="link cp-vname" onclick={() => go(v.vp)} title="open {v.vp}">{v.vp}</button>
                      {#if ix}
                        <span class="cp-pill" data-s={ix.state}>{phaseWord(ix)}</span>
                        <span class="cp-vsum">
                          {#if bad}<b class="cp-verr">{plural(bad, "mismatch", "mismatches")} — see details</b>
                          {:else if ix.last_error}<b class="cp-verr">error — see details</b>
                          {:else}{plural(ix.files, "file")}{/if}
                        </span>
                      {:else}
                        <span class="cp-vsum">{v.status}</span>
                      {/if}
                      {#if ix}
                        <button class="cp-vmore" aria-expanded={openVol === v.vp} onclick={() => (openVol = openVol === v.vp ? "" : v.vp)}>
                          {openVol === v.vp ? "Hide" : "Details"}
                        </button>
                      {/if}
                      <button class="btn" title="rescan this volume's file index" disabled={busy === v.vp} onclick={() => scan(v.vp)}>
                        {busy === v.vp ? "…" : "rescan"}
                      </button>
                    </div>
                    {#if act}
                      <div class="cp-vprog">
                        <div class="cp-bar sm"><i style="width: {pct(act.bytes_done, act.bytes_total)}%"></i></div>
                        <span>{humanSize(act.bytes_done)} of {humanSize(act.bytes_total)} · {humanSize(act.rate)}/s · ~{dur(act.eta_secs)} left</span>
                      </div>
                    {/if}
                    {#if ix && openVol === v.vp}
                      <dl class="cp-vdl">
                        <dt>contents</dt>
                        <dd>{plural(ix.files, "file")} in {plural(ix.dirs, "folder")}{ix.unhashed ? ` · ${plural(ix.unhashed, "file")} still to hash` : ""}</dd>
                        <dt>disk</dt>
                        <dd>{ix.disk} · {plural(ix.hash_threads, "reader")}</dd>
                        {#if ix.last_scan}<dt>last scan</dt><dd>{fmtTs(ix.last_scan)}</dd>{/if}
                        {#if sc}
                          <dt>integrity</dt>
                          <dd>{sc.share} % of the data per run, {every(sc.every)}{sc.next_at ? ` · next ${fmtTs(sc.next_at)}` : ""} · mode: {ix.verify}</dd>
                          <dt>last check</dt>
                          <dd class:cp-verr={bad}>
                            {#if sc.last}{fmtTs(sc.last.at)}: {plural(sc.last.checked, "file")} ({humanSize(sc.last.bytes)}) in {dur(sc.last.secs)} — {bad ? `${plural(bad, "mismatch", "mismatches")} (the server log names them)` : "all match"}{:else}not run yet{/if}
                          </dd>
                          {#if sc.files}
                            <dt>coverage</dt>
                            <dd>{Math.floor((100 * sc.files_verified) / sc.files)} % of the files checked at least once{sc.oldest ? ` · oldest check ${fmtTs(sc.oldest)}` : ""}</dd>
                          {/if}
                        {/if}
                        {#if ix.duplicates?.copies}
                          <dt>duplicates</dt>
                          <dd>{plural(ix.duplicates.copies, "extra copy", "extra copies")} · {humanSize(ix.duplicates.bytes)} could share space</dd>
                        {/if}
                        {#if ix.dedupe}
                          <dt>last sharing</dt>
                          <dd>{fmtTs(ix.dedupe.at)}: {plural(ix.dedupe.files_shared, "file")}, {humanSize(ix.dedupe.bytes_shared)}{ix.dedupe.skipped ? ` · ${ix.dedupe.skipped} skipped` : ""}{ix.dedupe.differed ? ` · ${ix.dedupe.differed} differed` : ""}</dd>
                        {/if}
                        {#if ix.last_error}<dt>error</dt><dd class="cp-verr">{ix.last_error}</dd>{/if}
                      </dl>
                    {/if}
                  </div>
                {/each}
              </div>
        </div>
        <div class="cp-card">
          <h3>Maintenance</h3>
          <div class="cp-actions">
            {#if ixVols.length}
              <button class="btn" disabled={busy === "dedupe"} onclick={doDedupe}
                title="identical files keep existing as separate files, but share their disk space (btrfs/xfs; the kernel compares every byte first, editing one never changes the other)">
                {busy === "dedupe" ? "starting…" : "share duplicate files" + (dupTotal ? ` (${humanSize(dupTotal)})` : "")}
              </button>
            {/if}
            <a class="btn" title="what the server is doing now: every thread's CPU and state, memory, machine load, the indexer" href={stackUrl()} target="_blank" rel="noopener">dump stack</a>
            <button class="btn" title="reload accounts/volumes from the config files and rescan; global settings still need a restart" disabled={busy === "cfg"} onclick={doReloadCfg}>
              {busy === "cfg" ? "Reloading…" : "Reload config"}
            </button>
          </div>
        </div>
      {/if}

    {:else if tab === "shares"}
      {#if shares === null}
        <div class="state muted">Loading…</div>
      {:else if shErr}
        <div class="fp-err">{shErr}</div>
      {:else if !shares.length}
        <div class="state muted">No active shares</div>
      {:else}
        <div class="cp-shares">
          {#each shares as s (s.k)}
            <div class="cp-share">
              <div class="cp-share-top">
                <Icon name="share" size={15} />
                <button class="link cp-share-key" title="open the share as a visitor sees it (a password share asks for its password)" onclick={() => go("/" + shrPrefix() + "/" + s.k)}>{s.k}</button>
                <span class="spacer"></span>
                <span class="cp-badge" title="what whoever opens the link may do ({s.perms})">{permWords(s.perms)}</span>
                {#if s.pw}<span class="cp-badge" title="this share is protected by a password">password</span>{/if}
                <span class="cp-badge" class:warn={s.minLeft === "dead"} title="expires {fmtT(s.expires)}">{leftLabel(s)}</span>
              </div>
              <div class="cp-share-path" title="the shared folder or file">{s.vp}</div>
              <div class="cp-share-meta">
                <span>{+s.nf ? `${s.nf} file${s.nf === "1" ? "" : "s"}` : "folder"}</span>
                {#if s.un}<span>shared by {s.un}</span>{/if}
                <span>created {fmtT(s.created)}</span>
              </div>
              <div class="cp-share-btns">
                <button class="btn" title="copy the share link" onclick={() => copyText(shareUrl(s), "link")}><Icon name="link" size={13} /> Copy link</button>
                <button class="btn" title="show a QR code" onclick={() => (qrShare = s)}>QR code</button>
                {#if s.minLeft !== "inf"}
                  <button class="btn" title="extend by 1 hour" disabled={busy === "sh" + s.k} onclick={() => shareAct(s.k, 60, "extended by 1 hour")}>+1h</button>
                  <button class="btn" title="extend by 1 day" disabled={busy === "sh" + s.k} onclick={() => shareAct(s.k, 1440, "extended by 1 day")}>+1d</button>
                {/if}
                <span class="spacer"></span>
                <button class="btn danger" title="delete share" disabled={busy === "sh" + s.k} onclick={() => confirm(`delete the share ${s.k}? its link stops working for everyone`) && shareAct(s.k, "rm", "share deleted")}><Icon name="trash" size={13} /> Delete</button>
              </div>
            </div>
          {/each}
        </div>
      {/if}

    {:else if tab === "uploads"}
      <form class="up-filter" onsubmit={(e) => { e.preventDefault(); loadRups(); }}>
        <input type="search" placeholder="Filter by path…" bind:value={ruFilter} />
        <button class="btn" type="submit">Filter</button>
        <span class="spacer"></span>
        {#if onUnpost}
          <button class="btn" type="button" title="delete files you recently uploaded yourself" onclick={() => { onclose(); onUnpost(); }}>Unpost my uploads</button>
        {/if}
      </form>
      {#if rups === null}
        <div class="state muted">Loading…</div>
      {:else if ruErr}
        <div class="fp-err">{ruErr}</div>
      {:else if !rups.length}
        <div class="state muted">No recent uploads</div>
      {:else}
        <div class="up-list cp-rups">
          {#each rups as u (u.vp)}
            <div class="up-row">
              <span class="up-name" title={u.vpath}>
                <button class="link" onclick={() => go(u.vpath)}>{u.name}</button>
                <span class="sr-path">{u.vpath}</span>
              </span>
              <span class="up-meta">{humanSize(u.sz)} · {u.un}{u.ip ? " · " + u.ip : ""} · {ago(u.at)}</span>
              <button class="upq-btn" title="delete this file (uses unpost if you lack delete permission)" disabled={busy === "ru" + u.vp} onclick={() => delRup(u)}>
                <Icon name="trash" size={14} />
              </button>
            </div>
          {/each}
        </div>
      {/if}

    {:else if tab === "tokens"}
      <div class="cp-card"><TokensTab {flash} /></div>
    {:else if tab === "idp"}
      {#if idp === null}
        <div class="state muted">Loading…</div>
      {:else if idpErr}
        <div class="fp-err">{idpErr}</div>
      {:else if !idp.length}
        <div class="state muted">The IdP cache is empty</div>
      {:else}
        <table class="cp-tbl cp-idp">
          <thead><tr><th>User</th><th>Groups</th><th></th></tr></thead>
          <tbody>
            {#each idp as u (u.un)}
              <tr>
                <td>{u.un}</td>
                <td class="cp-status">{u.groups}</td>
                <td>
                  <button class="btn" title="remove this user from the identity-provider cache; they get re-added on their next visit" disabled={busy === "idp" + u.un} onclick={() => forget(u.un)}>Forget</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    {/if}
      {#if data?.version}<div class="cp-ver cp-ver-end">fileparty {data.version.replace(/\(([0-9a-f]{8})[0-9a-f]+\)/, "($1)")}</div>{/if}
    </main>

    {#if qrShare}
      <div class="cp-qr-wrap" role="presentation" onclick={() => (qrShare = null)}>
        <div class="cp-qr">
          <div class="cp-qr-img" role="img" aria-label="QR code for share {qrShare.k}">{@html qrSvg}</div>
          <div class="cp-qr-key">{qrShare.k}</div>
          <div class="cp-status">scan to open the share · click anywhere to close</div>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  /* the settings layout (see SettingsDialog.svelte), for the control panel */
  .cp-panel {
    width: min(96vw, 64rem); height: min(90vh, 46rem); display: flex; overflow: hidden; position: relative;
    background: var(--bg-alt); border: 1px solid var(--line); border-radius: 10px;
  }
  .cp-nav {
    flex: none; width: 232px; display: flex; flex-direction: column; gap: 1px; padding: 18px 10px 12px;
    background: var(--bg-app); border-right: 1px solid var(--line); overflow-y: auto; overflow-x: hidden;
  }
  .cp-title { font-size: 1.15rem; font-weight: 700; color: var(--heading); padding: 0 8px 4px; }
  .cp-who { display: flex; align-items: center; gap: 7px; padding: 0 8px 6px; font-size: 13.5px; color: var(--txt-dim); }
  .cp-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--txt-faint); flex: none; }
  .cp-dot.on { background: var(--ok); }
  .cp-pagehead p::first-letter { text-transform: uppercase; }
  .cp-group { margin: 14px 10px 4px; font-size: 13px; color: var(--txt-faint); font-weight: 600; }
  .cp-navbtn {
    display: flex; gap: 10px; align-items: center; height: 36px; padding: 0 10px; border: 0; border-radius: 6px;
    background: none; color: var(--txt); text-align: left; font-size: 14px;
  }
  .cp-navbtn:hover { background: var(--bg-hover); }
  .cp-navbtn.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .cp-ico {
    flex: none; display: grid; place-items: center; width: 20px; height: 20px;
    color: inherit;
  }
  .cp-navbtn.on .cp-ico { color: var(--accent); border-color: var(--accent); }
  .cp-fill { flex: 1; }
  /* wraps instead of widening the sidebar (a long build id made the whole nav scroll sideways) */
  .cp-ver { padding: 8px 8px 0; font-size: 13px; color: var(--txt-faint); font-family: var(--mono); overflow-wrap: anywhere; }

  .cp-ver-end { display: none; }
  .cp-main { position: relative; flex: 1; min-width: 0; overflow-y: auto; padding: 30px 36px 40px; display: flex; flex-direction: column; gap: 14px; }
  .cp-tools { position: absolute; top: 14px; right: calc(14px + var(--in-r)); display: flex; gap: 4px; }
  .cp-tool { display: grid; place-items: center; width: 30px; height: 30px; border: 0; border-radius: 6px; background: none; color: var(--txt-dim); }
  .cp-tool:hover { background: var(--bg-hover); color: var(--txt); }
  .cp-pagehead h2 { display: flex; gap: 10px; align-items: center; margin: 0; font-size: 22px; font-weight: 700; color: var(--heading); }
  .cp-pagehead p { margin: 4px 0 0; color: var(--txt-dim); }
  .cp-card { padding: 18px 0 4px; border-top: 1px solid var(--line); }
  .cp-card h3 { margin: 0 0 8px; font-size: 13px; font-weight: 600; color: var(--txt-dim); }
  .cp-stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr)); gap: 10px; }
  .cp-stat { display: flex; flex-direction: column; gap: 2px; padding: 10px 12px; border: 1px solid var(--line-soft); border-radius: 6px; background: var(--bg-alt); }
  .cp-stat b { font-size: 20px; font-weight: 700; color: var(--heading); }
  .cp-stat span { font-size: 13px; color: var(--txt-dim); }
  .cp-stats-sm .cp-stat b { font-size: 16px; }
  /* four tiles: 2 × 2, never 3 + an orphan */
  .cp-stats-sm { grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr)); }
  .cp-stats-sm .cp-stat span:first-child { font-size: 13px; color: var(--txt-faint); }
  .cp-stats + .cp-stats { margin-top: 10px; }
  .cp-ixnow { margin: 0 0 10px; color: var(--txt-dim); font-size: 13.5px; line-height: 1.5; }
  .cp-ixnow b { color: var(--txt); }
  .cp-held { display: inline-block; margin-left: 6px; padding: 1px 8px; border-radius: 999px; font-size: 13px; background: var(--accent-soft); color: var(--txt); }
  .cp-bar { height: 8px; border-radius: 999px; background: var(--bg-alt); border: 1px solid var(--line-soft); overflow: hidden; margin-bottom: 10px; }
  .cp-bar.sm { height: 5px; margin: 6px 0 3px; max-width: 22rem; }
  .cp-bar i { display: block; height: 100%; background: var(--fill); border-radius: inherit; transition: width .4s ease; }
  .cp-vstate { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; }
  .cp-vsub { font-size: 13px; color: var(--txt-faint); margin-top: 2px; }
  .cp-verr { color: var(--err, #e5534b); }
  .cp-stat.cp-bad { border-color: var(--err, #e5534b); }
  .cp-stat.cp-bad b { color: var(--err, #e5534b); }
  .cp-pill { padding: 0 7px; border-radius: 999px; font-size: 13px; font-weight: 600; background: var(--bg-elev); border: 1px solid var(--line); color: var(--txt-dim); }
  .cp-pill[data-s="hashing"], .cp-pill[data-s="verifying"], .cp-pill[data-s="scanning"], .cp-pill[data-s="tagging"] { color: var(--accent); border-color: var(--accent); }
  .cp-pill[data-s="failed"] { color: var(--err, #e5534b); border-color: currentColor; }
  .cp-vlist { display: flex; flex-direction: column; }
  .cp-vrow { padding: 9px 0; border-top: 1px solid var(--line-soft); }
  .cp-vrow:first-child { border-top: 0; padding-top: 2px; }
  .cp-vhead { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .cp-vname { flex: none; min-width: 6.5rem; text-align: left; white-space: nowrap; font-weight: 500; }
  .cp-vsum { flex: 1; min-width: 0; font-size: 13.5px; color: var(--txt-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .cp-vmore { flex: none; border: 0; background: none; padding: 2px 6px; font-size: 13px; color: var(--txt-dim); border-radius: 5px; cursor: pointer; }
  .cp-vmore:hover, .cp-vmore[aria-expanded="true"] { color: var(--txt); background: var(--bg-hover); }
  .cp-vhead .btn { flex: none; padding: 0.1rem 0.5rem; font-size: 0.74rem; }
  .cp-vprog { display: flex; align-items: center; gap: 10px; margin: 6px 0 0 calc(6.5rem + 10px); font-size: 13px; color: var(--txt-faint); }
  .cp-vprog .cp-bar.sm { flex: 0 1 14rem; margin: 0; }
  .cp-vdl { display: grid; grid-template-columns: max-content 1fr; gap: 3px 14px; margin: 8px 0 2px calc(6.5rem + 10px); font-size: 13px; }
  .cp-vdl dt { color: var(--txt-faint); }
  .cp-vdl dd { margin: 0; color: var(--txt-dim); }
  @media (max-width: 720px) {
    .cp-vprog, .cp-vdl { margin-left: 0; }
    .cp-vname { min-width: 0; }
  }
  .cp-vact { text-align: right; width: 1%; }
  .cp-quiet { color: var(--txt-faint); font-size: 13px; }
  .cp-cols2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr)); gap: 18px; }
  .cp-note { margin: 12px 0 6px; font-size: 13.5px; color: var(--txt-faint); }

  @media (max-width: 720px) {
    .cp-panel { flex-direction: column; width: 100vw; height: 100dvh; border-radius: 0; border: 0; }
    .cp-nav { width: 100%; display: grid; grid-auto-flow: column; grid-auto-columns: max-content; gap: 4px; padding: 14px 12px 10px; border-right: 0; border-bottom: 1px solid var(--line); overflow: auto hidden; scrollbar-width: none; }
    .cp-title { grid-row: 1; grid-column: 1 / span 6; position: sticky; left: 0; width: calc(100vw - 24px); padding-bottom: 8px; }
    .cp-who, .cp-group, .cp-fill, .cp-ver { display: none; }
    .cp-ver-end { display: block; margin-top: auto; padding: 16px 0 0; }
    .cp-navbtn { grid-row: 2; min-height: 40px; padding: 4px 10px 4px 4px; }
    /* refresh and × belong to the panel, in its title's row, and stay when the page scrolls */
    .cp-main { position: static; padding: 18px 16px 32px; }
    .cp-tools { top: calc(4px + env(safe-area-inset-top, 0px)); right: calc(6px + var(--in-r)); gap: 0; z-index: 1; }
    .cp-tool { width: 44px; height: 44px; }
    .cp-nav { padding-top: calc(14px + env(safe-area-inset-top, 0px)); }
  }
  .cp-pagehead h2 > :global(svg) { display: none; }
</style>
