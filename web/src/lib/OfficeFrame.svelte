<script>
  // Office document in the server's WOPI editor (fileparty --wopi → Euro-Office),
  // full-window like Nextcloud's. The editor saves by itself. The bar offers what the
  // preview's does (user, 2026-10-02); rename/move/delete close the editor FIRST, since
  // Euro-Office holds the file open under its current path.
  import Icon from "./Icon.svelte";
  import { officeUrl, downloadUrl } from "./api.js";
  let { entry, onclose, onrename = null, onmoveto = null, onshare = null, ondelete = null, flash = null } = $props();
  const src = $derived(officeUrl(entry.vpath));
  let box = $state();
  let isFs = $state(false);

  // a link that reopens THIS document in the editor: the WOPI launch URL (folder/?wopi=file),
  // which the server answers with the editor and a fresh token. The old "/ui/#vpath" hash route
  // is gone (the UI now routes by real path, and the embedded UI has no /ui mount).
  async function copyLink() {
    const link = new URL(src, location.href).href;
    try {
      await navigator.clipboard.writeText(link);
      flash?.("link copied");
    } catch {}
  }
  async function toggleFs() {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await box?.requestFullscreen?.();
  }
  $effect(() => {
    const onFs = () => (isFs = !!document.fullscreenElement);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  });
  // close the editor, then act on the file it held open
  function after(fn) {
    return () => { onclose(); fn(entry); };
  }
</script>

<svelte:window onkeydown={(e) => { if (e.key === "Escape" && e.target === document.body) onclose(); }} />

<div class="office" bind:this={box}>
  <div class="office-top">
    <span class="title">{entry.name}</span>
    <span class="hint">changes save automatically</span>
    {#if onrename}<button class="btn ghost" title="rename (closes the editor)" onclick={after(onrename)}><Icon name="pencil" size={13} /></button>{/if}
    {#if onmoveto}<button class="btn ghost" title="move to… (closes the editor)" onclick={after(onmoveto)}><Icon name="folder-input" size={13} /></button>{/if}
    {#if onshare}<button class="btn ghost" title="share…" onclick={() => onshare(entry)}><Icon name="share" size={13} /></button>{/if}
    <button class="btn ghost" title="copy link" onclick={copyLink}><Icon name="link" size={13} /></button>
    <a class="btn ghost" href={downloadUrl(entry.vpath)} title="download"><Icon name="download" size={13} /></a>
    <a class="btn ghost" href={src} target="_blank" rel="noopener" title="open in a new tab"><Icon name="external" size={13} /></a>
    <button class="btn ghost" title="fullscreen" onclick={toggleFs}><Icon name={isFs ? "minimize" : "maximize"} size={13} /></button>
    {#if ondelete}<button class="btn ghost danger" title="delete (closes the editor)" onclick={after(ondelete)}><Icon name="trash" size={13} /></button>{/if}
    <button class="btn" onclick={onclose} title="close (Esc)"><Icon name="x" size={13} /> close</button>
  </div>
  <iframe title={entry.name} {src} allow="clipboard-read *; clipboard-write *; fullscreen *"></iframe>
</div>

<style>
  .office {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .office-top {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--line);
    background: var(--bg-elev);
  }
  .title {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .danger:hover {
    background: var(--danger);
    color: #fff;
  }
  .hint {
    flex: 1;
    color: var(--txt-faint);
    font-size: 12px;
  }
  iframe {
    flex: 1;
    width: 100%;
    border: 0;
    background: #fff;
  }
</style>
