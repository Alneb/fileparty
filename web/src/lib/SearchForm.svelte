<script>
  import Icon from "./Icon.svelte";
  // The search form (upstream's 🔎 panel, `s_*`): fields become one query (searchq.js) that
  // goes through the same `?srch` as the search box. The form keeps its values while open.
  import { formQuery } from "./searchq.js";

  // onfind(files): find server files with the same content as these local files (by hash)
  let { onsearch, onclose, onfind = null, taglist = [] } = $props();
  let findInput = $state();
  let nameInput = $state();
  $effect(() => nameInput?.focus());

  let f = $state({ name: "", path: "", tags: "", szl: "", szu: "", dtl: "", dtu: "", utl: "", utu: "", adv: "" });
  let query = $derived(formQuery(f));
  // the less-used filters fold away; how many of them hold a value stays on the line
  let more = $state(false);
  let moreUsed = $derived(["path", "tags", "szl", "szu", "dtl", "dtu", "utl", "utu", "adv"].filter((k) => String(f[k]).trim()).length);

  function submit(e) {
    e.preventDefault();
    if (query) onsearch(query);
  }
  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<!-- One main field, the rest folded under "more filters" as label | control
     rows; the query preview only when there is one; "find copies" as one quiet line. -->
<form class="sf-panel" onsubmit={submit}>
  <div class="sf-main">
    <Icon name="search" size={16} />
    <input bind:this={nameInput} bind:value={f.name} placeholder="File name contains…" aria-label="name contains" title="words; -word excludes; ^start and end$ anchor" />
  </div>

  <button type="button" class="sf-more" aria-expanded={more} onclick={() => (more = !more)}>
    <span class="chev" class:open={more}><Icon name="chevron-right" size={14} /></span> More filters
    {#if moreUsed}<i>{moreUsed}</i>{/if}
  </button>

  {#if more}
    <div class="sf-rows">
      <label class="sf-row"><span>folder</span><input bind:value={f.path} placeholder="Words in the path" /></label>
      <label class="sf-row"><span>any tag</span><input bind:value={f.tags} placeholder="artist, album, …" /></label>
      <div class="sf-row">
        <span>size</span>
        <div class="sf-range">
          <input type="number" min="0" step="any" bind:value={f.szl} placeholder="From" aria-label="size from (MiB)" />
          <em>–</em>
          <input type="number" min="0" step="any" bind:value={f.szu} placeholder="To" aria-label="size to (MiB)" />
          <small>MiB</small>
        </div>
      </div>
      <div class="sf-row">
        <span>modified</span>
        <div class="sf-range">
          <input type="date" bind:value={f.dtl} aria-label="modified after" />
          <em>–</em>
          <input type="date" bind:value={f.dtu} aria-label="modified before" />
        </div>
      </div>
      <div class="sf-row">
        <span>uploaded</span>
        <div class="sf-range">
          <input type="date" bind:value={f.utl} aria-label="uploaded after" />
          <em>–</em>
          <input type="date" bind:value={f.utu} aria-label="uploaded before" />
        </div>
      </div>
      <label class="sf-row">
        <span>tag values</span>
        <input bind:value={f.adv} placeholder={taglist.includes(".dur") ? ".dur>300 artist=name" : "key=value key>number"} />
      </label>
    </div>
  {/if}

  {#if query}<code class="sf-q" title="the query sent to the server">{query}</code>{/if}

  <div class="sf-foot">
    {#if onfind}
      <span class="sf-find" title="pick local files: they are hashed here (never uploaded) and every copy the server has is listed, whatever its name">
        <button type="button" class="btn ghost" onclick={() => findInput.click()}>Find copies of local files…</button>
        <input type="file" multiple hidden bind:this={findInput} onchange={(e) => { const fs = [...e.currentTarget.files]; e.currentTarget.value = ""; if (fs.length) onfind(fs); }} />
      </span>
    {/if}
    <span class="grow"></span>
    <button type="button" class="btn ghost" onclick={onclose}>Close</button>
    <button type="submit" class="btn primary" disabled={!query}>Search</button>
  </div>
</form>

<style>
  .sf-main {
    display: flex; align-items: center; gap: .6rem; height: 40px; padding: 0 12px;
    background: var(--bg); border: 1px solid var(--pop-line); border-radius: var(--radius-sm); color: var(--txt-faint);
  }
  .sf-main:focus-within { border-color: var(--accent); }
  .sf-main input { flex: 1; min-width: 0; font: inherit; font-size: 14.5px; color: var(--txt); background: none; border: 0; outline: none; padding: 0; }
  .sf-more {
    align-self: flex-start; display: inline-flex; align-items: center; gap: .4rem; padding: .2rem .1rem;
    border: 0; background: none; color: var(--txt-dim); font-size: 14.5px;
  }
  .sf-more:hover { color: var(--txt); }
  .sf-more i { font-style: normal; font-size: .7rem; color: var(--accent); background: var(--accent-soft); border-radius: 999px; padding: 0 .45rem; }
  .chev { display: inline-block; transition: transform .15s var(--ease, ease); }
  .chev.open { transform: rotate(90deg); }
  .sf-rows { display: flex; flex-direction: column; }
  .sf-row { display: grid; grid-template-columns: 6.5rem 1fr; align-items: center; gap: .8rem; padding: 5px 0; }
  .sf-row > span { color: var(--txt-dim); }
  .sf-range { display: flex; align-items: center; gap: .45rem; min-width: 0; }
  .sf-range input { flex: 1; min-width: 0; }
  .sf-range em { font-style: normal; color: var(--txt-faint); }
  .sf-range small { color: var(--txt-faint); font-size: .78rem; }
  .sf-q {
    font-family: var(--mono); font-size: .76rem; color: var(--txt-dim); background: var(--bg-hover);
    border-radius: var(--radius-sm); padding: .35rem .55rem; word-break: break-all;
  }
  .sf-foot { display: flex; align-items: center; gap: .5rem; padding-top: .3rem; }
  .sf-foot .grow { flex: 1; }
  .sf-find .btn { padding-left: .3rem; padding-right: .3rem; background: none; color: var(--txt-dim); font-weight: 400; }
  .sf-find .btn:hover { color: var(--accent); background: none; }
  @media (max-width: 560px) {
    .sf-row { grid-template-columns: 1fr; gap: .25rem; }
    .sf-foot { flex-wrap: wrap; }
    .sf-find { flex-basis: 100%; }
    .sf-foot .grow { display: none; }
    .sf-foot > :global(.btn) { flex: 1; height: 44px; }
    .sf-more { min-height: 40px; }
  }
  .sf-row > span::first-letter { text-transform: uppercase; }
  .sf-row > span { display: block; }
</style>
