<script>
  // The Downloads page: paste a link, a curl/wget/aria2c command or a magnet link and the server
  // fetches it into a folder; qBittorrent's torrents are in the same table, with their options.
  import { copyText } from "./copy.js";
  import { onDestroy, tick, untrack } from "svelte";
  import { listDownloads, downloadAction, humanSize } from "./api.js";
  import { ACTIVE, GROUPS, COLUMNS, KIND, VIA, site, stateWord, pct, pctWord, ratioWord, rate, span, sorted } from "./downloads.js";
  import FileIcon from "./FileIcon.svelte";
  import FolderIcon from "./FolderIcon.svelte";
  import { fileKind } from "./api.js";
  import { phone } from "./phone.svelte.js";
  import Icon from "./Icon.svelte";
  import Menu from "./Menu.svelte";
  import DownloadAdd from "./DownloadAdd.svelte";
  import DownloadDetails from "./DownloadDetails.svelte";

  let { onclose, navigate, flash, pickFolder, ask, here = "/", canWrite = false, onfinished = null, onactive = null, query = $bindable("") } = $props();

  let data = $state.raw(null);
  let err = $state("");
  let text = $state("");
  let dir = $state("");
  let busy = $state(false);
  let dragging = $state(false);

  // how the table looks, kept in this browser
  const KEY = "cpp-downloads-2";
  let look = $state({ view: "list", h: 330, sort: "added", desc: true, cols: COLUMNS.filter((c) => c.on).map((c) => c.key) });
  try { Object.assign(look, JSON.parse(localStorage.getItem(KEY)) ?? {}); } catch { /* the first look */ }
  $effect(() => { const s = JSON.stringify(look); try { localStorage.setItem(KEY, s); } catch { /* not kept */ } });

  let group = $state("all");
  let only = $state({}); // { c: category, t: tag, k: tracker, v: program }, each once
  let adding = $state(false); // the pop-up to add is open
  let torrents = $state([]); // the .torrent files in it
  let picked = $state.raw(new Set());
  let current = $state(""); // the row whose details are open
  let menu = $state(null); // { x, y }

  let rows = $derived(data?.rows ?? []);
  let qb = $derived(data?.qbittorrent);
  let server = $derived(qb?.server);
  let counts = $derived(Object.fromEntries(GROUPS.map(([k, , f]) => [k, rows.filter(f).length])));
  const uniq = (l) => [...new Set(l.filter(Boolean))].sort();
  let categories = $derived(uniq(rows.map((r) => r.torrent?.category)));
  let tags = $derived(uniq(rows.flatMap((r) => r.torrent?.tags ?? [])));
  let trackers = $derived(uniq(rows.map((r) => r.torrent?.tracker)));
  let sites = $derived(uniq(rows.map(site)));
  let kinds = $derived(uniq(rows.map((r) => r.kind)));
  let engines = $derived(uniq(rows.map((r) => r.engine)));
  const HAS = {
    c: (r, v) => r.torrent?.category === v,
    t: (r, v) => !!r.torrent?.tags.includes(v),
    k: (r, v) => r.torrent?.tracker === v,
    v: (r, v) => r.engine === v,
    n: (r, v) => r.kind === v,
    s: (r, v) => site(r) === v,
  };
  const lab = (p, v) => (p === "v" ? VIA[v] : p === "n" ? KIND[v] : v);
  const fits = (r) => Object.entries(only).every(([k, v]) => HAS[k](r, v));
  const narrow = (k, v) => {
    const { [k]: was, ...rest } = only;
    only = was === v ? rest : { ...rest, [k]: v };
  };
  // the side bar's lists, the ones with a choice in them
  let lists = $derived([
    ["Kind", "n", kinds.length > 1 ? kinds : [], "link"],
    ["Sites", "s", sites, "external"],
    ["Categories", "c", categories, "folder"],
    ["Tags", "t", tags, "tag"],
    ["Trackers", "k", trackers.length > 1 ? trackers : [], "share"],
    ["Fetched with", "v", engines.length > 1 ? engines : [], "download"],
  ].filter(([, , l]) => l.length));
  const GROUP_ICON = { all: "list", down: "download", seeding: "upload", paused: "pause", moving: "play", done: "check", failed: "warn" };
  let filters = $derived(Object.entries(only));
  let sortHead = $derived(look.sort === "name" ? "name" : (COLUMNS.find((c) => c.key === look.sort)?.head ?? "").toLowerCase());
  let shown = $derived.by(() => {
    const g = GROUPS.find(([k]) => k === group)[2];
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    const l = rows.filter((r) => g(r) && fits(r) && words.every((w) => r.title.toLowerCase().includes(w)));
    return sorted(l, look.sort, look.desc);
  });
  // the numbers a download has: a link has no seeds, a torrent no site
  const fields = (r) => cols.filter((c) => !c.only || c.only === r.kind);
  const groups = $derived(GROUPS.filter(([k]) => k !== "seeding" || qb));
  let cols = $derived(COLUMNS.filter((c) => look.cols.includes(c.key)));
  let down = $derived(rows.reduce((a, r) => a + r.speed, 0));
  let up = $derived(rows.reduce((a, r) => a + r.up, 0));
  // what "Clear finished" takes off the list: links that ended, and torrents that finished and no longer seed
  let clearable = $derived(rows.filter((r) => r.state === "done" || (r.kind === "file" && r.state === "failed")));
  async function clearFinished() {
    const list = clearable;
    const t = list.filter((r) => r.kind === "torrent").length;
    if (t && !(await ask({ title: "Clear finished?", message: `${list.length === 1 ? "1 download leaves" : `${list.length} downloads leave`} the list${t === list.length ? "" : `, ${t} of them torrents`}. Torrents leave qBittorrent too. No file is deleted, and what is still seeding stays.`, ok: "Clear" }))) return;
    act(list, "remove");
  }
  let open = $derived(rows.find((r) => r.id === current));
  let chosen = $derived(rows.filter((r) => picked.has(r.id)));

  // the last minutes' speeds, for the line in the header
  const KEEP = 80;
  let speeds = $state.raw([]);
  const line = (i) => {
    const top = Math.max(1, ...speeds.flat());
    return speeds.map((s, x) => `${(x * 160) / (speeds.length - 1)},${(30 - (28 * s[i]) / top).toFixed(1)}`).join(" ");
  };

  // the list, more often while something moves
  let timer = 0;
  let gone = false;
  let missed = 0; // refreshes in a row without an answer
  let was = new Map();
  async function load() {
    clearTimeout(timer);
    try {
      const d = await listDownloads();
      if (gone) return;
      missed = 0;
      if (!d) {
        err = "Downloads are not available for this account";
      } else {
        err = "";
        if (!dir) dir = untrack(() => d.dir || (canWrite ? here : "")) || d.qbittorrent?.folders?.[0] || "/";
        for (const r of d.rows) {
          if (r.dir && (r.state === "done" || r.state === "seeding") && ACTIVE.includes(was.get(r.id))) onfinished?.(r.dir);
        }
        was = new Map(d.rows.map((r) => [r.id, r.state]));
        data = d;
        speeds = [...speeds, [d.rows.reduce((a, r) => a + r.speed, 0), d.rows.reduce((a, r) => a + r.up, 0)]].slice(-KEEP);
        if (picked.size) picked = new Set([...picked].filter((i) => was.has(i)));
        onactive?.(d.rows.filter((r) => ACTIVE.includes(r.state)).length);
      }
    } catch (e) {
      if (gone) return;
      // a lost refresh is only asked for again; the list stays and says so after the third
      missed++;
      if (!data) err = e.message || String(e);
      else if (missed > 2) err = "No answer from the server for a while; this list may be old. Trying again.";
    }
    const moving = data?.rows.some((r) => ACTIVE.includes(r.state) || r.up > 0);
    timer = setTimeout(load, document.hidden ? 15000 : missed ? 2000 : moving ? 1500 : 6000);
  }
  load();
  const onVisible = () => !document.hidden && load();
  document.addEventListener("visibilitychange", onVisible);
  onDestroy(() => {
    gone = true;
    clearTimeout(timer);
    document.removeEventListener("visibilitychange", onVisible);
  });

  // a link pasted anywhere on the page goes into the field
  function onPaste(e) {
    if (/^(INPUT|TEXTAREA)$/.test(e.target.tagName) || document.querySelector(".dlg-wrap:not(.dl-wrap)")) return;
    const s = e.clipboardData?.getData("text/plain");
    if (!s?.trim()) return;
    e.preventDefault();
    text = s;
    adding = true;
  }

  function again(r) {
    text = r.from;
    if (r.dir) dir = r.dir;
    adding = true;
  }

  const names = (l) => (l.length === 1 ? `"${l[0].title}"` : `${l.length} downloads`);
  async function act(list, action, value) {
    if (action === "remove" && list.some((r) => r.kind === "file" && ACTIVE.concat("paused").includes(r.state))) {
      if (!(await ask({ title: "Stop and remove?", message: `What was received of ${names(list)} so far is deleted if it is not finished.`, ok: "Stop and delete", danger: true }))) return;
    }
    if (action === "remove-files") {
      list = list.filter((r) => r.kind === "torrent");
      if (!(await ask({ title: "Delete the torrent and its files?", message: `${names(list)} and everything downloaded with it are deleted from the disk.`, ok: "Delete", danger: true }))) return;
    }
    busy = true;
    const bad = [];
    for (const r of list) {
      try {
        await downloadAction(r.id, action, value);
      } catch (e) {
        bad.push(e.message || String(e));
      }
    }
    busy = false;
    if (bad.length) flash?.(bad.length === 1 ? bad[0] : `${bad.length} of ${list.length} failed: ${bad[0]}`, "error");
    await load();
  }

  async function askCategory(l) {
    const a = await ask({ title: "Category", message: qb?.categories?.length ? `There are: ${qb.categories.join(", ")}` : "", input: true, value: l[0].torrent.category, check: "No category", ok: "Set" });
    if (a) act(l, "category", a.checked ? "" : a.value);
  }
  async function askTag(l) {
    const a = await ask({ title: "Add tags", message: "Several are separated by commas.", input: true, ok: "Add" });
    if (a) act(l, "tag", a);
  }
  async function askRename(r) {
    const a = await ask({ title: "Rename in the list", message: "The files keep their names.", input: true, value: r.title, ok: "Rename" });
    if (a) act([r], "rename", a);
  }
  async function askMove(l) {
    const p = await pickFolder({ title: "Move the files to", ok: "Move here", start: l[0].dir ?? dir });
    if (p) act(l, "move", p);
  }
  async function askLimits() {
    const kb = (n) => (n > 0 ? Math.round(n / 1024) : 0);
    const a = await ask({ title: "Limits for all torrents", message: "Down and up in KB/s, 0 for none. For example: 5000 500", input: true, value: `${kb(server.dl_rate_limit)} ${kb(server.up_rate_limit)}`, ok: "Set" });
    if (!a) return;
    const n = a.split(/[\s,/]+/).map(Number);
    if (n.length !== 2 || n.some((x) => !(x >= 0))) return flash?.("Two numbers are needed: down and up", "error");
    act([{ id: "qbittorrent" }], "limits", { down: Math.round(n[0] * 1024), up: Math.round(n[1] * 1024) });
  }
  const copy = (t) => copyText(t).then((ok) => (ok ? flash?.("Copied") : flash?.("Could not copy", "error")));

  function goTo(r) {
    if (!r.dir) return;
    onclose();
    navigate(r.dir);
  }

  let anchor = "";
  function pick(r, ev) {
    if (ev?.shiftKey && anchor) {
      const ids = shown.map((x) => x.id);
      const [a, b] = [ids.indexOf(anchor), ids.indexOf(r.id)].sort((x, y) => x - y);
      if (a >= 0) { picked = new Set(ids.slice(a, b + 1)); return; }
    }
    const s = new Set(picked);
    s.has(r.id) ? s.delete(r.id) : s.add(r.id);
    picked = s;
    anchor = last = r.id;
  }
  // a click takes the row and shows its details; again, and it lets go. With Ctrl or Shift, or on a
  // phone with some already taken, it adds to the selection
  function click(r, ev) {
    if (ev.ctrlKey || ev.metaKey || ev.shiftKey || (phone.on && picked.size)) return pick(r, ev);
    if (phone.on) { current = r.id; return; }
    const same = picked.size === 1 && picked.has(r.id) && current === r.id;
    only1(same ? null : r);
  }
  function only1(r) {
    picked = new Set(r ? [r.id] : []);
    current = r?.id ?? "";
    if (r) anchor = last = r.id;
  }
  const range = (r) => { const s = shown.map((x) => x.id), [a, b] = [s.indexOf(anchor), s.indexOf(r.id)].sort((x, y) => x - y); if (a >= 0) picked = new Set(s.slice(a, b + 1)); };
  // pressing on a row and drawing over others takes them all
  const press = (r, e) => { if (e.button === 0 && e.pointerType === "mouse" && !e.shiftKey && !e.target.closest("input, .dl-acts")) { anchor = r.id; drawing = true; } };
  const over = (r, e) => { if (drawing && e.buttons === 1 && (r.id !== anchor || picked.size > 1)) range(r); };
  let drawing = false;
  function step(by, extend) {
    const s = shown, at = s.findIndex((x) => x.id === (last || current));
    const to = s[Math.max(0, Math.min(s.length - 1, at < 0 ? 0 : at + by))];
    if (!to) return;
    if (extend && anchor) range(to); else only1(to);
    last = to.id;
    tick().then(() => document.querySelector(`.dl-main [data-id="${CSS.escape(to.id)}"]`)?.scrollIntoView({ block: "nearest" }));
  }
  let last = ""; // where the arrow keys are
  // the details' height, drawn by its upper edge
  function resize(e) {
    const el = e.currentTarget, y = e.clientY, h = el.parentElement.offsetHeight;
    el.setPointerCapture(e.pointerId);
    el.onpointermove = (m) => (look.h = Math.round(Math.max(150, Math.min(innerHeight * 0.65, h + y - m.clientY))));
    el.onpointerup = el.onpointercancel = () => (el.onpointermove = null);
  }
  function openMenu(r, x, y) {
    if (!picked.has(r.id)) picked = new Set([r.id]);
    menu = { x, y };
  }
  function closeMenu() {
    menu = null;
    if (picked.size === 1) picked = new Set();
  }
  function place(node) {
    if (phone.on) return;
    const b = node.getBoundingClientRect();
    node.style.left = Math.max(8, Math.min(menu.x, innerWidth - b.width - 8)) + "px";
    node.style.top = Math.max(8, Math.min(menu.y, innerHeight - b.height - 8)) + "px";
  }
  function sortBy(k) {
    if (look.sort === k) look.desc = !look.desc;
    else Object.assign(look, { sort: k, desc: !["name", "state", "category", "tags", "tracker", "dir", "eta", "queue"].includes(k) });
  }

  function onKey(e) {
    if (e.defaultPrevented || document.querySelector(".dlg-wrap:not(.dl-wrap)")) return;
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(e.target.tagName) && e.target.type !== "checkbox";
    if (e.key === "Escape") {
      if (document.querySelector(".dl-page .more-pop")) return;
      e.stopPropagation();
      if (menu) closeMenu();
      else if (picked.size || current) only1(null);
      else onclose();
    } else if (!typing && (e.ctrlKey || e.metaKey) && e.key === "a") {
      e.preventDefault();
      picked = new Set(shown.map((r) => r.id));
    } else if (!typing && !phone.on && (e.key === "ArrowDown" || e.key === "ArrowUp") && !menu && !document.querySelector(".dl-page .more-pop")) {
      e.preventDefault();
      step(e.key === "ArrowDown" ? 1 : -1, e.shiftKey);
    } else if (!typing && e.key === "Delete" && chosen.length) {
      act(chosen, "remove");
    }
  }
  const canRun = (r) => r.state === "paused" || r.state === "failed" || (r.kind === "torrent" && r.state === "done");
  const canPause = (r) => ACTIVE.includes(r.state) || r.state === "seeding";
  const brief = (r) => [
    r.state === "done" ? humanSize(r.total ?? r.done) : [pctWord(pct(r)), r.total ? `of ${humanSize(r.total)}` : humanSize(r.done)].filter(Boolean).join(" "),
    r.speed ? "↓ " + rate(r.speed) : "", r.up ? "↑ " + rate(r.up) : "", r.eta != null ? span(r.eta) + " left" : "",
    r.torrent ? `${r.torrent.seeds} seeds, ${r.torrent.leechs} peers` : "", r.torrent ? "ratio " + ratioWord(r.torrent.ratio) : "",
  ].filter(Boolean).join(" · ");
