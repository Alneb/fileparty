<script>
  // The control panel's view of what the server downloads. `brief`: only what runs now (Activity).
  import { onDestroy } from "svelte";
  import { listDownloads, humanSize } from "./api.js";
  import { ACTIVE, stateWord, rate, pct, pctWord, span } from "./downloads.js";
  import Icon from "./Icon.svelte";

  let { brief = false, onopen } = $props();

  let data = $state(null);
  let err = $state("");
  let timer = 0;
  let gone = false;
  async function load() {
    try {
      if (!document.hidden) data = await listDownloads();
      err = "";
    } catch (e) {
      err = e.message || String(e);
    }
    if (!gone) timer = setTimeout(load, 3000);
  }
  load();
  onDestroy(() => { gone = true; clearTimeout(timer); });

  let rows = $derived(data?.rows ?? []);
  let running = $derived(rows.filter((r) => ACTIVE.includes(r.state)));
  let failed = $derived(rows.filter((r) => r.state === "failed"));
  let sum = (k) => rows.reduce((a, r) => a + (r[k] || 0), 0);
  let qb = $derived(data?.qbittorrent);
  let sv = $derived(qb?.server);
  let set = $derived(data?.set);
  const CONN = { connected: "Connected", firewalled: "Connected, but others cannot reach it (closed port)", disconnected: "No connection to the internet" };
  const limit = (n) => (n > 0 ? humanSize(n) + "/s" : "None");

  let facts = $derived(!data ? [] : [
    ["Fetches links with", [data.aria2 && "aria2", data.curl && "curl"].filter(Boolean).join(" and ") || "Nothing: neither aria2 nor curl is installed"],
    ["Suggested folder", data.dir ?? "None"],
    ...(set ? [
      ["At the same time", String(set.at_once)],
      ["Largest file", set.max_size ? humanSize(set.max_size) : "No limit"],
      ["Who may use it", set.accounts.includes("*") ? "Everyone signed in" : ["Admins", ...set.accounts].join(", ")],
      ["Private addresses", set.lan.includes("*") ? "Allowed" : set.lan.length ? "Only " + set.lan.join(", ") : "Refused"],
    ] : []),
  ]);
  let qfacts = $derived(!qb ? [] : !qb.ok ? [["Status", qb.error]] : [
    ["Status", sv ? (CONN[sv.connection_status] ?? sv.connection_status) : "Connected"],
    ["Saves in", qb.folders.join(", ") || "No folder is set (fetch-qbt-map)"],
    ...(sv ? [
      ["Speed", `${rate(sv.dl_info_speed) || "0 B/s"} down, ${rate(sv.up_info_speed) || "0 B/s"} up`],
      ["Limits", `${limit(sv.dl_rate_limit)} down, ${limit(sv.up_rate_limit)} up`],
      ["This session", `${humanSize(sv.dl_info_data)} down, ${humanSize(sv.up_info_data)} up`],
      ["In all", `${humanSize(sv.alltime_dl)} down, ${humanSize(sv.alltime_ul)} up, ratio ${sv.global_ratio}`],
      ["Peers", String(sv.total_peer_connections)],
      ["Free space", humanSize(sv.free_space_on_disk)],
    ] : []),
  ]);
</script>

