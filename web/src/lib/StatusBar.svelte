<script>
  // The thin bar along the bottom (the status bar): the folder's counts on the left; the
  // upload queue on the right (and the free space, when the tree that shows it is hidden). Read-only
  // state at a glance: every action stays in the toolbar and the top bar.
  import { humanSize } from "./api.js";

  // entries: the listed entries; selected: how many are selected; listing: `?ls` (srvinf);
  // uq: the upload queue ({status, pct, file})
  let { entries = [], selected = 0, listing = null, uq = [] } = $props();

  let dirs = $derived(entries.filter((e) => e.isDir).length);
  let files = $derived(entries.length - dirs);
  let bytes = $derived(entries.reduce((n, e) => n + (e.isDir ? 0 : e.sz || 0), 0));

  // the queue: what is still to send, and the overall progress weighted by size
  let open = $derived(uq.filter((x) => x.status === "pending" || x.status === "uploading"));
  let failed = $derived(uq.filter((x) => x.status === "error").length);
  let pct = $derived.by(() => {
    const tot = open.reduce((n, x) => n + (x.file?.size || 1), 0);
    const done = open.reduce((n, x) => n + ((x.file?.size || 1) * (x.pct || 0)) / 100, 0);
    return tot ? Math.floor((100 * done) / tot) : 0;
  });

  // srvinf is "fileparty // 1.9 GiB free of 6.7 GiB": the part after the name
  let space = $derived(String(listing?.srvinf || "").replace(/^[^/]*\/\/\s*/, ""));
  const plural = (n, w) => `${n} ${w}${n === 1 ? "" : "s"}`;
</script>

<footer class="statusbar" aria-label="status">
  <span>
    {[dirs && plural(dirs, "folder"), files && plural(files, "file"), bytes && humanSize(bytes)].filter(Boolean).join(", ") || "Empty"}
  </span>
  {#if selected}<span class="sel">{selected} selected</span>{/if}
  <span class="grow"></span>
  {#if open.length}
    <span class="up" title="uploading">
      <span class="bar"><span style:width="{pct}%"></span></span>
      Uploading {plural(open.length, "file")}<b>{pct}%</b>
    </span>
  {/if}
  {#if failed}<span class="bad">{failed} failed</span>{/if}
  {#if space}<span class="faint space">{space}</span>{/if}
</footer>

<style>
  .statusbar {
    flex: none; display: flex; align-items: center; gap: 16px; height: 34px; padding: 0 18px;
    border-top: 1px solid var(--line); color: var(--txt-dim); font-size: 13px; white-space: nowrap; overflow: hidden;
  }
  .grow { flex: 1; }
  .sel { color: var(--accent); font-weight: 600; }
  .bad { color: var(--danger); }
  .up { display: inline-flex; align-items: center; gap: 10px; color: var(--txt); }
  .up b { font-weight: 600; }
  .bar { width: 88px; height: 4px; border-radius: 2px; background: var(--line); overflow: hidden; }
  .bar span { display: block; height: 100%; background: var(--fill); transition: width .3s; }
  @media (min-width: 861px) { .space { display: none; } }
</style>
