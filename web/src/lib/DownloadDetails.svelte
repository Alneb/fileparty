<script>
  // One download looked at closely: facts, and for a torrent its files, peers, trackers and
  // options. Under the list, in columns (`wide`); on a phone it is the whole page.
  import { onDestroy, untrack } from "svelte";
  import { downloadDetails, humanSize } from "./api.js";
  import { fmtTs } from "./settings.svelte.js";
  import { VIA, site, stateWord, pct, pctWord, ratioWord, rate, span, ago } from "./downloads.js";
  import Icon from "./Icon.svelte";

  // act(action, value): changes this download and reads the list again
  let { r, data, act, onclose, onopen, onmove, onagain, wide = false } = $props();

  let tab = $state("facts");
  let d = $state(null);
  let err = $state("");
  let t = $derived(r.torrent);
  let id = $derived(r.id);

  let timer = 0;
  let gone = false;
  async function load(of) {
    clearTimeout(timer);
    try {
      const got = await downloadDetails(of);
      if (gone || of !== id) return;
      d = got;
      err = "";
    } catch (e) {
      if (gone || of !== id) return;
      err = e.message || String(e);
    }
    timer = setTimeout(() => load(of), document.hidden ? 20000 : 3000);
  }
  $effect(() => {
    const of = id;
    untrack(() => {
      d = null;
      err = "";
      clearTimeout(timer);
      if (of.startsWith("t")) load(of);
    });
  });
  onDestroy(() => { gone = true; clearTimeout(timer); });

  let p = $derived(d?.properties);
  const and = (...l) => l.filter(Boolean).join(" · ");
  // the numbers one looks for first: [name, value, what goes under it, colour]
  let main = $derived([
    ["Down", rate(r.speed) || "0 B/s", p?.dl_speed_avg > 0 ? `${rate(p.dl_speed_avg)} on average` : r.limit ? `limit ${rate(r.limit)}` : "", "down", r.state !== "done" && r.state !== "seeding"],
    ["Up", rate(r.up) || "0 B/s", p?.up_speed_avg > 0 ? `${rate(p.up_speed_avg)} on average` : "", "up", !!t],
    ["Time left", r.eta == null ? "–" : span(r.eta), "", "", r.state !== "done" && r.state !== "seeding"],
    ["Ratio", ratioWord(t?.ratio) || "–", t?.ratio_limit != null ? `stops at ${ratioWord(t.ratio_limit)}` : "", "", !!t],
    ["Seeds", t?.seeds, t ? `of ${Math.max(t.seeds, t.seeds_all)}` : "", "", !!t],
    ["Peers", t?.leechs, t ? `of ${Math.max(t.leechs, t.leechs_all)}` : "", "", !!t],
  ].filter((x) => x[4]));
  let groups = $derived([
    ["Transfer", [
      ["Received", t ? and(humanSize(t.downloaded), p?.total_downloaded_session > 0 && `${humanSize(p.total_downloaded_session)} this session`) : humanSize(r.done)],
      ["Sent", t && and(humanSize(t.uploaded), p?.total_uploaded_session > 0 && `${humanSize(p.total_uploaded_session)} this session`)],
      ["Wasted", p?.total_wasted > 0 && humanSize(p.total_wasted)],
      ["Pieces", p?.pieces_num > 0 && `${p.pieces_have} of ${p.pieces_num}, ${humanSize(p.piece_size)} each`],
      ["Copies", t?.availability > 0 && `${t.availability.toFixed(2)} among the connected`],
      ["Limits", and(r.limit && `down ${rate(r.limit)}`, t?.up_limit > 0 && `up ${rate(t.up_limit)}`)],
      ["Active for", t?.time_active && span(t.time_active)],
      ["Seeded for", t?.seeding_time && span(t.seeding_time)],
    ]],
    ["Source", [
      ["Site", site(r)],
      ["Address", r.from],
      ["Tracker", t?.tracker],
      ["Asks again", p?.reannounce > 0 && `in ${span(p.reannounce)}`],
      ["Made", p?.creation_date > 0 && and(fmtTs(p.creation_date), p.created_by)],
      ["Comment", p?.comment],
      ["Hash", t && r.id.slice(1)],
    ]],
    ["Here", [
      ["Folder", r.dir],
      ["Category", t?.category],
      ["Tags", t?.tags.join(", ")],
      ["Added", fmtTs(r.added)],
      ["Finished", r.finished && fmtTs(r.finished)],
      ["Last active", t && ago(t.last_activity)],
      ["Fetched by", VIA[r.engine]],
      ["For", data.admin && r.owner],
    ]],
  ].map(([k, l]) => [k, l.filter(([, v]) => v)]).filter(([, l]) => l.length));

  const TRACKER = ["off", "not asked yet", "works", "asking", "does not work"];
  const PRIO = [[7, "Highest"], [6, "High"], [1, "Normal"], [0, "Leave out"]];
  let files = $derived(d?.files ?? []);
  let peers = $derived((d?.peers ?? []).toSorted((a, b) => b.dl_speed + b.up_speed - a.dl_speed - a.up_speed || b.progress - a.progress));
  const setPrio = async (list, v) => { await act("file-priority", { files: list.map((f) => f.index), priority: Number(v) }); load(id); };

  const kb = (n) => (n > 0 ? Math.round(n / 1024) : "");
  const limit = (action) => (e) => act(action, Math.max(0, Math.round(Number(e.currentTarget.value || 0) * 1024)));
  const TABS = $derived(t ? [["facts", "Overview"], ["files", "Files", files.length], ["peers", "Peers", peers.length], ["trackers", "Trackers"], ["options", "Options"]] : [["facts", "Overview"], ...(r.state === "done" ? [] : [["options", "Options"]])]);
  $effect(() => { if (!TABS.some(([k]) => k === tab)) tab = "facts"; });
