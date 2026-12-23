<script>
  // Beside the list on a wide window: the picture (or first page) and the facts of the one file
  // that is selected or under the keyboard cursor, or a sum of the selection.
  import { downloadUrl, folderCount, humanSize, kindName } from "./api.js";
  import { fmtTs } from "./settings.svelte.js";
  import Thumb from "./Thumb.svelte";
  import Icon from "./Icon.svelte";

  let { entry = null, picked = [], onopen } = $props();

  const LABELS = { ".dur": "Length", res: "Size in pixels", ac: "Sound", vc: "Picture", fmt: "Format", circle: "Album artist" };
  let tags = $derived(
    Object.entries(entry?.tags || {})
      .filter(([k, v]) => v !== "" && v != null && (!k.startsWith(".") || LABELS[k]))
      .slice(0, 8),
  );
  const clock = (s) => {
    const n = Math.round(+s);
    const h = Math.floor(n / 3600);
    const m = Math.floor((n % 3600) / 60);
    return (h ? `${h}:${String(m).padStart(2, "0")}` : m) + ":" + String(n % 60).padStart(2, "0");
  };
  const show = (k, v) => (k === ".dur" && +v ? clock(v) : String(v));
  const label = (k) => LABELS[k] || k[0].toUpperCase() + k.slice(1);
</script>

<aside class="preview" aria-label="preview">
  {#if picked.length > 1}
    <h2>{picked.length} selected</h2>
    <p>{humanSize(picked.reduce((n, e) => n + (e.sz || 0), 0))}</p>
  {:else if entry}
    {#key entry.vpath}
      <button class="pv-pic" title="open {entry.name}" onclick={() => onopen(entry)}><Thumb {entry} whole /></button>
    {/key}
    <h2 title={entry.name}>{entry.name}</h2>
    <p>{kindName(entry)}{entry.isDir ? (folderCount(entry) ? `, ${folderCount(entry)}` : "") : `, ${humanSize(entry.sz)}`}</p>
    <dl>
      {#if entry.ts}<dt>Changed</dt><dd>{fmtTs(entry.ts)}</dd>{/if}
      {#each tags as [k, v] (k)}<dt>{label(k)}</dt><dd>{show(k, v)}</dd>{/each}
    </dl>
    <div class="pv-acts">
      <button class="btn" onclick={() => onopen(entry)}>Open</button>
      {#if !entry.isDir}<a class="btn" href={downloadUrl(entry.vpath)}><Icon name="download" size={15} /> Download</a>{/if}
    </div>
  {:else}
    <p class="pv-none">Select a file to see it here.</p>
  {/if}
</aside>