{#snippet list(items)}
  <ul class="rows">
    {#each items as r (r.id)}
      <li data-state={r.state}>
        <span class="n" title={r.title}>{r.title}</span>
        <span class="s" title={r.error}>{r.error ?? stateWord(r)}</span>
        {#if r.state !== "failed"}
        <span class="bar"><i style="width:{pct(r) ?? 0}%"></i></span>
        <span class="v">{pctWord(pct(r)) || humanSize(r.done)}</span>
        <span class="v">{rate(r.speed) || "–"}</span>
        <span class="v">{r.eta == null ? "–" : span(r.eta)}</span>
        {/if}
      </li>
    {/each}
  </ul>
{/snippet}

{#snippet dl(items)}
  <dl>{#each items as [k, v] (k)}<dt>{k}</dt><dd>{v}</dd>{/each}</dl>
{/snippet}

{#if err}<div class="fp-err">{err}</div>{/if}
{#if brief}
  {#if data}
    <section>
      <h3>Downloads <button class="link" onclick={onopen}>Open Downloads</button></h3>
      {#if running.length}{@render list(running.slice(0, 6))}{#if running.length > 6}<p>and {running.length - 6} more</p>{/if}
      {:else}<p>The server is not downloading anything</p>{/if}
    </section>
  {/if}
{:else if !data}
  {#if !err}<div class="state muted">Loading…</div>{/if}
{:else}
  <div class="tiles">
    <div><b class="down">{rate(sum("speed")) || "0 B/s"}</b><span>Down</span></div>
    <div><b class="up">{rate(sum("up")) || "0 B/s"}</b><span>Up</span></div>
    <div><b>{running.length}</b><span>Downloading</span></div>
    <div><b>{rows.filter((r) => r.state === "seeding").length}</b><span>Seeding</span></div>
    <div><b class:bad={failed.length}>{failed.length}</b><span>Failed</span></div>
    <div><b>{rows.length}</b><span>In the list</span></div>
  </div>
  <div><button class="btn primary" onclick={onopen}><Icon name="download" size={16} /> Open Downloads</button></div>
  {#if running.length}<section><h3>Now</h3>{@render list(running)}</section>{/if}
  {#if failed.length}<section><h3>Failed</h3>{@render list(failed)}</section>{/if}
  {#if qb}<section><h3>qBittorrent</h3>{@render dl(qfacts)}</section>{/if}
  <section><h3>Settings</h3>{@render dl(facts)}
    {#if set}<p>Set in the server's configuration file</p>{/if}
  </section>
{/if}

<style>
  section { padding-top: 16px; border-top: 1px solid var(--line); }
  h3 { display: flex; justify-content: space-between; align-items: center; margin: 0 0 10px; font-size: 14px; font-weight: 700; color: var(--txt); }
  h3 .link { font-weight: 500; }
  p { margin: 8px 0 0; font-size: 13.5px; color: var(--txt-dim); }
  .tiles { display: grid; grid-template-columns: repeat(6, auto); gap: 12px; }
  .tiles div { display: flex; flex-direction: column; gap: 2px; }
  .tiles b { font-size: 19px; color: var(--txt); white-space: nowrap; }
  .tiles .down { color: var(--accent); }
  .tiles .up { color: var(--teal); }
  .tiles .bad { color: var(--err); }
  .tiles span { font-size: 13px; color: var(--txt-dim); }
  .rows { list-style: none; margin: 0; padding: 0; }
  .rows li { display: grid; grid-template-columns: minmax(0, 1fr) 6.5rem 64px 52px 72px 48px; gap: 10px; align-items: center; min-height: 36px; font-size: 14px; }
  .rows li[data-state="failed"] { grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr); }
  .n, .s, .v { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .n { font-weight: 500; }
  .s { color: var(--accent); }
  [data-state="failed"] .s { color: var(--err); }
  .v { text-align: right; color: var(--txt-dim); font-variant-numeric: tabular-nums; }
  .bar { height: 7px; border-radius: 4px; background: var(--line); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--fill); }
  dl { display: grid; grid-template-columns: 11rem minmax(0, 1fr); gap: 8px 16px; margin: 0; font-size: 14px; }
  dt { color: var(--txt-dim); }
  dd { margin: 0; overflow-wrap: anywhere; }
  @media (max-width: 720px) {
    .tiles { grid-template-columns: repeat(3, 1fr); }
    .rows li[data-state] { grid-template-columns: minmax(0, 1fr) auto auto; gap: 4px 12px; padding: 8px 0; }
    .n, [data-state="failed"] .s { grid-column: 1 / -1; }
    [data-state="failed"] .s { white-space: normal; }
    .rows .bar { grid-column: 1 / -1; grid-row: 3; }
    .rows .v:last-child { display: none; }
    dl { grid-template-columns: 1fr; gap: 2px; }
    dd { margin-bottom: 8px; }
  }
</style>