</script>

<aside class="dd" class:wide aria-label="details of {r.title}">
  <header>
    <h3>{r.title}</h3>
    <button class="x" title="close the details (Esc)" aria-label="close the details" onclick={onclose}><Icon name="x" size={16} /></button>
  </header>
  {#if tab !== "facts"}<div class="bar" data-state={r.state}><i style:width="{pct(r) ?? 0}%"></i></div>{/if}
  {#if r.error}<p class="bad">{r.error}</p>{/if}

  {#if TABS.length}
    <div class="tabs2" role="tablist">
      {#each TABS as [k, w, n] (k)}
        <button role="tab" aria-selected={tab === k} class:on={tab === k} onclick={() => (tab = k)}>{w}{#if n}<span>{n}</span>{/if}</button>
      {/each}
    </div>
  {/if}
  {#if err}<p class="bad">{err}</p>{/if}

  <div class="in">
  {#if tab === "facts"}
    <div class="sum" data-state={r.state}>
      <div class="how">
        <div><b>{pctWord(pct(r)) || "–"}</b> <span class="word">{stateWord(r)}{t?.forced ? ", forced" : ""}</span></div>
        <div class="bar"><i style:width="{pct(r) ?? 0}%"></i></div>
        <div class="dim">{r.total ? (r.done >= r.total ? humanSize(r.total) : `${humanSize(r.done)} of ${humanSize(r.total)}`) : r.done ? humanSize(r.done) : ""}</div>
      </div>
      {#each main as [k, v, sub, c] (k)}
        <div class="big {c}"><span>{k}</span><b>{v}</b><span>{sub}</span></div>
      {/each}
    </div>
    <div class="groups" class:one={!t}>
      {#each groups as [name, l] (name)}
        <section>
          <h4>{name}{#if name === "Here" && r.dir}<button class="link" onclick={onopen}>Open the folder</button>{/if}{#if name === "Source" && !t && r.from}<button class="link" onclick={onagain}>Download again</button>{/if}</h4>
          <dl>{#each l as [k, v] (k)}<div><dt>{k}</dt><dd title={v}>{v}</dd></div>{/each}</dl>
        </section>
      {/each}
    </div>
  {:else if !t}
    {#key r.id}
      <div class="opts">
        <label class="fl"><span>Limit down</span><input type="number" min="0" placeholder="None" value={kb(r.limit)} onchange={limit("limit-down")} /> KB/s</label>
        <p class="dim">A running download stops for a moment and goes on with the new limit.</p>
      </div>
    {/key}
  {:else if !d}
    {#if !err}<p class="dim">Loading…</p>{/if}
  {:else if tab === "files"}
    {#if files.length > 1}
      <div class="all">
        <span class="dim">{files.filter((f) => f.priority > 0).length} of {files.length} wanted</span>
        <button class="link" onclick={() => setPrio(files, 1)}>All</button>
        <button class="link" onclick={() => setPrio(files, 0)}>None</button>
      </div>
    {/if}
    <ul class="rows">
      {#each files as f (f.index)}
        <li class:out={f.priority === 0}>
          <div class="n">{f.name.replace(/^[^/]+\//, files.length > 1 ? "" : "$&")}</div>
          <div class="s">
            <span>{humanSize(f.size)}</span><span>{pctWord(f.progress * 100)}</span>
            <select aria-label="priority of {f.name}" value={PRIO.some(([v]) => v === f.priority) ? f.priority : 1} onchange={(e) => setPrio([f], e.currentTarget.value)}>
              {#each PRIO as [v, w] (v)}<option value={v}>{w}</option>{/each}
            </select>
          </div>
          <div class="bar thin"><i style:width="{f.progress * 100}%"></i></div>
        </li>
      {/each}
    </ul>
  {:else if tab === "peers"}
    {#if !peers.length}<p class="dim">Nobody is connected</p>{/if}
    <ul class="rows">
      {#each peers as q (q.ip + q.port)}
        <li>
          <div class="n">{q.client || "Unknown program"}{#if q.country_code}<span class="dim" title={q.country}>&nbsp;· {q.country_code.toUpperCase()}</span>{/if}</div>
          <div class="s"><span>{q.ip}</span><span>has {pctWord(q.progress * 100) || "0 %"}</span>{#if q.dl_speed > 0}<span>↓ {rate(q.dl_speed)}</span>{/if}{#if q.up_speed > 0}<span>↑ {rate(q.up_speed)}</span>{/if}</div>
        </li>
      {/each}
    </ul>
  {:else if tab === "trackers"}
    <div class="all"><span class="dim"></span><button class="link" onclick={() => act("reannounce")}>Ask them again</button></div>
    <ul class="rows">
      {#each d.trackers as k (k.url)}
        <li>
          <div class="n">{k.url.replace(/^\*\* \[(.*)\] \*\*$/, "$1")}</div>
          <div class="s">
            <span class:good={k.status === 2} class:bad={k.status === 4}>{TRACKER[k.status] ?? "unknown"}</span>
            {#if k.num_seeds >= 0}<span>{k.num_seeds} seeds</span>{/if}
            {#if k.num_leeches >= 0}<span>{k.num_leeches} peers</span>{/if}
          </div>
          {#if k.msg}<div class="dim">{k.msg}</div>{/if}
        </li>
      {/each}
    </ul>
  {:else}
    {#key r.id}
      <div class="opts">
        <label class="sw"><input type="checkbox" checked={t.sequential} onchange={() => act("toggle-sequential")} /> Download in order</label>
        <label class="sw"><input type="checkbox" checked={t.first_last} onchange={() => act("toggle-first-last")} /> First and last pieces first</label>
        <label class="sw"><input type="checkbox" checked={t.forced} onchange={(e) => act("force", e.currentTarget.checked)} /> Run outside the queue and its limits</label>
        <label class="sw"><input type="checkbox" checked={t.super_seeding} onchange={(e) => act("super-seeding", e.currentTarget.checked)} /> Super seeding (for the first seed)</label>
        <label class="fl"><span>Limit down</span><input type="number" min="0" placeholder="None" value={kb(t.dl_limit)} onchange={limit("limit-down")} /> KB/s</label>
        <label class="fl"><span>Limit up</span><input type="number" min="0" placeholder="None" value={kb(t.up_limit)} onchange={limit("limit-up")} /> KB/s</label>
        <label class="fl"><span>Stop at ratio</span><input type="number" min="0" step="0.1" placeholder="As set in qBittorrent" value={t.ratio_limit ?? ""} onchange={(e) => act("limit-ratio", e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} /></label>
        <label class="fl"><span>Category</span><input type="text" list="dl-cats" placeholder="None" value={t.category} onchange={(e) => act("category", e.currentTarget.value)} /></label>
        <div class="fl"><span>Tags</span>
          <span class="tags">
            {#each t.tags as g (g)}<button class="tag" title="take this tag off" onclick={() => act("untag", g)}>{g} <Icon name="x" size={11} /></button>{/each}
            <input type="text" list="dl-tags" placeholder="Add" onchange={(e) => { if (e.currentTarget.value.trim()) act("tag", e.currentTarget.value); e.currentTarget.value = ""; }} />
          </span>
        </div>
        <div class="fl"><span>Folder</span><button class="btn" onclick={onmove}><Icon name="folder-input" size={15} /> Move its files</button></div>
      </div>
    {/key}
  {/if}
  </div>
</aside>

<style>
  .dd { padding: 18px; min-width: 0; }
  header { display: flex; align-items: flex-start; gap: 8px; }
  h3 { flex: 1; min-width: 0; margin: 4px 0 0; font-size: 16.5px; line-height: 1.3; overflow-wrap: anywhere; }
  .x { flex: none; display: grid; place-items: center; width: 34px; height: 34px; border: 0; border-radius: var(--radius-sm); background: none; color: var(--txt-dim); }
  .x:hover { background: var(--bg-hover); color: var(--txt); }
  .bar { height: 5px; margin: 12px 0 10px; border-radius: 3px; overflow: hidden; background: var(--line); }
  .bar i { display: block; height: 100%; background: var(--fill); }
  .bar[data-state="seeding"] i, .bar[data-state="done"] i { background: var(--ok); }
  .bar[data-state="paused"] i { background: var(--txt-faint); }
  .bar.thin { height: 3px; margin: 6px 0 0; }
  .tabs2 { display: flex; gap: 2px; margin: 14px -8px 12px; border-bottom: 1px solid var(--line); overflow-x: auto; scrollbar-width: none; }
  .tabs2 button { flex: none; height: 38px; padding: 0 9px; border: 0; border-bottom: 2px solid transparent; background: none; color: var(--txt-dim); font-size: 14px; font-weight: 500; }
  .tabs2 button.on { color: var(--accent); border-color: var(--accent); font-weight: 600; }
  .tabs2 span { margin-left: 5px; font-size: 12.5px; }
  dl { margin: 0; font-size: 14px; }
  dl > div { display: grid; grid-template-columns: 92px minmax(0, 1fr); gap: 12px; padding: 4px 0; }
  h4 { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; margin: 0 0 4px; padding-bottom: 6px; border-bottom: 1px solid var(--line); font-size: 14px; }
  h4 .link { font-size: 13.5px; }
  .groups { display: grid; gap: 20px; }
  .sum { --st: var(--accent); display: flex; flex-wrap: wrap; gap: 14px 26px; padding: 6px 0 18px; }
  .sum[data-state="seeding"] { --st: var(--teal); }
  .sum[data-state="done"] { --st: var(--ok); }
  .sum[data-state="paused"], .sum[data-state="queued"] { --st: var(--amber); }
  .sum[data-state="searching"], .sum[data-state="checking"] { --st: var(--violet); }
  .sum[data-state="failed"] { --st: var(--danger); }
  .how { flex: 1 1 260px; min-width: 0; }
  .how > div:first-child { display: flex; align-items: baseline; gap: 10px; white-space: nowrap; }
  .how b { font-size: 22px; line-height: 1.2; }
  .word { color: var(--st); font-weight: 600; }
  .how .dim { margin-top: 5px; font-size: 13px; white-space: nowrap; }
  .how .bar, .wide .how .bar { display: block; height: 8px; margin: 6px 0 0; border-radius: 5px; }
  .how .bar i { background: var(--st); }
  .sum[data-state="downloading"] .bar i { background: var(--fill); }
  .big { min-width: 74px; white-space: nowrap; }
  .big span { display: block; font-size: 13px; color: var(--txt-dim); }
  .big b { display: block; font-size: 17px; line-height: 1.35; }
  .big.down b { color: var(--accent); }
  .big.up b { color: var(--teal); }
  dt, .dim { color: var(--txt-dim); }
  dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .rows { list-style: none; margin: 0; padding: 0; }
  .rows li { padding: 10px 0; border-bottom: 1px solid var(--line); font-size: 14px; }
  .rows .out { opacity: .6; }
  .n { font-weight: 500; overflow-wrap: anywhere; }
  .s { display: flex; flex-wrap: wrap; align-items: center; gap: 2px 14px; margin-top: 2px; color: var(--txt-dim); font-size: 13.5px; }
  .s select { margin-left: auto; height: 30px; padding: 0 6px; border: 1px solid var(--line); border-radius: var(--radius-sm); background: var(--bg); color: var(--txt); font-size: 13.5px; }
  .good { color: var(--ok); }
  .bad { color: var(--err); }
  .all { display: flex; gap: 14px; }
  .all > :first-child { flex: 1; }
  .opts p { margin: 0; font-size: 13.5px; }
  .opts { display: flex; flex-direction: column; gap: 12px; }
  .sw { display: flex; align-items: center; gap: 10px; }
  .fl { display: flex; align-items: center; gap: 10px; color: var(--txt-dim); }
  .fl > span:first-child { flex: 0 0 96px; color: var(--txt); }
  .fl input { flex: 1; min-width: 0; height: 36px; padding: 0 10px; border: 1px solid var(--pop-line); border-radius: var(--radius-sm); background: var(--bg); color: var(--txt); font-size: 14px; }
  .tags { flex: 1; min-width: 0; display: flex; flex-wrap: wrap; gap: 6px; }
  .tags input { flex: 1 1 80px; }
  .tag { display: inline-flex; align-items: center; gap: 6px; height: 30px; padding: 0 10px; border: 0; border-radius: var(--radius-sm); background: var(--accent-soft); color: var(--accent); font-size: 13.5px; }
  /* under the list: one line of head, then columns, and a line for each thing */
  .wide { height: 100%; padding: 0; display: grid; grid-template: "h t x" 46px "e e e" auto "i i i" 1fr / minmax(0, 1fr) auto 48px; }
  .wide header { display: contents; }
  .wide h3 { grid-area: h; align-self: center; margin: 0; padding-left: 20px; font-size: 15px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .wide header .x { grid-area: x; align-self: center; }
  .wide > .bar { display: none; }
  .wide .tabs2 { grid-area: t; margin: 0; border: 0; padding-right: 8px; align-items: center; }
  .wide .tabs2 button { height: 46px; }
  .wide > .bad { grid-area: e; margin: 0; padding: 0 20px 8px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .wide .in { grid-area: i; min-height: 0; overflow-y: auto; padding: 4px 20px 16px; border-top: 1px solid var(--line); }
  .wide .groups { grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 24px; }
  .wide .groups.one { grid-template-columns: minmax(0, 2fr) minmax(0, 4fr) minmax(0, 3fr); }
  .wide .sum { flex-wrap: nowrap; padding: 10px 0 16px; }
  .wide .how { flex: 1 1 170px; min-width: 150px; }
  .wide dd { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .wide .rows li { display: flex; align-items: center; gap: 18px; padding: 7px 0; white-space: nowrap; }
  .wide .n { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .wide .s { flex: none; flex-wrap: nowrap; margin: 0; }
  .wide .s span { min-width: 84px; }
  .wide .bar.thin { order: -1; flex: none; width: 90px; margin: 0; }
  .wide .rows .dim { overflow: hidden; text-overflow: ellipsis; }
  .wide .all { padding: 6px 0; }
  .wide .opts { display: grid; grid-template-columns: repeat(auto-fill, minmax(310px, 1fr)); gap: 10px 32px; padding-top: 8px; }
  @media (max-width: 720px), (max-width: 960px) and (max-height: 500px) and (pointer: coarse) { .fl input, .s select { font-size: 16px; } .x { width: 44px; height: 44px; margin: -6px -8px 0 0; } .sw { min-height: 32px; } }
</style>
