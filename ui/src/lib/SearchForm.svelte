<script>
  import Icon from "./Icon.svelte";
  // The search form (upstream's 🔎 panel, `s_*`): fields become one query (searchq.js) that
  // goes through the same `?srch` as the search box. The form keeps its values while open.
  import { formQuery } from "./searchq.js";

  // onfind(files): find server files with the same content as these local files (by hash)
  let { onsearch, onclose, onfind = null, taglist = [] } = $props();
  let findInput = $state();

  let f = $state({ name: "", path: "", tags: "", szl: "", szu: "", dtl: "", dtu: "", utl: "", utu: "", adv: "" });
  let query = $derived(formQuery(f));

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

<form class="sf-panel" onsubmit={submit}>
  <label>name contains<input bind:value={f.name} placeholder="words; -not ^start end$" /></label>
  <label>path contains<input bind:value={f.path} placeholder="folder words" /></label>
  <label>tags contain<input bind:value={f.tags} placeholder="any tag: artist, album, …" /></label>
  <div class="sf-pair">
    <label>size from (MiB)<input type="number" min="0" step="any" bind:value={f.szl} /></label>
    <label>to (MiB)<input type="number" min="0" step="any" bind:value={f.szu} /></label>
  </div>
  <div class="sf-pair">
    <label>modified after<input type="date" bind:value={f.dtl} /></label>
    <label>before<input type="date" bind:value={f.dtu} /></label>
  </div>
  <div class="sf-pair">
    <label>uploaded after<input type="date" bind:value={f.utl} /></label>
    <label>before<input type="date" bind:value={f.utu} /></label>
  </div>
  <label>
    tag values
    <input bind:value={f.adv} placeholder={taglist.includes(".dur") ? ".dur>300 artist=name" : "key=value key>number"} />
  </label>
  <div class="sf-q" title="the query sent to the server">{query || "fill any field"}</div>
  {#if onfind}
    <div class="sf-find">
      <div>
        <b>already on the server?</b>
        <span class="muted">pick files: they are hashed here (never uploaded) and every copy the server has is listed, whatever its name</span>
      </div>
      <button type="button" class="btn" onclick={() => findInput.click()}><Icon name="search" size={14} /> find copies of files…</button>
      <input type="file" multiple hidden bind:this={findInput} onchange={(e) => { const fs = [...e.currentTarget.files]; e.currentTarget.value = ""; if (fs.length) onfind(fs); }} />
    </div>
  {/if}
  <div class="dlg-btns">
    <button type="button" class="btn ghost" onclick={onclose}>close</button>
    <button type="submit" class="btn primary" disabled={!query}>search</button>
  </div>
</form>