</script>

<svelte:window onpointerup={() => (drawing = false)} onkeydown={onKey} onpaste={onPaste} />

{#snippet item(icon, word, fn, danger = false)}
  <button class="ctx-item" class:danger role="menuitem" onclick={() => { const l = chosen; closeMenu(); fn(l); }}><span class="ctx-ico"><Icon name={icon} size={16} /></span>{word}</button>
{/snippet}

{#snippet icon(r)}
  {@const kind = fileKind(r.title)}
  <span class="dl-icon" title={r.kind === "torrent" ? "torrent" : "file from a link"}>
    {#if r.kind === "torrent" && kind === "file" && !/\.\w{2,4}$/.test(r.title)}<FolderIcon />{:else}<FileIcon {kind} ext={r.title.split(".").pop()} small />{/if}
  </span>
{/snippet}

{#snippet rowButtons(r)}
  {#if canPause(r)}
    <button title={r.state === "seeding" ? "stop seeding" : "pause"} aria-label="pause" disabled={busy} onclick={(e) => { e.stopPropagation(); act([r], "pause"); }}><Icon name="pause" size={14} /></button>
  {:else if canRun(r)}
    <button title={r.state === "failed" ? "try again" : "resume"} aria-label={r.state === "failed" ? "try again" : "resume"} disabled={busy} onclick={(e) => { e.stopPropagation(); act([r], "resume"); }}><Icon name={r.state === "failed" ? "refresh" : "play"} size={14} /></button>
  {/if}
  <button title="more actions" aria-label="actions for {r.title}" onclick={(e) => { e.stopPropagation(); const b = e.currentTarget.getBoundingClientRect(); openMenu(r, b.left, b.bottom + 4); }}><Icon name="more" size={14} /></button>
{/snippet}

{#snippet problems()}
  {#if qb && !qb.ok}<div class="fp-err">Torrents are missing from this list. {qb.error}</div>{/if}
  {#if err}<div class="fp-err">{err}</div>{/if}
{/snippet}

{#snippet empty()}
  <div class="dl-empty">{!data ? "Loading…" : rows.length ? "Nothing here" : "Nothing downloaded yet"}{#if data && !rows.length}<button class="btn primary" onclick={() => (adding = true)}><Icon name="plus" /> Add a download</button>{/if}</div>
{/snippet}

{#snippet pickedActs()}
  <b>{picked.size} selected</b>
  <button class="bb-btn" onclick={() => act(chosen.filter(canRun), "resume")}><Icon name="play" size={16} /> Resume</button>
  <button class="bb-btn" onclick={() => act(chosen.filter(canPause), "pause")}><Icon name="pause" size={16} /> Pause</button>
  <button class="bb-btn" onclick={(e) => { const b = e.currentTarget.getBoundingClientRect(); menu = { x: b.left, y: b.top - 8 }; }}><Icon name="more" size={16} /> More</button>
  <button class="bb-btn danger" onclick={() => act(chosen, "remove")}><Icon name="trash" size={16} /> Remove</button>
  <span class="spacer"></span>
  <button class="bb-btn" title="clear the selection" aria-label="clear the selection" onclick={() => (picked = new Set())}><Icon name="x" size={16} /></button>
{/snippet}

<div
  class="dlg-wrap dl-wrap"
  role="presentation"
  ondragover={(e) => { e.preventDefault(); e.stopPropagation(); dragging = true; }}
  ondragleave={(e) => { if (!e.currentTarget.contains(e.relatedTarget)) dragging = false; }}
  ondrop={(e) => {
    e.preventDefault();
    e.stopPropagation();
    dragging = false;
    const files = [...e.dataTransfer.files];
    adding = true;
    torrents = files.filter((f) => /\.torrent$/i.test(f.name));
    if (files.length && !torrents.length) flash?.("Only .torrent files can be added here", "error");
    else text = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain") || text;
  }}>
  <datalist id="dl-cats">{#each qb?.categories ?? [] as c (c)}<option value={c}></option>{/each}</datalist>
  <datalist id="dl-tags">{#each qb?.tags ?? [] as c (c)}<option value={c}></option>{/each}</datalist>
  <div class="dl-page" class:dragging role="region" aria-label="downloads">
    {#if phone.on}
      <div class="dl-main">
        <header class="dl-head">
          <h2>Downloads</h2>
          <div class="dl-stats">
            <span title="all downloads together">↓ {rate(down) || "0 B/s"}</span>
            {#if qb}<span title="all torrents together">↑ {rate(up) || "0 B/s"}</span>{/if}
            {#if server}
              {#if server.free_space_on_disk > 0}<span>{humanSize(server.free_space_on_disk)} free</span>{/if}
            <Menu wrap="dl-srv" cls="link dl-srvbtn" title="qBittorrent's numbers and limits">
              {#snippet button()}<i class="dot" class:ok={server.connection_status === "connected"} class:meh={server.connection_status === "firewalled"}></i> qBittorrent <Icon name="chevron-down" size={13} />{/snippet}
              {#snippet items()}
                <dl class="dl-nums">
                  <dt>Connection</dt><dd>{server.connection_status === "firewalled" ? "nobody can connect to it from outside" : server.connection_status || "unknown"}</dd>
                  <dt>Connected peers</dt><dd>{server.total_peer_connections}</dd>
                  <dt>DHT</dt><dd>{server.dht_nodes} nodes</dd>
                  <dt>Since it started</dt><dd>↓ {humanSize(server.dl_info_data)} · ↑ {humanSize(server.up_info_data)}</dd>
                  <dt>Ever</dt><dd>↓ {humanSize(server.alltime_dl)} · ↑ {humanSize(server.alltime_ul)}</dd>
                  <dt>Ratio</dt><dd>{server.global_ratio}</dd>
                </dl>
                <div class="ctx-sep"></div>
                <button class="ctx-item" role="menuitemcheckbox" aria-checked={server.use_alt_speed_limits} data-stay onclick={() => act([{ id: "qbittorrent" }], "slow")}><span class="ctx-ico">{#if server.use_alt_speed_limits}<Icon name="check" size={16} />{/if}</span>Slow mode</button>
                <button class="ctx-item" role="menuitem" onclick={askLimits}><span class="ctx-ico"><Icon name="sliders" size={16} /></span>Limits for all torrents…</button>
              {/snippet}
            </Menu>
            {/if}
          </div>
        </header>
        <button class="btn primary dl-addbtn" onclick={() => (adding = true)}><Icon name="plus" /> Add a download</button>
        {@render problems()}
        {#if data}
          <div class="dl-bar">
          <div class="dl-tabs" role="group" aria-label="show">
            {#each GROUPS as [k, w] (k)}
              {#if k === "all" || counts[k] || group === k}
                <button class:on={group === k} aria-pressed={group === k} onclick={() => (group = k)}>{w}{#if counts[k]}<span>{counts[k]}</span>{/if}</button>
              {/if}
            {/each}
          </div>
            {#if clearable.length}<button class="link" disabled={busy} onclick={clearFinished}>Clear finished</button>{/if}
          </div>
          {#if rows.length}
            <div class="dl-bar tools">
              <label class="dl-find"><Icon name="search" size={15} /><input type="search" placeholder="Search the downloads" aria-label="search the downloads" bind:value={query} /></label>
              {#if lists.length}
                <select aria-label="narrow the list" value={filters[0]?.join(":") ?? ""} onchange={(e) => { const v = e.currentTarget.value; only = v ? { [v[0]]: v.slice(2) } : {}; }}>
                  <option value="">Everything</option>
                  {#each lists as [w, p, l] (p)}<optgroup label={w}>{#each l as v (v)}<option value={p + ":" + v}>{lab(p, v)}</option>{/each}</optgroup>{/each}
                </select>
              {/if}
              <select aria-label="sort by" value={look.sort} onchange={(e) => sortBy(e.currentTarget.value)}>
                <option value="name">Name</option>{#each COLUMNS as c (c.key)}<option value={c.key}>{c.head}</option>{/each}
              </select>
              <button class="btn" aria-label="turn the order around" onclick={() => (look.desc = !look.desc)}>{look.desc ? "↓" : "↑"}</button>
            </div>
          {/if}
          {#if picked.size && !menu}<div class="dl-picked" role="toolbar" aria-label="selection">{@render pickedActs()}</div>{/if}
          {#if !shown.length}{@render empty()}{:else}
          <ul class="dl-list">
            {#each shown as r (r.id)}
              <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
              <li class="dl-row" class:sel={picked.has(r.id)} data-state={r.state} onclick={(e) => (picked.size ? pick(r) : click(r, e))}>
                <div class="dl-top">
                  <button class="dl-title">{r.title}</button>
                  <span class="dl-acts">{@render rowButtons(r)}</span>
                </div>
                <div class="dl-prog"><i style:width="{pct(r) ?? 0}%"></i></div>
                {#if r.error}<div class="dl-err">{r.error}</div>{/if}
                <div class="dl-sub"><span class="dl-state">{stateWord(r)}</span> · {brief(r)}</div>
                {#if r.torrent?.category || r.torrent?.tags.length}<div class="dl-chips">{#each [r.torrent.category, ...r.torrent.tags].filter(Boolean) as c (c)}<span>{c}</span>{/each}</div>{/if}
              </li>
            {/each}
          </ul>
          {/if}
        {:else if !err}{@render empty()}{/if}
      </div>
    {:else}
      <aside class="tree dl-nav" aria-label="speeds and filters">
        <div class="dl-speeds">
          <div class="dn" title={server?.dl_rate_limit > 0 ? `limited to ${rate(server.dl_rate_limit)}` : "no limit"}><b>{rate(down) || "0 B/s"}</b><span>Down</span></div>
          {#if qb}<div class="up" title={server?.up_rate_limit > 0 ? `limited to ${rate(server.up_rate_limit)}` : "no limit"}><b>{rate(up) || "0 B/s"}</b><span>Up</span></div>{/if}
          <svg viewBox="0 0 160 32" preserveAspectRatio="none" aria-hidden="true">{#if speeds.length > 1}<polyline class="u" points={line(1)} /><polyline points={line(0)} />{/if}</svg>
        </div>
        <div class="dl-lists">
          {#each groups as [k, w] (k)}
            <button class="dl-f" data-g={k} class:on={group === k} aria-pressed={group === k} onclick={() => (group = k)}><Icon name={GROUP_ICON[k]} size={16} /><span>{w}</span>{#if counts[k]}<i>{counts[k]}</i>{/if}</button>
          {/each}
          {#each lists as [w, p, l, icon] (p)}
            <h4>{w}</h4>
            {#each l as v (v)}
              <button class="dl-f" class:on={only[p] === v} aria-pressed={only[p] === v} title={lab(p, v)} onclick={() => narrow(p, v)}><Icon name={v === "torrent" && p === "n" ? "repeat" : icon} size={16} /><span>{lab(p, v)}</span><i>{rows.filter((r) => HAS[p](r, v)).length}</i></button>
            {/each}
          {/each}
          {#if server}
            <h4>qBittorrent</h4>
                <dl class="dl-nums">
                  <dt>Connection</dt><dd>{server.connection_status === "firewalled" ? "nobody can connect to it from outside" : server.connection_status || "unknown"}</dd>
                  <dt>Connected peers</dt><dd>{server.total_peer_connections}</dd>
                  <dt>DHT</dt><dd>{server.dht_nodes} nodes</dd>
                  <dt>Since it started</dt><dd>↓ {humanSize(server.dl_info_data)} · ↑ {humanSize(server.up_info_data)}</dd>
                  <dt>Ever</dt><dd>↓ {humanSize(server.alltime_dl)} · ↑ {humanSize(server.alltime_ul)}</dd>
                  <dt>Ratio</dt><dd>{server.global_ratio}</dd>
                </dl>
            <button class="dl-f" role="switch" aria-checked={server.use_alt_speed_limits} class:on={server.use_alt_speed_limits} title="qBittorrent's other, slower set of limits" onclick={() => act([{ id: "qbittorrent" }], "slow")}><Icon name="clock" size={16} /><span>Slow mode</span><i>{server.use_alt_speed_limits ? "on" : "off"}</i></button>
            <button class="dl-f" onclick={askLimits}><Icon name="sliders" size={16} /><span>Limits for all…</span></button>
          {/if}
        </div>
        {#if server?.free_space_on_disk > 0}<div class="tree-foot">{humanSize(server.free_space_on_disk)} free for torrents</div>{/if}
      </aside>

      <div class="pane">
        <div class="toolbar">
          <label class="dl-tick all" title="select all (Ctrl A)"><input type="checkbox" aria-label="select all" disabled={!shown.length} checked={picked.size > 0 && picked.size === shown.length} indeterminate={picked.size > 0 && picked.size < shown.length} onchange={() => (picked = picked.size ? new Set() : new Set(shown.map((r) => r.id)))} /></label>
          <div class="crumbs">
            {#if group === "all" && !filters.length}<b>Downloads</b>{:else}
              <button class="link" onclick={() => { group = "all"; only = {}; }}>Downloads</button>
              {#if group !== "all"}<span class="sep">/</span><b>{GROUPS.find(([k]) => k === group)[1]}</b>{/if}
              {#each filters as [k, v] (k)}<span class="sep">/</span><b>{lab(k, v)}</b><button class="dl-mini" title="take this filter off" aria-label="take this filter off" onclick={() => narrow(k, v)}><Icon name="x" size={13} /></button>{/each}
            {/if}
          </div>
          <div class="spacer"></div>
          <Menu wrap="sortgroup" cls="btn quiet" title="how the list is sorted">
            {#snippet button()}Sorted by {sortHead} {look.desc ? "↓" : "↑"}{/snippet}
            {#snippet items()}
              {#each [{ key: "name", head: "Name" }, ...COLUMNS] as c (c.key)}
                <button class="ctx-item" role="menuitemradio" aria-checked={look.sort === c.key} data-stay onclick={() => sortBy(c.key)}><span class="ctx-ico">{look.sort === c.key ? (look.desc ? "↓" : "↑") : ""}</span>{c.head}</button>
              {/each}
            {/snippet}
          </Menu>
          <div class="group" role="group" aria-label="layout">
            <button class="seg" class:active={look.view === "list"} aria-pressed={look.view === "list"} title="list with every number named" onclick={() => (look.view = "list")}><Icon name="rows" /></button>
            <button class="seg" class:active={look.view === "table"} aria-pressed={look.view === "table"} title="table" onclick={() => (look.view = "table")}><Icon name="list" /></button>
          </div>
          <Menu wrap="dl-cols" cls="seg solo" title="choose what is shown" label="choose what is shown">
            {#snippet button()}<Icon name="sliders" />{/snippet}
            {#snippet items()}
              {#each COLUMNS as c (c.key)}
                {@const on = look.cols.includes(c.key)}
                <button class="ctx-item" role="menuitemcheckbox" aria-checked={on} data-stay onclick={() => (look.cols = on ? look.cols.filter((k) => k !== c.key) : [...look.cols, c.key])}><span class="ctx-ico">{#if on}<Icon name="check" size={15} />{/if}</span>{c.head}</button>
              {/each}
            {/snippet}
          </Menu>
          <span class="bar-line"></span>
          {#if clearable.length}
            <button class="btn" title="takes what is finished off this list; the files stay" disabled={busy} onclick={clearFinished}>Clear finished</button>
          {/if}
          <button class="btn primary dl-addbtn" title="add downloads" onclick={() => (adding = true)}><Icon name="plus" /> Add</button>
        </div>
        {@render problems()}
        <div class="dl-main wide">
          {#if !data || !shown.length}
            {#if data || !err}{@render empty()}{/if}
          {:else if look.view === "list"}
            <ul class="dl-rich">
              {#each shown as r (r.id)}
                <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
                <li class="dl-row" class:sel={picked.has(r.id)} class:cur={current === r.id} data-state={r.state} data-id={r.id}
                  onpointerdown={(e) => press(r, e)} onpointerenter={(e) => over(r, e)}
                  onclick={(e) => click(r, e)}
                  oncontextmenu={(e) => { e.preventDefault(); openMenu(r, e.clientX, e.clientY); }}>
                  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
                  <label class="dl-tick" onclick={(e) => e.stopPropagation()}><input type="checkbox" aria-label="select {r.title}" checked={picked.has(r.id)} onclick={(e) => pick(r, e)} /></label>
                  {@render icon(r)}
                  <div class="dl-what">
                    <div class="dl-top"><button class="dl-title" title={r.title}>{r.title}</button>{#if r.error}<span class="dl-err" title={r.error}>{r.error}</span>{/if}</div>
                    <dl>
                      {#each fields(r) as c (c.key)}
                        <div class="f-{c.key}">
                          <dt>{c.head}</dt>
                          {#if c.key === "progress"}
                            <dd><span class="dl-prog" class:unknown={pct(r) === null && r.state === "downloading"} role="progressbar" aria-label="progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={pct(r) === null ? undefined : Math.round(pct(r))}><i style:width="{pct(r) ?? 0}%"></i></span>{c.text(r)}</dd>
                          {:else if c.key === "site"}<dd title={r.from}>{r.from?.replace(/^\w+:\/\/(www\.)?/, "")}</dd>
                          {:else}<dd class:dl-state={c.key === "state"} title={c.text(r) || undefined}>{c.text(r) || "–"}</dd>{/if}
                        </div>
                      {/each}
                    </dl>
                  </div>
                  <span class="dl-acts">{@render rowButtons(r)}</span>
                </li>
              {/each}
            </ul>
          {:else}
          <div class="dl-scroll">
            <table class="dl-table">
              <thead>
                <tr>
                  <th class="c-pick"></th>
                  {#each [{ key: "name", head: "Name" }, ...cols] as c (c.key)}
                    <th class:r={c.right} aria-sort={look.sort === c.key ? (look.desc ? "descending" : "ascending") : undefined}><button onclick={() => sortBy(c.key)}>{c.head}{#if look.sort === c.key}<i>{look.desc ? "↓" : "↑"}</i>{/if}</button></th>
                  {/each}
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {#each shown as r (r.id)}
                  <tr class="dl-row" class:sel={picked.has(r.id)} class:cur={current === r.id} data-state={r.state}
                    onclick={(e) => click(r, e)}
                    oncontextmenu={(e) => { e.preventDefault(); openMenu(r, e.clientX, e.clientY); }}>
                    <td class="c-pick"><input type="checkbox" aria-label="select {r.title}" checked={picked.has(r.id)} onclick={(e) => { e.stopPropagation(); pick(r, e); }} /></td>
                    <td class="c-title">
                      <button class="dl-title" title={r.title}>{r.title}</button>
                      {#if r.error}<div class="dl-err">{r.error}</div>{/if}
                    </td>
                    {#each cols as c (c.key)}
                      {#if c.key === "progress"}
                        <td class="c-prog">
                          <span class="dl-prog" class:unknown={pct(r) === null && r.state === "downloading"} role="progressbar" aria-label="progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={pct(r) === null ? undefined : Math.round(pct(r))}><i style:width="{pct(r) ?? 0}%"></i></span>
                          <span>{c.text(r)}</span>
                        </td>
                      {:else}
                        <td class:r={c.right} class:dl-state={c.key === "state"} class="c-{c.key}">{c.text(r)}</td>
                      {/if}
                    {/each}
                    <td class="dl-acts">{@render rowButtons(r)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
          {/if}
        </div>
        {#if open}
          <div class="dl-dock" style:height="{look.h}px">
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div class="dl-edge" title="draw to resize" onpointerdown={resize}></div>
            <DownloadDetails wide r={open} {data} act={(a, v) => act([open], a, v)} onclose={() => (current = "")} onopen={() => goTo(open)} onmove={() => askMove([open])} onagain={() => again(open)} />
          </div>
        {/if}
      </div>
    {/if}

    {#if open && phone.on}
      <div class="dl-side">
        <DownloadDetails r={open} {data} act={(a, v) => act([open], a, v)} onclose={() => (current = "")} onopen={() => goTo(open)} onmove={() => askMove([open])} onagain={() => again(open)} />
      </div>
    {/if}
  </div>
  {#if !phone.on}
    {#if picked.size && !menu}
      <div class="bulkbar" role="toolbar" aria-label="selection">{@render pickedActs()}</div>
    {:else}
      <footer class="dl-foot">
        <span>{shown.length === rows.length ? "" : `${shown.length} of `}{rows.length} download{rows.length === 1 ? "" : "s"}{counts.down ? `, ${counts.down} not finished` : ""}</span>
        <span>{humanSize(shown.reduce((a, r) => a + (r.total ?? r.done), 0))}</span>
      </footer>
    {/if}
  {/if}

  {#if menu}
    {@const t = chosen.filter((r) => r.kind === "torrent")}
    {@const one = chosen.length === 1 ? chosen[0] : null}
    <div class="ctx-backdrop" role="presentation" onclick={closeMenu} oncontextmenu={(e) => { e.preventDefault(); closeMenu(); }}></div>
    <div class="ctx dl-menu" role="menu" tabindex="-1" use:place>
      <div class="ctx-head">{one ? one.title : `${chosen.length} selected`}</div>
      {#if chosen.some(canRun)}{@render item("play", "Resume", (l) => act(l.filter(canRun), "resume"))}{/if}
      {#if chosen.some(canPause)}{@render item("pause", "Pause", (l) => act(l.filter(canPause), "pause"))}{/if}
      {#if one?.dir}{@render item("folder-open", "Open the folder", (l) => goTo(l[0]))}{/if}
      {#if t.length && t.length === chosen.length}
        {@render item("skip-forward", "Force start", (l) => act(l, "force", true))}
        {@render item("check", "Check the files again", (l) => act(l, "recheck"))}
        {@render item("refresh", "Ask the trackers again", (l) => act(l, "reannounce"))}
        {#if server?.queueing && t.some((r) => r.torrent.queue)}
          <div class="ctx-sep"></div>
          {@render item("arrow-up", "First in the queue", (l) => act(l, "queue-top"))}
          {@render item("chevron-down", "Last in the queue", (l) => act(l, "queue-bottom"))}
        {/if}
        <div class="ctx-sep"></div>
        {@render item("folder", "Category…", askCategory)}
        {@render item("plus", "Add tags…", askTag)}
        {@render item("folder-input", "Move its files…", askMove)}
        {#if one}
          {@render item("pencil", "Rename…", (l) => askRename(l[0]))}
          {@render item("copy", "Copy the magnet link", (l) => copy(`magnet:?xt=urn:btih:${l[0].id.slice(1)}&dn=${encodeURIComponent(l[0].title)}`))}
        {/if}
      {:else if one?.from}
        {@render item("copy", "Copy the address", (l) => copy(l[0].from))}
        {@render item("refresh", "Download again…", (l) => again(l[0]))}
      {/if}
      {#if phone.on && one}{@render item("check", "Select", (l) => (picked = new Set(l.map((r) => r.id))))}{/if}
      <div class="ctx-sep"></div>
      {@render item("x", t.length ? "Remove, keep the files" : one?.state === "done" ? "Take off this list" : "Remove", (l) => act(l, "remove"), !t.length)}
      {#if t.length}{@render item("trash", "Remove and delete the files", (l) => act(l, "remove-files"), true)}{/if}
    </div>
  {/if}
</div>

{#if adding}
  <DownloadAdd bind:dir bind:text bind:files={torrents} {data} {flash} {pickFolder} onclose={() => (adding = false)}
    onadded={() => { adding = false; group = "all"; only = {}; load(); }} />
{/if}

<style>
  /* a page of its own: the top bar (or the phone's tabs) stays in reach */
  .dl-wrap { z-index: 15; /* under the top bar, whose menus open over it */ top: 54px; padding: 0; background: var(--bg); overflow: hidden; display: flex; flex-direction: column; align-items: stretch; justify-content: flex-start; }
  .dl-page { flex: 1; min-height: 0; display: flex; }
  .dl-foot { flex: none; display: flex; justify-content: space-between; align-items: center; height: 34px; padding: 0 18px; border-top: 1px solid var(--line); color: var(--txt-dim); font-size: 13px; }
  .bulkbar b { margin-right: 10px; color: var(--accent); white-space: nowrap; }

  /* where the files have their folders */
  .dl-speeds { flex: none; display: grid; grid-template-columns: 1fr 1fr; gap: 10px 8px; padding: 16px 18px 12px; }
  .dl-speeds div { min-width: 0; }
  .dl-speeds b { display: block; font-size: 16px; white-space: nowrap; }
  .dl-speeds .dn b { color: var(--accent); }
  .dl-speeds .up b { color: var(--teal); }
  .dl-speeds span { font-size: 13px; color: var(--txt-dim); }
  .dl-speeds svg { grid-column: 1 / -1; width: 100%; height: 48px; border-bottom: 1px solid var(--line); }
  polyline { fill: none; stroke: var(--accent); stroke-width: 1.75; vector-effect: non-scaling-stroke; }
  polyline.u { stroke: var(--teal); }
  .dl-lists { flex: 1; min-height: 0; overflow-y: auto; padding: 2px 8px 12px; }
  .dl-lists h4 { margin: 16px 10px 5px; font-size: 13px; font-weight: 600; color: var(--txt-dim); }
  .dl-f { display: flex; align-items: center; gap: 10px; width: 100%; height: 34px; padding: 0 10px; border: 0; border-radius: var(--radius-sm); background: none; color: var(--txt); font-size: 14.5px; font-weight: 500; text-align: left; }
  .dl-f:hover { background: var(--bg-hover); }
  .dl-f.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .dl-f span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-f i { font-style: normal; font-size: 13px; font-weight: 500; color: var(--txt-dim); }
  .dl-lists .dl-nums { gap: 5px 10px; padding: 0 10px 8px; font-size: 13px; white-space: normal; }
  .dl-mini { display: grid; place-items: center; width: 26px; height: 26px; border: 0; border-radius: var(--radius-sm); background: none; color: var(--txt-dim); }
  .dl-mini:hover { background: var(--bg-hover); color: var(--txt); }
  .crumbs b { font-weight: 700; }
  .crumbs .link { font-size: 16px; color: var(--txt-dim); }
  .pane > .fp-err { margin: 12px 20px 0; }

  /* every number with its name, always on one line: what does not fit is in the details */
  .dl-rich { list-style: none; margin: 0; padding: 0; user-select: none; }
  .dl-rich .dl-row { display: flex; align-items: center; padding: 9px 12px 9px 6px; border-bottom: 1px solid var(--line); cursor: default; content-visibility: auto; contain-intrinsic-size: auto 85px; }
  .dl-rich .dl-row:hover { background: var(--bg-hover); }
  .dl-rich .dl-row.sel { background: var(--accent-soft); }
  .dl-rich .dl-row.cur { box-shadow: inset 3px 0 var(--accent); }
  .dl-tick { flex: none; display: grid; place-items: center; align-self: stretch; width: 44px; cursor: pointer; }
  .dl-tick input { width: 17px; height: 17px; margin: 0; accent-color: var(--fill); }
  .dl-tick.all { margin-left: -14px; }
  .dl-what { flex: 1; min-width: 0; }
  .dl-top { display: flex; align-items: baseline; gap: 12px; min-width: 0; }
  .dl-rich .dl-top .dl-title { flex: 0 1 auto; width: auto; -webkit-line-clamp: none; display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-rich .dl-top .dl-err { flex: 0 1 auto; min-width: 0; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-rich dl { display: flex; flex-wrap: wrap; gap: 8px 16px; height: 40px; overflow: hidden; margin: 4px 0 0; font-size: 14px; }
  .dl-rich dl > div { width: 84px; height: 40px; }
  .dl-rich .f-progress { width: 150px !important; }
  .dl-rich .f-state { width: 92px !important; }
  .dl-rich .f-size, .dl-rich .f-seeds, .dl-rich .f-peers, .dl-rich .f-eta { width: 62px !important; }
  .dl-rich .f-down, .dl-rich .f-up { width: 74px !important; }
  .dl-rich .f-ratio { width: 40px !important; }
  .dl-rich .f-added, .dl-rich .f-finished { width: 122px !important; }
  .dl-rich dt { font-size: 13px; color: var(--txt-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .dl-rich dd { margin: 1px 0 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-icon { flex: none; display: grid; place-items: center; width: 24px; margin-right: 14px; }
  .dl-icon :global(svg) { width: 24px; height: 24px; }
  /* a colour for each state: on its word, its bar, and its list at the side */
  .dl-row, .dl-f { --st: var(--accent); }
  .dl-row[data-state="seeding"], .dl-f[data-g="seeding"] { --st: var(--teal); }
  .dl-row[data-state="done"], .dl-f[data-g="done"] { --st: var(--ok); }
  .dl-row[data-state="paused"], .dl-row[data-state="queued"], .dl-f[data-g="paused"] { --st: var(--amber); }
  .dl-row[data-state="searching"], .dl-row[data-state="checking"], .dl-f[data-g="moving"] { --st: var(--violet); }
  .dl-row[data-state="failed"], .dl-f[data-g="failed"] { --st: var(--danger); }
  .dl-page .dl-row .dl-state { color: var(--st); font-weight: 600; }
  .dl-page .dl-row .dl-prog i { background: var(--st); }
  .dl-page .dl-row[data-state="downloading"] .dl-prog i { background: var(--fill); }
  .dl-f :global(.i) { color: var(--st); }
  .dl-rich .f-site { flex: 1 1 200px; max-width: 386px; }
  .dl-dock { flex: none; position: relative; min-height: 0; border-top: 1px solid var(--line); }
  .dl-edge { position: absolute; left: 0; right: 0; top: -4px; height: 8px; cursor: ns-resize; z-index: 2; touch-action: none; }
  .dl-edge:hover { background: var(--accent-soft); }
  .dl-rich .f-progress dd { display: flex; align-items: center; gap: 9px; }
  .dl-rich .dl-prog { flex: 1; height: 8px; border-radius: 4px; margin: 0; }
  .dl-rich .dl-acts { display: flex; justify-content: flex-end; width: 64px; }
  .dl-page.dragging { outline: 2px solid var(--accent); outline-offset: -10px; }
  .dl-main { flex: 1; min-width: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 14px; padding: 20px 24px 40px; }
  .dl-main > :global(*) { flex: none; }
  .dl-main.wide { padding: 0; gap: 0; }
  .dl-side { flex: none; width: 400px; overflow-y: auto; border-left: 1px solid var(--line); }
  .spacer { flex: 1; }
  .dl-head { display: flex; align-items: center; gap: 16px; min-height: 36px; }
  .dl-head h2 { flex: 1; margin: 0; font-size: 24px; letter-spacing: -.01em; }
  .dl-stats { display: flex; align-items: center; gap: 18px; color: var(--txt-dim); white-space: nowrap; }
  .dl-stats :global(.dl-srvbtn) { display: flex; align-items: center; gap: 7px; height: 36px; color: var(--txt); font-weight: 500; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--err); }
  .dot.ok { background: var(--ok); }
  .dot.meh { background: #d29211; }
  .dl-nums { display: grid; grid-template-columns: auto auto; gap: 7px 18px; margin: 0; padding: 8px 12px; font-size: 14px; white-space: nowrap; }
  .dl-nums dt { color: var(--txt-dim); }
  .dl-nums dd { margin: 0; }
  .dl-page :global(.more-pop) { max-height: 70vh; overflow-y: auto; }
  .dl-bar { display: flex; align-items: center; gap: 10px; }
  .tools { margin-top: -4px; }
  .dl-tabs { display: flex; gap: 4px; margin-left: -12px; overflow-x: auto; scrollbar-width: none; }
  .dl-tabs button { flex: none; border: 0; background: none; color: var(--txt); height: 36px; padding: 0 12px; border-radius: var(--radius-sm); font-size: 14.5px; font-weight: 500; }
  .dl-tabs button:hover { background: var(--bg-hover); }
  .dl-tabs button.on { color: var(--accent); background: var(--accent-soft); font-weight: 600; }
  .dl-tabs span { margin-left: 7px; font-size: 13px; opacity: .8; }
  .dl-find { flex: 0 1 300px; display: flex; align-items: center; gap: 8px; height: 36px; padding: 0 12px; border-radius: var(--radius-sm); background: var(--bg-hover); color: var(--txt-dim); }
  .dl-find:focus-within { outline: 2px solid var(--accent); }
  .dl-find input { flex: 1; min-width: 0; border: 0; outline: 0; background: none; color: var(--txt); font-size: 14.5px; }
  .tools select { height: 36px; max-width: 14rem; padding: 0 10px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--bg); color: var(--txt); font-size: 14px; }
  .dl-picked { display: flex; align-items: center; gap: 4px; height: 44px; padding: 0 6px 0 14px; border-radius: var(--radius-sm); background: var(--accent-soft); overflow-x: auto; }
  .dl-picked b { margin-right: 10px; color: var(--accent); white-space: nowrap; }
  .dl-empty { display: flex; flex-direction: column; align-items: center; gap: 14px; padding: 64px 0; color: var(--txt-dim); }

  .dl-scroll { flex: 1 0 auto; overflow-x: auto; padding: 0 20px; }
  .dl-table { width: 100%; border-collapse: collapse; font-size: 14px; }
  .dl-table th { height: 36px; padding: 0; border-bottom: 1px solid var(--line); text-align: left; font-weight: 500; color: var(--txt-dim); white-space: nowrap; }
  .dl-table th button { width: 100%; height: 36px; padding: 0 10px; border: 0; background: none; color: inherit; font: inherit; text-align: inherit; }
  .dl-table th button:hover { color: var(--txt); }
  .dl-table th i { margin-left: 4px; font-style: normal; }
  .dl-table td { height: 46px; padding: 4px 10px; border-bottom: 1px solid var(--line); color: var(--txt-dim); white-space: nowrap; max-width: 14rem; overflow: hidden; text-overflow: ellipsis; }
  .dl-table .r { text-align: right; }
  .dl-table .c-pick { width: 28px; padding: 0 4px 0 0; }
  .dl-table tbody tr { cursor: pointer; background: var(--bg); }
  .dl-table tbody tr:hover { background: var(--bg-hover); }
  .dl-table tr.sel, .dl-table tr.cur { background: var(--accent-soft); }
  .dl-table .c-title { width: 40%; min-width: 230px; max-width: 0; }
  .dl-title { display: block; width: 100%; padding: 0; border: 0; background: none; text-align: left; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 14.5px; font-weight: 600; color: var(--txt); }
  .c-prog { min-width: 128px; }
  .c-prog > span { display: inline-block; vertical-align: middle; }
  .c-prog .dl-prog { width: 62px; margin: 0 6px 0 0; }
  /* the buttons stay in sight when the table is wider than its place */
  .dl-table .dl-acts { position: sticky; right: -20px; padding: 0 0 0 8px; text-align: right; background: inherit; }
  .dl-table .dl-acts button { display: inline-grid; }
  .dl-err { color: var(--err); }
  .dl-err { white-space: normal; overflow-wrap: anywhere; font-size: 13.5px; }
  .dl-acts button { display: grid; place-items: center; width: 32px; height: 32px; border: 0; border-radius: var(--radius-sm); background: none; color: var(--txt-dim); }
  .dl-acts button:hover:not(:disabled) { background: var(--bg-hover); color: var(--txt); }
  .dl-prog { display: block; height: 4px; margin: 8px 0; border-radius: 2px; overflow: hidden; background: var(--line); }
  .dl-prog i { display: block; height: 100%; border-radius: inherit; background: var(--fill); transition: width .5s ease; }
  .dl-prog.unknown i { width: 30% !important; animation: dl-slide 1.4s ease-in-out infinite alternate; }
  @keyframes dl-slide { to { transform: translateX(233%); } }
  @media (prefers-reduced-motion: reduce) { .dl-prog.unknown i { animation: none; } }

  .dl-list { list-style: none; margin: 0; padding: 0; border-top: 1px solid var(--line); }
  .dl-list .dl-row { margin: 0 -16px; padding: 10px 16px 12px; border-bottom: 1px solid var(--line); }
  .dl-list .sel { background: var(--accent-soft); }
  .dl-top { display: flex; align-items: center; gap: 8px; }
  .dl-top .dl-title { flex: 1; min-width: 0; font-size: 15px; white-space: normal; overflow-wrap: anywhere; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
  .dl-list .dl-acts { display: flex; }
  .dl-list .dl-acts button { width: 42px; height: 42px; }
  .dl-sub { color: var(--txt-dim); font-size: 13.5px; line-height: 1.45; }
  .dl-chips { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 6px; }
  .dl-chips span { padding: 1px 8px; border-radius: 5px; background: var(--bg-hover); font-size: 13px; }

  @media (max-width: 860px) { .dl-nav { display: none; } }
  @media (max-width: 720px), (max-width: 960px) and (max-height: 500px) and (pointer: coarse) {
    .dl-side { position: absolute; inset: 0; z-index: 3; width: auto; border: 0; background: var(--bg); }
    .dl-wrap { z-index: 95; top: env(safe-area-inset-top, 0px); bottom: var(--tabs); left: var(--rail-l, 0px); right: var(--rail-r, 0px); padding-right: var(--side-r, 0px); }
    /* its sheets cover the tabs */
    .dl-wrap:has(:global(.more-pop), :global(.ctx)) { z-index: 97; }
    .dl-main { padding: 14px 16px 28px; }
    .dl-head { flex-wrap: wrap; gap: 4px 16px; }
    .dl-head h2 { flex: 1 1 100%; font-size: 20px; }
    .dl-stats { flex-wrap: wrap; gap: 0 14px; }
    .dl-bar { flex-wrap: wrap; }
    .dl-find input, .tools select { font-size: 16px; }
    .dl-find { flex: 1 1 100%; height: 42px; }
    .tools select { flex: 1; min-width: 0; height: 42px; }
    .tools .btn { height: 42px; min-width: 44px; }
    .dl-page :global(.btn.primary) { min-height: 44px; }
  }
  /* on its side: the title, the numbers and the button are one line, the search and the lists another */
  @media (max-width: 960px) and (min-width: 560px) and (max-height: 500px) and (pointer: coarse) {
    .dl-main { display: flex; flex-flow: row wrap; align-items: center; align-content: flex-start; gap: 2px 16px; padding-top: 6px; }
    .dl-main > :global(*) { flex: 1 1 100%; min-width: 0; }
    .dl-head { flex: 1 1 0; flex-wrap: nowrap; align-items: baseline; margin: 0; }
    .dl-head h2 { flex: none; }
    .dl-main > .dl-addbtn { flex: none; width: auto; margin: 0; }
    .tools { flex-wrap: nowrap; }
    .dl-find { flex: 1 1 10rem; }
  }
</style>
