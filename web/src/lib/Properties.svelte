<script>
  import DlgTitle from "./DlgTitle.svelte";
  import { humanSize, fileUrl } from "./api.js";
  import Icon from "./Icon.svelte";
  import { fmtTs } from "./settings.svelte.js";

  let { entry: e, onclose, flash } = $props();

  let tagKeys = $derived(Object.keys(e.tags || {}).filter((k) => !k.startsWith(".")));

  function fmtDate(ts) {
    if (!ts) return "";
    // the listing's format and the UTC setting, not the browser's locale ("11/22/2026, 12:20 AM")
    return fmtTs(ts, { seconds: true });
  }

  async function copyPath() {
    try {
      await navigator.clipboard.writeText(e.vpath);
      flash?.("path copied");
    } catch {
      flash?.(e.vpath);
    }
  }

  function onKey(ev) {
    if (ev.key === "Escape") {
      ev.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(ev) => { if (ev.target === ev.currentTarget) onclose(); }}>
  <div class="dlg props" role="dialog" aria-label="properties">
    <DlgTitle icon={e.isDir ? "folder" : "file"} {onclose}>{e.name}</DlgTitle>

    <table class="props-tbl">
      <tbody>
        <tr><th>Type</th><td>{e.isDir ? "folder" : e.kind + (e.ext ? ` (.${e.ext})` : "")}</td></tr>
        <tr>
          <th>Path</th>
          <td class="props-path">
            <span title={e.vpath}>{e.vpath}</span>
            <button class="upq-btn" title="copy path" onclick={copyPath}><Icon name="copy" size={12} /></button>
          </td>
        </tr>
        {#if !e.isDir}
          <tr><th>Size</th><td>{humanSize(e.sz)} ({e.sz.toLocaleString()} bytes)</td></tr>
        {:else if e.tags?.[".files"] != null}
          <tr><th>Items</th><td>{e.tags[".files"]}</td></tr>
        {/if}
        {#if e.ts}
          <tr><th>Modified</th><td>{fmtDate(e.ts)}</td></tr>
        {/if}
        {#if !e.isDir}
          <tr><th>Link</th><td class="props-path"><a href={fileUrl(e.vpath)} target="_blank" rel="noopener">{e.name}</a></td></tr>
        {/if}
        {#each tagKeys as k (k)}
          <tr><th>{k}</th><td>{e.tags[k]}</td></tr>
        {/each}
      </tbody>
    </table>

    <div class="dlg-btns">
      <button class="btn" onclick={onclose}>Close</button>
    </div>
  </div>
</div>
