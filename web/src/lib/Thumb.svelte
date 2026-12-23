<script module>
  // global thumbnail loader: a few fetches at a time, and only for what is on screen or about
  // to be — hundreds of parallel thumb requests made the UI unresponsive, and every thumbnail
  // nobody looked at was still made by the server
  const MAX_CONCURRENT = 4;
  let active = 0;
  const queue = [];
  function pump() {
    while (active < MAX_CONCURRENT && queue.length) {
      const t = queue.shift();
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

  // One observer per scroll area tells each slot when it comes near the view (`near`, a screen
  // ahead); the browser does the measuring, so nothing here asks for a layout.
  const watched = new WeakMap(); // observed element -> callback(entry)
  const observers = new WeakMap(); // scroll area -> observer
  function observe(node, cb) {
    const root = node.closest(".content");
    const key = root || document;
    let io = observers.get(key);
    if (!io) {
      io = new IntersectionObserver((es) => es.forEach((e) => watched.get(e.target)?.(e)), { root, rootMargin: "100% 0px" });
      observers.set(key, io);
    }
    watched.set(node, cb);
    io.observe(node);
    return () => {
      io.unobserve(node);
      watched.delete(node);
    };
  }
</script>

<script>
  import { thumbFmt } from "./settings.svelte.js";
  import { thumbUrl } from "./api.js";
  import { phone } from "./phone.svelte.js";
  import FileIcon from "./FileIcon.svelte";
  import FolderIcon from "./FolderIcon.svelte";

  // entry: normalized file OR folder entry. small: list-view mini variant.
  // copyparty answers ?th=w with a 200 text-placeholder SVG ("folder", "unk", …)
  // when there is no real thumbnail, so we fetch and sniff the content-type:
  // svg means "no thumb" and we fall back to the plain icon.
  // whole: the picture uncropped (the preview); a document's page always is, its top showing
  let { entry, small = false, whole = false } = $props();
  let paper = $derived(entry.kind === "pdf" || entry.kind === "office");
  // a phone shows a video's whole frame: cut to a small square, an upright one was a strip
  let film = $derived(phone.on && entry.kind === "video");

  let src = $state(null);
  let failed = $state(false);

  // keep the current image while (re)fetching, and skip refetching the same
  // url entirely — listing refreshes recreate entry objects and a naive
  // effect would blank + refetch every thumbnail (visible blink)
  let loadedFor = null;
  let cur = null;
  let ctrl = null;
  let el = $state();
  let near = $state(false);

  // the slot itself has no box (display: contents): its card or row is what is watched
  $effect(() => {
    const box = el?.closest(".card, tr") || el?.parentElement;
    if (box) return observe(box, (e) => (near = e.isIntersecting));
  });

  $effect(() => {
    const vp = entry.vpath;
    const u = thumbUrl(entry.isDir ? vp + "/" : vp, thumbFmt(whole || paper || film));
    // the same name with other content (rotated, saved, uploaded again) is another picture
    const key = `${u} ${entry.ts} ${entry.sz}`;
    if (key === loadedFor || !near) return;
    ctrl?.abort();
    const c = (ctrl = new AbortController());
    enqueue({
      // scrolled past before its turn: asked again when it comes back
      cancelled: () => c.signal.aborted || !near,
      run: async () => {
        try {
          const r = await fetch(u, { signal: c.signal });
          const ct = r.headers.get("content-type") || "";
          // a busy or restarting server is asked again when the tile next comes into view
          if (r.status === 429 || r.status >= 500) throw new Error(`HTTP ${r.status}`);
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
          loadedFor = key;
        } catch {
          if (!c.signal.aborted) {
            failed = true;
            src = null;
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
      <!-- on its way: a faint icon, no words that go away again -->
      <span class="th-icon" class:waiting={!failed}><FileIcon kind={entry.kind} ext={failed ? entry.ext : ""} {small} /></span>
    {/if}
  {:else if entry.isDir}
    <span class="thumb-dir" class:mini={small}>
      <img class:mini={small} {src} alt={entry.name} onerror={() => (failed = true)} />
      <span class="dir-badge" title="folder"><FolderIcon /></span>
    </span>
  {:else}
    <img class:mini={small} class:paper class:film {src} alt={entry.name} onerror={() => (failed = true)} />
  {/if}
</span>
