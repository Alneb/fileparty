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
  let tab = $state(untrack(() => initialTab)); // overview | shares | uploads | idp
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
  let qrSvg = $derived(qrShare ? renderSVG(sharePrimaryUrl(qrShare), { border: 2 }) : "");

  // folder shares store vp ending in "/"; file shares don't. for folders we
  // want people to land in this app (lists, lightbox, search). for files the
  // direct copyparty URL is what's actually useful (works in curl, browsers
  // that don't run js, "save link as", inline media, etc.)
  const isFolderShare = (s) => !!(s && s.vp && s.vp.endsWith("/"));
  function shareUiUrl(k) {
    // keep ?server= / ?shr= / ?authportal=: without them a standalone deployment's recipient
    // targets the static host instead of the API.
    return location.origin + location.pathname + location.search + "#/" + shrPrefix() + "/" + k;
  }
  // the plain server URL; works without this UI (curl, other devices on the lan)
  function shareDirectUrl(s) {
    return (API_BASE || location.origin) + s.href;
  }
  // the "primary" URL to copy / QR for each share
  function sharePrimaryUrl(s) {
    return isFolderShare(s) ? shareUiUrl(s.k) : shareDirectUrl(s);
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
  function leftLabel(s) {
    if (s.minLeft === "inf") return "never expires";
    if (s.minLeft === "dead") return "expired";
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
  <div class="dlg cp-panel" role="dialog" aria-modal="true">
    <div class="cp-head">
      <span class="cp-head-ico"><Icon name="settings" size={18} /></span>
      <div class="cp-head-txt">
        <div class="dlg-title">control panel</div>
        {#if data}
          <div class="cp-status">
            {#if data.acct}logged in as <strong>{data.acct}</strong>{:else}not logged in{/if}
            {#if data.version} · copyparty {data.version}{/if}
          </div>
        {/if}
      </div>
      <button class="btn ghost cp-x" title="refresh all panel data" onclick={() => { reload(); if (shares !== null) loadShares(); if (rups !== null) loadRups(); if (idp !== null) loadIdp(); }}><Icon name="refresh" size={15} /></button>
      <button class="btn ghost cp-x" title="close" onclick={onclose}><Icon name="x" size={15} /></button>
    </div>

    <div class="cp-tabs">
      <button class="chip" class:active={tab === "overview"} onclick={() => setTab("overview")}>overview</button>
      <button class="chip" class:active={tab === "shares"} onclick={() => setTab("shares")}>shares</button>
      <button class="chip" class:active={tab === "uploads"} onclick={() => setTab("uploads")}>recent uploads</button>
      <button class="chip" class:active={tab === "tokens"} onclick={() => setTab("tokens")}>tokens</button>
      {#if data?.admin}
        <button class="chip" class:active={tab === "idp"} onclick={() => setTab("idp")}>idp cache</button>
      {/if}
    </div>

    <div class="cp-body">
    {#if tab === "overview"}
      {#if loading}
        <div class="state muted">loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else}
        {#if data.msg}
          <div class="dlg-msg">{data.msg}</div>
        {/if}

        {#if data.ups.length}
          <div class="cp-h">incoming files</div>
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

        {#if data.dls.length}
          <div class="cp-h">active downloads</div>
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

        {#if data.admin}
          <div class="cp-cols">
            <div class="cp-box">
              <div class="cp-h">server</div>
              <table class="cp-tbl">
                <tbody>
                  {#each data.stats as [k, v]}
                    <tr><td>{k}</td><td>{v}</td></tr>
                  {/each}
                </tbody>
              </table>
            </div>
            <div class="cp-box">
              <div class="cp-h">volumes</div>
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
          </div>
          <div class="cp-actions">
            <a class="btn" title="show the state of all active server threads" href={stackUrl()} target="_blank" rel="noopener">dump stack</a>
            <button class="btn" title="reload accounts/volumes from the config files and rescan; global settings still need a restart" disabled={busy === "cfg"} onclick={doReloadCfg}>
              {busy === "cfg" ? "reloading…" : "reload config"}
            </button>
          </div>
        {/if}

        <div class="cp-cols">
          {#if data.browse.length}
            <div class="cp-box">
              <div class="cp-h">you can browse</div>
              <ul class="cp-ul">
                {#each data.browse as vp}
                  <li><button class="link" onclick={() => go(vp)}>{vp}</button></li>
                {/each}
              </ul>
            </div>
          {/if}
          {#if data.upload.length}
            <div class="cp-box">
              <div class="cp-h">you can upload to</div>
              <ul class="cp-ul">
                {#each data.upload as vp}
                  <li><button class="link" onclick={() => go(vp)}>{vp}</button></li>
                {/each}
              </ul>
            </div>
          {/if}
        </div>

        <div class="cp-h">other</div>
        <div class="cp-actions">
          <a class="btn" title="instructions for mounting this server as a local disk (WebDAV/FTP/rclone)" href={(API_BASE || "") + "/?hc"} target="_blank" rel="noopener">connect (WebDAV)</a>
          {#if data.chpw}
            <button class="btn" title="set a new password for this account" onclick={() => { pwForm = !pwForm; pwErr = ""; }}>change password</button>
          {/if}
          <button class="btn" title="clear saved UI preferences and server-side display cookies" onclick={resetClient}>reset client settings</button>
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

        {#if data.k304 !== null || data.no304 !== null}
          <div class="cp-h">cache workarounds</div>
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
                <button class="link cp-share-key" title="open this share in the file explorer" onclick={() => go("/" + shrPrefix() + "/" + s.k)}>{s.k}</button>
                <span class="spacer"></span>
                <span class="cp-badge" title="permissions granted to whoever opens the link">{s.perms}</span>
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
                <button class="btn" title="copy a link that opens the share in this app" onclick={() => copyText(shareUiUrl(s.k), "app link")}><Icon name="link" size={13} /> app link</button>
                <button class="btn" title="copy the plain server link; works without this app (curl, other devices)" onclick={() => copyText(shareDirectUrl(s), "direct link")}><Icon name="external" size={13} /> direct link</button>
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
      <TokensTab {flash} />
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
    </div>

    <div class="dlg-btns">
      <button class="btn ghost" onclick={onclose}>close</button>
    </div>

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
