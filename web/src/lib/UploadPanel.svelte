<script>
  import Icon from "./Icon.svelte";
  import { humanSize } from "./api.js";

  let { queue, onretry, onremove, onclear, onunpost = null } = $props();

  let collapsed = $state(false);

  let done = $derived(queue.filter((x) => x.status === "done").length);
  let errs = $derived(queue.filter((x) => x.status === "error").length);
  let active = $derived(queue.some((x) => x.status === "uploading" || x.status === "pending"));

  // 1s tick so speed/ETA count down while uploading
  let now = $state(Date.now());
  $effect(() => {
    if (!active) return;
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });

  let totBytes = $derived(queue.reduce((a, x) => a + (x.status === "error" ? 0 : x.sz || 0), 0)); // a failed one is not on its way
  let sentBytes = $derived(queue.reduce((a, x) =>
    a + (x.status === "done" ? x.sz || 0 : x.status === "uploading" && x.phase === "up" ? Math.min(x.sent || 0, x.sz || 0) : 0), 0));

  function speedOf(it) {
    const dt = (now - it.started) / 1000;
    return dt > 0.5 ? it.sent / dt : 0;
  }
  function fmtEta(s) {
    if (!isFinite(s) || s < 0) return "";
    s = Math.round(s);
    const m = Math.floor(s / 60);
    return m ? `${m}m ${String(s % 60).padStart(2, "0")}s` : `${s}s`;
  }
  // overall ETA from the combined speed of all uploading files
  let eta = $derived.by(() => {
    const v = queue
      .filter((x) => x.status === "uploading" && x.phase === "up")
      .reduce((a, x) => a + speedOf(x), 0);
    if (!v) return "";
    return fmtEta((totBytes - sentBytes) / v);
  });
</script>

<div class="upq" class:ok={!active && !errs} class:bad={!active && errs > 0}>
  <div class="upq-head">
    <Icon name="upload" size={14} />
    <span class="upq-title">
      {#if active}
        Uploading {done + 1 > queue.length ? queue.length : done + 1} of {queue.length}
        <span class="upq-sub">{humanSize(sentBytes)} / {humanSize(totBytes)}{eta ? `, ${eta} left` : ""}</span>
      {:else if errs}
        {errs} of {queue.length} failed
      {:else}
        Uploaded {done} file{done === 1 ? "" : "s"} ({humanSize(totBytes)})
      {/if}
    </span>
    {#if errs > 0 && !active}
      <button class="btn upq-retryall" title="retry every failed upload ({errs})" onclick={() => queue.filter((x) => x.status === "error").forEach((x) => onretry(x.id))}><Icon name="refresh" size={12} /> Retry {errs} failed</button>
    {/if}
    {#if onunpost && done > 0 && !active}
      <button class="btn upq-unpost" title="delete files you just uploaded (unpost)" onclick={onunpost}><Icon name="undo" size={12} /> Undo uploads</button>
    {/if}
    <button class="upq-btn" title={collapsed ? "expand" : "collapse"} onclick={() => (collapsed = !collapsed)}>
      <Icon name={collapsed ? "maximize" : "minimize"} size={13} />
    </button>
    <button class="upq-btn" title={active ? "cancel all uploads and clear the list" : "clear list"} onclick={onclear}>
      {#if active}<span class="upq-cancel">cancel all</span>{:else}<Icon name="x" size={13} />{/if}
    </button>
  </div>

  {#if active}
    <div class="upq-totbar"><div class="upq-totfill" style="width:{totBytes ? Math.round((sentBytes / totBytes) * 100) : 0}%"></div></div>
  {/if}

  {#if !collapsed}
    <div class="upq-list">
      {#each queue as it (it.id)}
        <div class="upq-item" class:err={it.status === "error"} class:ok={it.status === "done"} class:run={it.status === "uploading"}>
          <div class="upq-row">
            <span class="upq-name" title={it.rel || it.name}>{it.rel || it.name}</span>
            <span class="upq-size">{humanSize(it.sz)}</span>
            <span class="upq-state">
              {#if it.status === "uploading"}{it.phase === "hash" ? "hashing " : ""}{it.pct}%
                <button class="upq-btn" title="cancel upload" onclick={() => onremove(it.id)}><Icon name="x" size={13} /></button>
              {:else if it.status === "done" && it.phase === "dedup"}<span class="upq-dedup" title="the server already had an identical file; nothing was transferred">deduped</span> <Icon name="check" size={13} />
              {:else if it.status === "done" && it.fellBack}<span class="upq-fallback" title="the resumable chunked uploader (up2k) failed, so this file was sent in one plain request instead — not resumable, and it hides a real problem worth investigating: {it.fellBack}">fallback</span> <Icon name="check" size={13} />
              {:else if it.status === "done"}<Icon name="check" size={13} />
              {:else if it.status === "error"}
                <button class="upq-btn" title="retry" onclick={() => onretry(it.id)}><Icon name="refresh" size={13} /></button>
                <button class="upq-btn" title="remove" onclick={() => onremove(it.id)}><Icon name="x" size={13} /></button>
              {:else}
                <button class="upq-btn" title="remove from queue" onclick={() => onremove(it.id)}><Icon name="x" size={13} /></button>
              {/if}
            </span>
          </div>
          {#if it.status === "uploading"}
            <div class="upq-bar" class:hash={it.phase === "hash"}><div class="upq-fill" style="width:{it.pct}%"></div></div>
            <div class="upq-meta">
              {#if it.phase === "hash"}
                checksumming locally · {humanSize(it.sent)} / {humanSize(it.sz)}
                {#if speedOf(it)}· {humanSize(speedOf(it))}/s{/if}
              {:else}
                {humanSize(it.sent)} / {humanSize(it.upTotal ?? it.sz)}
                {#if speedOf(it)}· {humanSize(speedOf(it))}/s · {fmtEta(((it.upTotal ?? it.sz) - it.sent) / speedOf(it)) || "0s"} left{/if}
              {/if}
            </div>
          {:else if it.status === "error"}
            <div class="upq-err" title={it.error}>{it.error}</div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>
