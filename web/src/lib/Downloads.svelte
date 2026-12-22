<script>
  // The Downloads page: paste a link, a curl/wget/aria2c command or a magnet link and the server
  // fetches it into a folder; qBittorrent's torrents are in the same list.
  import { onDestroy, untrack } from "svelte";
  import { listDownloads, checkDownload, addDownload, downloadAction, humanSize } from "./api.js";
  import { fmtTs } from "./settings.svelte.js";
  import Icon from "./Icon.svelte";

  let { onclose, navigate, flash, pickFolder, ask, here = "/", canWrite = false, onfinished = null } = $props();

  let data = $state(null);
  let err = $state("");
  let text = $state("");
  let name = $state("");
  let dir = $state("");
  let found = $state([]);
  let checking = $state(false);
  let adding = $state(false);
  let busy = $state("");
  let filter = $state("all");
  let file = $state(null); // a .torrent: { name, b64 }
  let dragging = $state(false);
  let fileInput = $state(null);

  const ACTIVE = ["queued", "downloading", "searching", "checking"];
  const WORDS = {
    queued: "waiting", downloading: "downloading", searching: "finding peers", checking: "checking",
    paused: "paused", seeding: "seeding", done: "done", failed: "failed",
  };
  const VIA = { aria2: "aria2", curl: "curl", qbittorrent: "qBittorrent" };
  const inGroup = {
    all: () => true,
    active: (r) => ACTIVE.includes(r.state) || r.state === "paused",
    done: (r) => r.state === "done" || r.state === "seeding",
    failed: (r) => r.state === "failed",
  };

  let rows = $derived(data?.rows ?? []);
  let counts = $derived(Object.fromEntries(Object.entries(inGroup).map(([k, f]) => [k, rows.filter(f).length])));
  let shown = $derived(rows.filter(inGroup[filter]));
  let down = $derived(rows.reduce((a, r) => a + r.speed, 0));
  let up = $derived(rows.reduce((a, r) => a + r.up, 0));
  let clearable = $derived(rows.filter((r) => r.kind === "file" && (r.state === "done" || r.state === "failed")));
  let torrentAsked = $derived(!!file || found.some((f) => f.kind === "torrent"));
  let oneFile = $derived(!file && found.length === 1 && found[0].kind === "file");
  let ready = $derived(!!file || found.some((f) => !f.error));
  let qbFolders = $derived(data?.qbittorrent?.folders ?? []);

  // the list, more often while something moves
  let timer = 0;
  let gone = false;
  let was = new Map();
  async function load() {
    clearTimeout(timer);
    try {
      const d = await listDownloads();
      if (gone) return;
      if (!d) {
        err = "downloads are not available for this account";
      } else {
        err = "";
        if (!dir) {
          dir = untrack(() => d.dir || (canWrite ? here : "")) || d.qbittorrent?.folders?.[0] || "/";
        }
        for (const r of d.rows) {
          if (r.dir && inGroup.done(r) && ACTIVE.includes(was.get(r.id))) onfinished?.(r.dir);
        }
        was = new Map(d.rows.map((r) => [r.id, r.state]));
        data = d;
      }
    } catch (e) {
      if (gone) return;
      err = e.message || String(e);
    }
    const moving = data?.rows.some((r) => ACTIVE.includes(r.state) || r.up > 0);
    timer = setTimeout(load, document.hidden ? 15000 : moving ? 1500 : 6000);
  }
  load();
  const onVisible = () => !document.hidden && load();
  document.addEventListener("visibilitychange", onVisible);
  onDestroy(() => {
    gone = true;
    clearTimeout(timer);
    clearTimeout(checkTimer);
    document.removeEventListener("visibilitychange", onVisible);
  });

  // what the text is, shown while it is typed
  let checkTimer = 0;
  let checkNo = 0;
  function changed() {
    clearTimeout(checkTimer);
    const no = ++checkNo;
    if (!text.trim()) {
      found = [];
      checking = false;
      return;
    }
    checking = true;
    checkTimer = setTimeout(async () => {
      let f;
      try {
        f = await checkDownload(text);
      } catch (e) {
        f = [{ kind: "error", title: "", error: e.message || String(e) }];
      }
      if (no !== checkNo) return;
      found = f;
      checking = false;
    }, 250);
  }

  async function takeFile(f) {
    if (!f) return;
    if (!/\.torrent$/i.test(f.name)) return flash?.("only .torrent files can be added here", "error");
    if (f.size > 16 << 20) return flash?.("this torrent file is too large", "error");
    const b = new Uint8Array(await f.arrayBuffer());
    let s = "";
    for (let i = 0; i < b.length; i += 0x8000) s += String.fromCharCode(...b.subarray(i, i + 0x8000));
    file = { name: f.name, b64: btoa(s) };
  }

  async function start() {
    if (adding || !ready) return;
    adding = true;
    try {
      const r = await addDownload({
        text,
        dir,
        name: oneFile && name.trim() ? name.trim() : undefined,
        torrent: file?.b64,
      });
      if (r.errors.length) flash?.(`${r.added} added, ${r.errors.length} not: ${r.errors[0]}`, "error");
      text = "";
      name = "";
      file = null;
      changed();
      filter = "all";
      await load();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      adding = false;
    }
  }

  async function act(r, action) {
    if (action === "remove" && ACTIVE.concat("paused").includes(r.state) && r.kind === "file") {
      if (!(await ask({ title: "stop this download?", message: `"${r.title}" is not finished; what was received so far is deleted.`, ok: "stop and delete", danger: true }))) return;
    }
    if (action === "remove-files") {
      if (!(await ask({ title: "delete the torrent and its files?", message: `"${r.title}" and everything it downloaded are deleted from the disk.`, ok: "delete", danger: true }))) return;
    }
    busy = r.id;
    try {
      await downloadAction(r.id, action);
      await load();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = "";
    }
  }

  async function clearDone() {
    busy = "clear";
    try {
      await Promise.all(clearable.map((r) => downloadAction(r.id, "remove")));
    } catch (e) {
      flash?.(e.message || String(e), "error");
    }
    busy = "";
    load();
  }

  async function chooseDir() {
    const p = await pickFolder({ title: "save downloads in", ok: "save here", start: dir });
    if (p) dir = p;
  }

  function open(r) {
    const p = r.dir;
    if (!p) return;
    onclose();
    navigate(p);
  }

  function left(s) {
    if (s == null) return "";
    if (s < 90) return `${s} s left`;
    if (s < 5400) return `${Math.round(s / 60)} min left`;
    if (s < 172800) return `${(s / 3600).toFixed(1)} h left`;
    return `${Math.round(s / 86400)} days left`;
  }
  const pct = (r) => (r.total ? Math.min(100, (100 * r.done) / r.total) : null);

  function details(r) {
    const d = [];
    if (r.state === "done") d.push(humanSize(r.total ?? r.done), r.finished ? fmtTs(r.finished) : "");
    else {
      d.push(r.total ? `${humanSize(r.done)} of ${humanSize(r.total)}` : r.done ? humanSize(r.done) : "");
      if (r.speed) d.push(humanSize(r.speed) + "/s");
      if (r.up) d.push("↑ " + humanSize(r.up) + "/s");
      if (r.state === "downloading") d.push(left(r.eta));
      if (r.peers && r.state !== "paused") d.push(`${r.peers} peer${r.peers === 1 ? "" : "s"}`);
    }
    return d.filter(Boolean).join(" · ");
  }

  function onKey(e) {
    if (e.key === "Escape" && !e.defaultPrevented && !document.querySelector(".dlg-wrap:not(.dl-wrap)")) {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div
  class="dlg-wrap dl-wrap"
  role="presentation"
  ondragover={(e) => { e.preventDefault(); e.stopPropagation(); dragging = true; }}
  ondragleave={(e) => { if (e.target === e.currentTarget) dragging = false; }}
  ondrop={(e) => {
    e.preventDefault();
    e.stopPropagation();
    dragging = false;
    if (e.dataTransfer.files.length) takeFile(e.dataTransfer.files[0]);
    else {
      const t = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain");
      if (t) { text = t; changed(); }
    }
  }}>
  <div class="dl-page" class:dragging role="dialog" aria-modal="true" aria-label="downloads">
    <header class="dl-head">
      <button class="dl-x" title="back to the files (Esc)" aria-label="back to the files" onclick={onclose}><Icon name="arrow-left" size={18} /></button>
      <div>
        <h2>Downloads</h2>
        <p>The server fetches the file, so you can close this page.</p>
      </div>
      <span class="spacer"></span>
      {#if down || up}
        <span class="dl-rate" title="all downloads together">{#if down}↓ {humanSize(down)}/s{/if}{#if up}&nbsp; ↑ {humanSize(up)}/s{/if}</span>
      {/if}
    </header>

    <form class="dl-add" onsubmit={(e) => { e.preventDefault(); start(); }}>
      <!-- svelte-ignore a11y_autofocus -->
      <textarea
        autofocus
        rows="3"
        spellcheck="false"
        autocapitalize="off"
        aria-label="what to download"
        placeholder={data?.qbittorrent ? "A link, a magnet link or a curl command" : "A link or a curl command"}
        bind:value={text}
        oninput={changed}
        onkeydown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); start(); } }}></textarea>

      {#if found.length || file}
        <ul class="dl-found" aria-live="polite">
          {#if file}
            <li>
              <span class="dl-tag">torrent</span><span class="dl-ftitle">{file.name}</span>
              <button type="button" class="dl-mini" title="leave this file out" aria-label="leave this file out" onclick={() => (file = null)}><Icon name="x" size={13} /></button>
            </li>
          {/if}
          {#each found.slice(0, 8) as f, i (i)}
            <li class:bad={!!f.error}>
              {#if f.error}
                <Icon name="warn" size={14} /><span class="dl-ftitle">{f.title ? f.title + ": " : ""}{f.error}</span>
              {:else}
                <span class="dl-tag">{f.kind === "torrent" ? "torrent" : "file"}</span>
                <span class="dl-ftitle" title={f.from}>{f.title}</span>
                <span class="dl-via">with {VIA[f.engine] ?? f.engine}</span>
              {/if}
            </li>
          {/each}
          {#if found.length > 8}<li class="dl-via">and {found.length - 8} more</li>{/if}
        </ul>
      {/if}

      <div class="dl-opts">
        <button type="button" class="btn dl-dir" title="choose the folder to save in" onclick={chooseDir}><Icon name="folder" size={14} /> <span>{dir || "…"}</span></button>
        {#if oneFile}
          <input class="dl-name" type="text" aria-label="file name" placeholder="name: {found[0].title}" bind:value={name} />
        {/if}
        {#if data?.qbittorrent}
          <button type="button" class="btn" title="add a .torrent file (or drop it on this page)" onclick={() => fileInput.click()}><Icon name="file-plus" size={14} /> .torrent</button>
          <input bind:this={fileInput} type="file" accept=".torrent,application/x-bittorrent" hidden onchange={(e) => { takeFile(e.target.files[0]); e.target.value = ""; }} />
        {/if}
        <span class="spacer"></span>
        <button class="btn primary" type="submit" disabled={!ready || adding || checking}>{adding ? "adding…" : "download"}</button>
      </div>
      {#if torrentAsked && qbFolders.length && !qbFolders.some((f) => f === "/" || dir === f || dir.startsWith(f + "/"))}
        <div class="dl-hint">
          qBittorrent can only save in
          {#each qbFolders as f (f)}<button type="button" class="link" onclick={() => (dir = f)}>{f}</button> {/each}
        </div>
      {/if}
    </form>

    {#if data?.qbittorrent && !data.qbittorrent.ok}
      <div class="fp-err">Torrents are missing from this list. {data.qbittorrent.error}</div>
    {/if}
    {#if err}<div class="fp-err">{err}</div>{/if}

    {#if data}
      <div class="dl-bar">
        <div class="dl-tabs" role="group" aria-label="show">
          {#each [["all", "All"], ["active", "Active"], ["done", "Finished"], ["failed", "Failed"]] as [k, w] (k)}
            <button class:on={filter === k} aria-pressed={filter === k} onclick={() => (filter = k)}>{w}{#if counts[k]}<span>{counts[k]}</span>{/if}</button>
          {/each}
        </div>
        <span class="spacer"></span>
        {#if clearable.length}
          <button class="link" title="takes finished and failed downloads off this list; the files stay" disabled={busy === "clear"} onclick={clearDone}>clear finished</button>
        {/if}
      </div>

      {#if !shown.length}
        <div class="dl-empty">{rows.length ? "nothing here" : "nothing downloaded yet"}</div>
      {/if}
      <ul class="dl-list">
        {#each shown as r (r.id)}
          <li class="dl-row" data-state={r.state}>
            <div class="dl-top">
              {#if r.dir}
                <button class="dl-title link" title="open {r.dir}" onclick={() => open(r)}>{r.title}</button>
              {:else}
                <span class="dl-title">{r.title}</span>
              {/if}
              <span class="dl-state">{WORDS[r.state] ?? r.state}</span>
              <span class="dl-acts">
                {#if ACTIVE.includes(r.state) || r.state === "seeding"}
                  <button title={r.state === "seeding" ? "stop seeding" : "pause"} aria-label="pause" disabled={busy === r.id} onclick={() => act(r, "pause")}><Icon name="pause" size={14} /></button>
                {:else if r.state === "paused"}
                  <button title="resume" aria-label="resume" disabled={busy === r.id} onclick={() => act(r, "resume")}><Icon name="play" size={14} /></button>
                {:else if r.state === "failed"}
                  <button title="try again" aria-label="try again" disabled={busy === r.id} onclick={() => act(r, "resume")}><Icon name="refresh" size={14} /></button>
                {/if}
                {#if r.kind === "torrent"}
                  <button title="remove from qBittorrent, keep the files" aria-label="remove, keep the files" disabled={busy === r.id} onclick={() => act(r, "remove")}><Icon name="x" size={14} /></button>
                  <button title="remove and delete its files" aria-label="remove and delete its files" disabled={busy === r.id} onclick={() => act(r, "remove-files")}><Icon name="trash" size={14} /></button>
                {:else}
                  <button title={r.state === "done" ? "take off this list (the file stays)" : "stop and remove"} aria-label="remove" disabled={busy === r.id} onclick={() => act(r, "remove")}><Icon name="x" size={14} /></button>
                {/if}
              </span>
            </div>
            {#if !["done", "seeding", "failed"].includes(r.state)}
              <div class="dl-prog" class:unknown={pct(r) === null && r.state === "downloading"} role="progressbar" aria-label="progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={pct(r) === null ? undefined : Math.round(pct(r))}><i style:width="{pct(r) ?? 0}%"></i></div>
            {/if}
            {#if r.error}<div class="dl-err">{r.error}</div>{/if}
            <div class="dl-sub">
              {#if details(r)}<span>{details(r)}</span>{/if}
              <span class="dl-where" title={r.from ?? undefined}>{r.dir ? "in " + r.dir : ""} with {VIA[r.engine]}{data.admin && r.owner ? ", for " + r.owner : ""}</span>
            </div>
          </li>
        {/each}
      </ul>
    {:else if !err}
      <div class="dl-empty">loading…</div>
    {/if}
  </div>
</div>

<style>
  .dl-wrap { padding: 0; background: var(--bg-alt); overflow-y: auto; }
  .dl-page {
    width: 100%; max-width: 60rem; min-height: 100%; height: max-content; box-sizing: border-box; display: flex;
    flex-direction: column; gap: 14px; padding: 26px 28px 40px;
  }
  .spacer { flex: 1; }
  .dl-page.dragging { outline: 2px dashed var(--accent); outline-offset: -8px; }
  .dl-head { display: flex; align-items: flex-start; gap: 10px; }
  .dl-head h2 { display: flex; gap: 10px; align-items: center; margin: 0; font-size: 22px; letter-spacing: -.015em; color: var(--heading); }
  .dl-head p { margin: 4px 0 0; color: var(--txt-dim); font-size: 13.5px; }
  .dl-rate { padding-top: 6px; font-size: 13px; color: var(--txt-dim); font-variant-numeric: tabular-nums; white-space: nowrap; }
  .dl-x, .dl-acts button, .dl-mini { display: grid; place-items: center; border: 0; border-radius: 6px; background: none; color: var(--txt-dim); cursor: pointer; }
  .dl-x { width: 30px; height: 30px; flex: none; }
  .dl-x:hover, .dl-acts button:hover:not(:disabled), .dl-mini:hover { background: var(--bg-hover); color: var(--txt); }
  .dl-add { display: flex; flex-direction: column; gap: 10px; padding: 14px; border: 1px solid var(--line); border-radius: 8px; background: var(--bg-pane); }
  .dl-add textarea { width: 100%; box-sizing: border-box; resize: vertical; min-height: 4.4em; font: 13px/1.5 var(--mono); padding: 9px 11px; border-radius: 6px; border: 1px solid var(--line); background: var(--bg-2); color: var(--txt); }
  .dl-found { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 5px; font-size: 13px; }
  .dl-found li { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .dl-found .bad { color: var(--err); align-items: flex-start; }
  .dl-found .bad .dl-ftitle { white-space: normal; overflow-wrap: anywhere; }
  .dl-tag { flex: none; padding: 0 7px; border-radius: 999px; font-size: 11px; background: var(--accent-soft); color: var(--txt); }
  .dl-ftitle { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-via { flex: none; color: var(--txt-faint); font-size: 12px; }
  .dl-opts { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .dl-dir { display: inline-flex; align-items: center; gap: 6px; max-width: 20rem; }
  .dl-dir span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-name { flex: 1 1 10rem; min-width: 0; padding: 5px 9px; border-radius: 6px; border: 1px solid var(--line); background: var(--bg-2); color: var(--txt); font-size: 13px; }
  .dl-hint { font-size: 12.5px; color: var(--txt-dim); }
  .dl-bar { display: flex; align-items: center; gap: 8px; }
  .dl-tabs { display: flex; gap: 2px; }
  .dl-tabs button { border: 0; background: none; color: var(--txt-dim); padding: 4px 10px; border-radius: 6px; font-size: 13px; cursor: pointer; }
  .dl-tabs button:hover { background: var(--bg-hover); }
  .dl-tabs button.on { background: var(--accent-soft); color: var(--txt); font-weight: 600; }
  .dl-tabs span { margin-left: 6px; font-size: 11.5px; color: var(--txt-faint); font-variant-numeric: tabular-nums; }
  .dl-empty { padding: 28px 0; text-align: center; color: var(--txt-faint); font-size: 13.5px; }
  .dl-list { list-style: none; margin: 0; padding: 0; }
  .dl-row { padding: 11px 0; border-top: 1px solid var(--line-soft); }
  .dl-row:first-child { border-top: 0; }
  .dl-top { display: flex; align-items: center; gap: 10px; }
  .dl-title { flex: 1; min-width: 0; text-align: left; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 14px; color: var(--txt); }
  .dl-state { flex: none; font-size: 12px; color: var(--txt-dim); }
  .dl-row[data-state="downloading"] .dl-state { color: var(--accent); }
  .dl-row[data-state="done"] .dl-state, .dl-row[data-state="seeding"] .dl-state { color: var(--ok); }
  .dl-row[data-state="failed"] .dl-state, .dl-err { color: var(--err); }
  .dl-acts { display: flex; gap: 2px; flex: none; }
  .dl-acts button { width: 28px; height: 28px; }
  .dl-prog { height: 5px; margin: 7px 0 2px; border-radius: 999px; overflow: hidden; background: var(--line); }
  .dl-prog i { display: block; height: 100%; border-radius: inherit; background: var(--accent); transition: width .5s ease; }
  .dl-row[data-state="paused"] .dl-prog i { background: var(--txt-faint); }
  .dl-prog.unknown i { width: 30% !important; animation: dl-slide 1.4s ease-in-out infinite alternate; }
  @keyframes dl-slide { to { transform: translateX(233%); } }
  @media (prefers-reduced-motion: reduce) { .dl-prog.unknown i { animation: none; } }
  .dl-err { font-size: 12.5px; margin-top: 4px; overflow-wrap: anywhere; }
  .dl-sub { display: flex; flex-wrap: wrap; gap: 2px 14px; margin-top: 4px; font-size: 12px; color: var(--txt-dim); font-variant-numeric: tabular-nums; }
  .dl-where { color: var(--txt-faint); overflow-wrap: anywhere; }
  @media (max-width: 720px) {
    .dl-page { padding: 16px 14px 28px; }
    .dl-acts button { width: 36px; height: 36px; }
    .dl-dir { max-width: 60vw; }
    .dl-name { flex-basis: 100%; }
    .dl-add textarea { font-size: 16px; }
  }
</style>
