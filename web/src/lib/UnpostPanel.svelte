<script>
  import { modal } from "./modal.js";
  import DlgTitle from "./DlgTitle.svelte";
  import { listUps, unpost, humanSize } from "./api.js";
  import Icon from "./Icon.svelte";

  // onlyMine: list of {vpath} this browser uploaded. anonymous unpost is
  // IP-scoped server-side, so we narrow it to what actually came from here
  let { onclose, flash, onchanged, base = "/", onlyMine = null } = $props();

  let ups = $state([]);
  let disabled = $state(false);
  let loading = $state(true);
  let err = $state("");
  let filter = $state("");
  let busy = $state(false);

  async function reload() {
    loading = true;
    err = "";
    try {
      const r = await listUps(filter.trim(), base);
      ups = onlyMine ? r.ups.filter((u) => onlyMine.some((m) => m.vpath === u.vpath)) : r.ups;
      disabled = r.disabled;
    } catch (e) {
      err = e.message || String(e);
    } finally {
      loading = false;
    }
  }
  reload();

  async function del(items) {
    if (busy) return;
    busy = true;
    try {
      await unpost(items.map((u) => u.vp), base);
      flash?.(`unposted ${items.length} file${items.length === 1 ? "" : "s"}`);
      onchanged?.();
      await reload();
    } catch (e) {
      flash?.(e.message || String(e), "error");
    } finally {
      busy = false;
    }
  }

  function onKey(e) {
    if (e.key === "Escape" && !e.target.closest("input")) {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }}>
  <div class="dlg up-panel" use:modal role="dialog" aria-modal="true" aria-label="recent uploads">
    <DlgTitle icon="undo" {onclose}>Recent uploads (unpost)</DlgTitle>
    <div class="dlg-msg">Delete things you recently uploaded, even in folders where you can't otherwise delete</div>

    <form class="up-filter" onsubmit={(e) => { e.preventDefault(); reload(); }}>
      <input type="search" placeholder="Filter by path…" bind:value={filter} />
      <button class="btn" type="submit">Filter</button>
      <span class="spacer"></span>
      {#if ups.length > 1}
        <button class="btn danger" type="button" disabled={busy} onclick={() => del(ups)}>
          <Icon name="trash" size={13} /> Unpost all ({ups.length})
        </button>
      {/if}
    </form>

    <div class="up-list">
      {#if loading}
        <div class="state muted">Loading…</div>
      {:else if err}
        <div class="fp-err">{err}</div>
      {:else if disabled}
        <div class="state muted">Unpost is disabled in the server config</div>
      {:else if !ups.length}
        <div class="state muted">No recent uploads</div>
      {:else}
        {#each ups as u (u.vp)}
          <div class="up-row">
            <span class="up-name" title={u.vpath}>{u.name}<span class="sr-path">{u.vpath}</span></span>
            <span class="up-meta">{humanSize(u.sz)}{u.dt ? " · " + u.dt : ""}</span>
            <button class="upq-btn" title="unpost (delete)" disabled={busy} onclick={() => del([u])}>
              <Icon name="trash" size={14} />
            </button>
          </div>
        {/each}
      {/if}
    </div>

    <div class="dlg-btns">
      <button class="btn ghost" onclick={onclose}>Close</button>
    </div>
  </div>
</div>
