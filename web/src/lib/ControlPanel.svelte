<script>
  import { fmtTs } from "./settings.svelte.js";
  import {
    controlPanel, rescanVol, reloadCfg, stackUrl, logoutEverywhere, changePassword,
    listShares, editShare, listIdp, idpForget, shrPrefix, API_BASE, setCk,
    listRecentUploads, humanSize, remove, unpost,
  } from "./api.js";
  import Icon from "./Icon.svelte";
  import TokensTab from "./TokensTab.svelte";
  import { renderSVG } from "uqr";
  import { untrack } from "svelte";

  let { onclose, navigate, flash, onUnpost = null, initialTab = "overview" } = $props();

  // we only ever want the initial value of initialTab; untrack silences
  // svelte's warning about reading a reactive prop synchronously at top level
  // The areas, Atlas-settings style: a column of them on the left, one page each. Server and
  // IdP cache are for admins (the server answers `admin` in `?h&j`).
  const AREAS = [
    {
      title: "you",
      areas: [
        { id: "overview", title: "Activity", icon: "info", blurb: "uploads coming in and downloads going out right now" },
        { id: "account", title: "Account", icon: "folder", blurb: "your folders, password and sessions; this browser's settings" },
        { id: "shares", title: "Shares", icon: "share", blurb: "links you made: copy, extend or delete them" },
        { id: "uploads", title: "Recent uploads", icon: "upload", blurb: "the latest files uploaded anywhere you can see" },
        { id: "tokens", title: "API tokens", icon: "link", blurb: "keys for scripts and apps, each limited to what you allow" },
      ],
    },
    {
      title: "server",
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
  async function copyText(txt, what) {
    try {
      await navigator.clipboard.writeText(txt);
      flash?.(`${what} copied`);
    } catch {
      flash?.("could not copy", "error");
    }
  }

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
  <div class="cp-panel" role="dialog" aria-modal="true" aria-label="control panel">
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
          {#each grp.areas as ar (ar.id)}
            <button class="cp-navbtn" class:on={tab === ar.id} onclick={() => setTab(ar.id)}>
              <span class="cp-ico"><Icon name={ar.icon} size={14} /></span>{ar.title}
            </button>
          {/each}
        {/if}
      {/each}
      <div class="cp-fill"></div>
      {#if data?.version}<div class="cp-ver">fileparty {data.version}</div>{/if}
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
        <div class="state muted">loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        {#if data.msg}
          <div class="dlg-msg">{data.msg}</div>
        {/if}
        {#if !data.ups.length && !data.dls.length}
          <div class="cp-card cp-quiet">nothing is moving right now — uploads in progress and big downloads show up here</div>
        {/if}
        {#if data.ups.length}<div class="cp-card">
        {#if data.ups.length}
          <h3>incoming files</h3>
          <table class="cp-tbl cp-xfer">
            <thead><tr><th>%</th><th>speed</th><th>eta</th><th>idle</th><th>dir</th><th>file</th></tr></thead>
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
          <h3>active downloads</h3>
          <table class="cp-tbl cp-xfer">
            <thead><tr><th>%</th><th>sent</th><th>speed</th><th>eta</th><th>idle</th><th>dir</th><th>file</th></tr></thead>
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

    {:else if tab === "account"}
      {#if loading}
        <div class="state muted">loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        {#if data.browse.length || data.upload.length}
          <div class="cp-card cp-cols2">
          {#if data.browse.length}
            <div class="cp-col">
              <h3>you can browse</h3>
              <ul class="cp-ul">
                {#each data.browse as vp}
                  <li><button class="link" onclick={() => go(vp)}>{vp}</button></li>
                {/each}
              </ul>
            </div>
          {/if}
          {#if data.upload.length}
            <div class="cp-col">
              <h3>you can upload to</h3>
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
          <h3>account</h3>
        <div class="cp-actions">
          <a class="btn" title="instructions for mounting this server as a local disk (WebDAV/FTP/rclone)" href={(API_BASE || "") + "/?hc"} target="_blank" rel="noopener">connect (WebDAV)</a>
          {#if data.chpw}
            <button class="btn" title="set a new password for this account" onclick={() => { pwForm = !pwForm; pwErr = ""; }}>change password</button>
          {/if}
          {#if data.acct}
            <button class="btn danger" title="end this account's session in every browser, not just here" disabled={busy === "lo"} onclick={doLogoutAll}>
              {busy === "lo" ? "…" : `log out "${data.acct}" everywhere`}
            </button>
          {/if}
        </div>
        {#if pwForm}
          <form class="cp-pw" onsubmit={doChpw}>
            <input type="password" autocomplete="new-password" placeholder="new password" bind:value={pw1} />
            <input type="password" autocomplete="new-password" placeholder="repeat it" bind:value={pw2} />
            <button class="btn primary" type="submit" disabled={busy === "pw" || !pw1}>{busy === "pw" ? "…" : "save"}</button>
            {#if pwErr}<div class="cp-pw-err">{pwErr}</div>{/if}
          </form>
        {/if}
        </div>
        <div class="cp-card">
          <h3>this browser</h3>
          <div class="cp-actions">
            <button class="btn" title="clear saved UI preferences and server-side display cookies" onclick={resetClient}>reset client settings</button>
          </div>
          {#if data.k304 !== null || data.no304 !== null}
            <p class="cp-note">cache workarounds, for a buggy proxy between you and the server</p>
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
        <div class="state muted">loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        <div class="cp-card">
          <h3>indexing</h3>
          <div class="cp-stats">
            {#each data.stats as [k, v]}
              <div class="cp-stat"><b>{v}</b><span>{STAT_NAMES[k] || k}</span></div>
            {/each}
          </div>
        </div>
        <div class="cp-card">
          <h3>volumes</h3>
              <table class="cp-tbl">
                <tbody>
                  {#each data.vols as v (v.vp)}
                    <tr>
                      <td><button class="link" onclick={() => go(v.vp)}>{v.vp}</button></td>
                      <td class="cp-status">{v.status}</td>
                      <td>
                        <button class="btn" title="rescan this volume's file index" disabled={busy === v.vp} onclick={() => scan(v.vp)}>
                          {busy === v.vp ? "…" : "rescan"}
                        </button>
                      </td>
                    </tr>
                  {/each}
                </tbody>
              </table>
        </div>
        <div class="cp-card">
          <h3>maintenance</h3>
          <div class="cp-actions">
            <a class="btn" title="show the state of all active server threads" href={stackUrl()} target="_blank" rel="noopener">dump stack</a>
            <button class="btn" title="reload accounts/volumes from the config files and rescan; global settings still need a restart" disabled={busy === "cfg"} onclick={doReloadCfg}>
              {busy === "cfg" ? "reloading…" : "reload config"}
            </button>
          </div>
        </div>
      {/if}

    {:else if tab === "shares"}
      {#if shares === null}
        <div class="state muted">loading…</div>
      {:else if shErr}
        <div class="fp-err">{shErr}</div>
      {:else if !shares.length}
        <div class="state muted">no active shares</div>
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
                <button class="btn" title="copy the share link" onclick={() => copyText(shareUrl(s), "link")}><Icon name="link" size={13} /> copy link</button>
                <button class="btn" title="show a QR code" onclick={() => (qrShare = s)}>qr code</button>
                {#if s.minLeft !== "inf"}
                  <button class="btn" title="extend by 1 hour" disabled={busy === "sh" + s.k} onclick={() => shareAct(s.k, 60, "extended by 1 hour")}>+1h</button>
                  <button class="btn" title="extend by 1 day" disabled={busy === "sh" + s.k} onclick={() => shareAct(s.k, 1440, "extended by 1 day")}>+1d</button>
                {/if}
                <span class="spacer"></span>
                <button class="btn danger" title="delete share" disabled={busy === "sh" + s.k} onclick={() => confirm(`delete the share ${s.k}? its link stops working for everyone`) && shareAct(s.k, "rm", "share deleted")}><Icon name="trash" size={13} /> delete</button>
              </div>
            </div>
          {/each}
        </div>
      {/if}

    {:else if tab === "uploads"}
      <form class="up-filter" onsubmit={(e) => { e.preventDefault(); loadRups(); }}>
        <input type="search" placeholder="filter by path…" bind:value={ruFilter} />
        <button class="btn" type="submit">filter</button>
        <span class="spacer"></span>
        {#if onUnpost}
          <button class="btn" type="button" title="delete files you recently uploaded yourself" onclick={() => { onclose(); onUnpost(); }}>unpost my uploads</button>
        {/if}
      </form>
      {#if rups === null}
        <div class="state muted">loading…</div>
      {:else if ruErr}
        <div class="fp-err">{ruErr}</div>
      {:else if !rups.length}
        <div class="state muted">no recent uploads</div>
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
        <div class="state muted">loading…</div>
      {:else if idpErr}
        <div class="fp-err">{idpErr}</div>
      {:else if !idp.length}
        <div class="state muted">the IdP cache is empty</div>
      {:else}
        <table class="cp-tbl cp-idp">
          <thead><tr><th>user</th><th>groups</th><th></th></tr></thead>
          <tbody>
            {#each idp as u (u.un)}
              <tr>
                <td>{u.un}</td>
                <td class="cp-status">{u.groups}</td>
                <td>
                  <button class="btn" title="remove this user from the identity-provider cache; they get re-added on their next visit" disabled={busy === "idp" + u.un} onclick={() => forget(u.un)}>forget</button>
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    {/if}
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
  /* Atlas's settings layout (see SettingsDialog.svelte), for the control panel */
  .cp-panel {
    width: min(96vw, 64rem); height: min(90vh, 46rem); display: flex; overflow: hidden; position: relative;
    background: var(--bg-alt); border: 1px solid var(--line); border-radius: 12px; box-shadow: var(--shadow-pop);
  }
  .cp-nav {
    flex: none; width: 232px; display: flex; flex-direction: column; gap: 1px; padding: 18px 10px 12px;
    background: var(--bg-app); border-right: 1px solid var(--line); overflow-y: auto;
  }
  .cp-title { font-size: 1.15rem; font-weight: 650; color: var(--heading); padding: 0 8px 4px; letter-spacing: -.01em; }
  .cp-who { display: flex; align-items: center; gap: 7px; padding: 0 8px 6px; font-size: 12.5px; color: var(--txt-dim); }
  .cp-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--txt-faint); flex: none; }
  .cp-dot.on { background: var(--ok); }
  .cp-group { margin: 14px 10px 4px; font-size: 10.5px; letter-spacing: .07em; text-transform: uppercase; color: var(--txt-faint); font-weight: 600; }
  .cp-navbtn {
    display: flex; gap: 10px; align-items: center; padding: 5px 8px; border: 0; border-radius: 6px;
    background: none; color: var(--txt); text-align: left; font-size: 14px;
  }
  .cp-navbtn:hover { background: var(--bg-hover); }
  .cp-navbtn.on { background: var(--accent-soft); font-weight: 600; }
  .cp-ico {
    flex: none; display: grid; place-items: center; width: 26px; height: 26px; border-radius: 6px;
    color: var(--txt-dim); background: var(--bg-elev); border: 1px solid var(--line);
  }
  .cp-navbtn.on .cp-ico { color: var(--accent); border-color: var(--accent); }
  .cp-fill { flex: 1; }
  .cp-ver { padding: 8px 8px 0; font-size: 11.5px; color: var(--txt-faint); font-family: var(--mono); }

  .cp-main { position: relative; flex: 1; min-width: 0; overflow-y: auto; padding: 30px 36px 40px; display: flex; flex-direction: column; gap: 14px; }
  .cp-tools { position: absolute; top: 14px; right: 14px; display: flex; gap: 4px; }
  .cp-tool { display: grid; place-items: center; width: 30px; height: 30px; border: 0; border-radius: 6px; background: none; color: var(--txt-dim); }
  .cp-tool:hover { background: var(--bg-hover); color: var(--txt); }
  .cp-pagehead h2 { display: flex; gap: 10px; align-items: center; margin: 0; font-size: 22px; letter-spacing: -.015em; color: var(--heading); }
  .cp-pagehead p { margin: 4px 0 0; color: var(--txt-dim); }
  .cp-card { padding: 14px 18px; border: 1px solid var(--line); border-radius: 8px; background: var(--bg-pane); }
  .cp-card h3 { margin: 0 0 8px; font-size: 11px; font-weight: 600; text-transform: uppercase; letter-spacing: .08em; color: var(--txt-dim); }
  .cp-stats { display: grid; grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr)); gap: 10px; }
  .cp-stat { display: flex; flex-direction: column; gap: 2px; padding: 10px 12px; border: 1px solid var(--line-soft); border-radius: 6px; background: var(--bg-alt); }
  .cp-stat b { font-size: 20px; font-weight: 650; color: var(--heading); font-variant-numeric: tabular-nums; }
  .cp-stat span { font-size: 12px; color: var(--txt-dim); }
  .cp-quiet { color: var(--txt-faint); font-size: 13px; }
  .cp-cols2 { display: grid; grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr)); gap: 18px; }
  .cp-note { margin: 12px 0 6px; font-size: 12.5px; color: var(--txt-faint); }

  @media (max-width: 720px) {
    .cp-panel { flex-direction: column; width: 100vw; height: 100dvh; border-radius: 0; border: 0; }
    .cp-nav { width: 100%; flex-direction: row; flex-wrap: wrap; gap: 4px; padding: 12px; border-right: 0; border-bottom: 1px solid var(--line); overflow: visible; }
    .cp-title { width: 100%; }
    .cp-who, .cp-group, .cp-fill, .cp-ver { display: none; }
    .cp-navbtn { padding: 4px 10px 4px 4px; }
    .cp-main { padding: 18px 16px 32px; }
  }
</style>
