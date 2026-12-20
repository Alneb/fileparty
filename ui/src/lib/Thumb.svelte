<script module>
  // global thumbnail loader: a few fetches at a time, viewport first —
  // hundreds of parallel thumb requests made the UI unresponsive
  const MAX_CONCURRENT = 4;
  let active = 0;
  const queue = [];
  function pump() {
    while (active < MAX_CONCURRENT && queue.length) {
      let i = queue.findIndex((t) => t.visible());
      if (i < 0) i = 0;
      const t = queue.splice(i, 1)[0];
      if (t.cancelled()) continue;
      active++;
      t.run().finally(() => {
        active--;
        pump();
      });
    }
  }
  function enqueue(t) {
    queue.push(t);
    pump();
  }
</script>

<script>
  import { thumbFmt } from "./settings.svelte.js";
  import { thumbUrl } from "./api.js";
  import FileIcon from "./FileIcon.svelte";
  import FolderIcon from "./FolderIcon.svelte";
  import Icon from "./Icon.svelte";

  // entry: normalized file OR folder entry. small: list-view mini variant.
  // copyparty answers ?th=w with a 200 text-placeholder SVG ("folder", "unk", …)
  // when there is no real thumbnail, so we fetch and sniff the content-type:
  // svg means "no thumb" and we fall back to the plain icon.
  let { entry, small = false } = $props();

  let src = $state(null);
  let failed = $state(false);

  // keep the current image while (re)fetching, and skip refetching the same
  // url entirely — listing refreshes recreate entry objects and a naive
  // effect would blank + refetch every thumbnail (visible blink)
  let loadedFor = null;
  let cur = null;
  let ctrl = null;
  let el = $state();

  $effect(() => {
    const vp = entry.vpath;
    const u = thumbUrl(entry.isDir ? vp + "/" : vp, thumbFmt());
    if (u === loadedFor) return;
    ctrl?.abort();
    const c = (ctrl = new AbortController());
    enqueue({
      cancelled: () => c.signal.aborted,
      visible: () => {
        const r = el?.firstElementChild?.getBoundingClientRect();
        return !!r && r.bottom > -200 && r.top < innerHeight + 200;
      },
      run: async () => {
        try {
          const r = await fetch(u, { signal: c.signal });
          const ct = r.headers.get("content-type") || "";
          if (!r.ok || !ct.startsWith("image/") || ct.includes("svg")) {
            failed = true;
            src = null;
          } else {
            const nu = URL.createObjectURL(await r.blob());
            if (cur) URL.revokeObjectURL(cur);
            cur = nu;
            src = nu;
            failed = false;
          }
          loadedFor = u;
        } catch {
          if (!c.signal.aborted) {
            failed = true;
            src = null;
            loadedFor = u;
          }
        }
      },
    });
  });

  $effect(() => () => {
    ctrl?.abort();
    if (cur) URL.revokeObjectURL(cur);
  });
</script>

<span class="th-slot" bind:this={el}>
  {#if failed || !src}
    {#if entry.isDir}
      <span class={small ? "ic folder" : "folder"}><FolderIcon /></span>
    {:else}
      <FileIcon kind={entry.kind} ext={entry.ext} {small} />
    {/if}
  {:else if entry.isDir}
    <span class="thumb-dir" class:mini={small}>
      <img class:mini={small} {src} alt={entry.name} onerror={() => (failed = true)} />
      <span class="dir-badge" title="folder"><Icon name="folder" size={small ? 10 : 16} /></span>
    </span>
  {:else}
    <img class:mini={small} {src} alt={entry.name} onerror={() => (failed = true)} />
  {/if}
</span>
