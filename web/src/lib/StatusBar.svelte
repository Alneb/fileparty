<script>
  // The thin bar along the bottom (the status bar): the folder's counts on the left; the
  // upload queue, the server's free space and who we are signed in as on the right. Read-only
  // state at a glance — every action stays in the toolbar and the top bar.
  import { humanSize } from "./api.js";

  // entries: the listed entries; selected: how many are selected; listing: `?ls` (srvinf, acct);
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
  let who = $derived(listing?.acct && listing.acct !== "*" ? listing.acct : "");
  const plural = (n, w) => `${n} ${w}${n === 1 ? "" : "s"}`;
</script>

<footer class="statusbar" aria-label="status">
  <span>
    {#if dirs}{plural(dirs, "folder")}{/if}{#if dirs && files}{" · "}{/if}{#if files}{plural(files, "file")}{/if}{#if !entries.length}empty{/if}
    {#if bytes}<span class="faint">{" · "}{humanSize(bytes)}</span>{/if}
  </span>
  {#if selected}<span class="sel">{selected} selected</span>{/if}
  <span class="grow"></span>
  {#if open.length}
    <span class="up" title="uploading">
      <span class="bar"><span style:width="{pct}%"></span></span>
      uploading {plural(open.length, "file")} · {pct}%
    </span>
  {/if}
  {#if failed}<span class="bad">{failed} failed</span>{/if}
  {#if space}<span class="faint">{space}</span>{/if}
  <span class="who" title={who ? "signed in" : "not signed in"}>
    <span class="dot" class:on={!!who}></span>{who || "guest"}
  </span>
</footer>

<style>
  .statusbar {
    flex: none; display: flex; align-items: center; gap: 14px; height: 26px; padding: 0 14px;
    background: var(--bg); border-top: 1px solid var(--line-soft);
    color: var(--txt-dim); font-size: 12px; white-space: nowrap; overflow: hidden;
    font-variant-numeric: tabular-nums;
  }
  .grow { flex: 1; }
  .faint { color: var(--txt-faint); }
  .sel { color: var(--accent); }
  .bad { color: var(--danger); }
  .up { display: inline-flex; align-items: center; gap: 8px; color: var(--accent); }
  .bar { width: 64px; height: 4px; border-radius: 999px; background: var(--accent-soft); overflow: hidden; }
  .bar span { display: block; height: 100%; background: var(--accent); transition: width .3s; }
  .who { display: inline-flex; align-items: center; gap: 6px; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--txt-faint); }
  .dot.on { background: var(--ok); }
  @media (max-width: 560px) { .faint { display: none; } }
</style>
