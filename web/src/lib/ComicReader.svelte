<script>
  import { entryDate, settings } from "./settings.svelte.js";
  import { zls, zgetUrl, downloadUrl, fileUrl, humanSize } from "./api.js";
  import Icon from "./Icon.svelte";

  // entry: the .cbz file entry. onclose: dismiss.
  let { entry, onclose, flash } = $props();

  let pages = $state([]); // inner image paths, sorted
  let loading = $state(true);
  let error = $state("");
  let i = $state(0);
  // page / strip and fit-to-width are settings (remembered, and in the settings dialog)
  let mode = $derived(settings.comicMode); // single | strip
  let fitW = $derived(settings.comicFit === "width");
  let rootEl = $state();
  let stageEl = $state();
  let stripEl = $state();
  let isFs = $state(false);
  let showInfo = $state(false);
  let tagKeys = $derived(Object.keys(entry.tags || {}).filter((k) => !k.startsWith(".")));

  const IMG_RE = /\.(jpe?g|png|gif|webp|avif|bmp|jxl|heic)$/i;

  $effect(() => {
    load(entry);
  });

  async function load(e) {
    loading = true;
    error = "";
    pages = [];
    i = 0;
    try {
      const list = await zls(e.vpath);
      pages = list
        .map((x) => x.fn)
        .filter((fn) => IMG_RE.test(fn))
        .sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
      if (!pages.length) error = "no images found inside this archive";
    } catch (err) {
      error = err.message || String(err);
    } finally {
      loading = false;
    }
  }

  // warm the browser cache a few pages ahead so page turns are instant
  const preloaded = new Set();
  $effect(() => {
    if (mode !== "single" || !pages.length) return;
    for (let k = 1; k <= 3; k++) {
      const p = pages[i + k];
      if (!p || preloaded.has(p)) continue;
      preloaded.add(p);
      new Image().src = zgetUrl(entry.vpath, p);
    }
  });

  function prev() {
    i = Math.max(0, i - 1);
    stageEl?.scrollTo(0, 0);
  }
  function next() {
    i = Math.min(pages.length - 1, i + 1);
    stageEl?.scrollTo(0, 0);
  }

  // click left/right half of the page to flip
  let menuOpen = $state(false);

  // a sideways swipe turns the page (a tap on either half still does); a mostly vertical drag
  // is left alone, for scrolling a page fitted to the width
  let swipe = null;
  let swiped = false; // the click that follows a swipe is not a tap
  function swipeStart(e) {
    swipe = e.touches.length === 1 ? { x: e.touches[0].clientX, y: e.touches[0].clientY, t: Date.now() } : null;
  }
  function swipeEnd(e) {
    if (!swipe) return;
    const t = e.changedTouches[0];
    const dx = t.clientX - swipe.x, dy = t.clientY - swipe.y;
    swipe = null;
    if (Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy) * 1.5) {
      swiped = true;
      setTimeout(() => (swiped = false), 400);
      if (dx < 0) next();
      else prev();
    }
  }
  function stageClick(e) {
    if (swiped) return;
    if (e.target.closest("button,a")) return;
    const r = stageEl.getBoundingClientRect();
    if (e.clientX < r.left + r.width / 2) prev();
    else next();
  }

  async function toggleFs() {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await rootEl?.requestFullscreen?.();
  }
  $effect(() => {
    const onFs = () => (isFs = !!document.fullscreenElement);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  });

  async function copyLink() {
    // the archive itself: opening it in a browser downloads or shows it, as any file link
    const link = new URL(fileUrl(entry.vpath), location.href).href;
    try {
      await navigator.clipboard.writeText(link);
      flash?.("link copied");
    } catch {}
  }

  function close() {
    if (document.fullscreenElement) document.exitFullscreen();
    onclose();
  }

  function onKey(e) {
    if (e.target.closest("input,textarea,select")) return;
    if (e.key === "Escape") close();
    else if (e.key.toLowerCase() === "f") toggleFs();
    else if (mode === "single") {
      if (e.key === "ArrowLeft" || e.key === "PageUp") prev();
      else if (e.key === "ArrowRight" || e.key === "PageDown" || e.key === " ") (e.preventDefault(), next());
      else if (e.key === "Home") (i = 0);
      else if (e.key === "End") (i = pages.length - 1);
    } else {
      const el = stripEl;
      if (!el) return;
      if (e.key === "ArrowDown" || e.key === "ArrowRight") (e.preventDefault(), el.scrollBy({ top: el.clientHeight * 0.3, behavior: "smooth" }));
      else if (e.key === "ArrowUp" || e.key === "ArrowLeft") (e.preventDefault(), el.scrollBy({ top: -el.clientHeight * 0.3, behavior: "smooth" }));
      else if (e.key === " ") (e.preventDefault(), el.scrollBy({ top: el.clientHeight * 0.85 * (e.shiftKey ? -1 : 1), behavior: "smooth" }));
      else if (e.key === "Home") el.scrollTo({ top: 0 });
      else if (e.key === "End") el.scrollTo({ top: el.scrollHeight });
    }
  }

  function setPage(v) {
    const n = Math.round(+v);
    if (n >= 1 && n <= pages.length) i = n - 1;
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="comic" bind:this={rootEl} role="presentation">
  <div class="lb-main">
  <!-- on a phone the secondary buttons (lb-2) hide behind ⋮, as in the photo viewer: they
       wrapped the header onto two rows -->
  <div class="lb-top" class:menu-open={menuOpen}>
    <span class="lb-title" title={entry.name}>{entry.name}</span>
    {#if pages.length}
      <span class="lb-meta comic-pageno">
        <input
          class="comic-pagein"
          type="number"
          min="1"
          max={pages.length}
          value={i + 1}
          aria-label="page number"
          onchange={(e) => setPage(e.currentTarget.value)} />
        / {pages.length}
      </span>
    {/if}
    <span class="lb-spacer"></span>

    <button class="lb-btn lb-2 lb-txtbtn" class:on={mode === "single"} title="one page at a time (← →)" onclick={() => (settings.comicMode = "single")}>Page</button>
    <button class="lb-btn lb-2 lb-txtbtn" class:on={mode === "strip"} title="continuous vertical scroll" onclick={() => (settings.comicMode = "strip")}>Strip</button>
    {#if mode === "single"}
      <button class="lb-btn" class:on={fitW} title={fitW ? "fit page to screen" : "fit page to width (scroll down to read)"} onclick={() => (settings.comicFit = fitW ? "contain" : "width")}>
        <Icon name={fitW ? "minimize" : "zoom-in"} />
      </button>
    {/if}
    <span class="lb-sep lb-2"></span>

    <button class="lb-btn lb-2" class:on={showInfo} title="properties" onclick={() => (showInfo = !showInfo)}><Icon name="info" /></button>
    <button class="lb-btn lb-2" title="copy link" onclick={copyLink}><Icon name="link" /></button>
    <a class="lb-btn lb-2" href={fileUrl(entry.vpath)} target="_blank" rel="noopener" title="open in new tab"><Icon name="external" /></a>
    <a class="lb-btn lb-2" href={downloadUrl(entry.vpath)} title="download"><Icon name="download" /></a>
    <button class="lb-btn lb-2" title="fullscreen (f)" onclick={toggleFs}><Icon name={isFs ? "minimize" : "maximize"} /></button>
    <button class="lb-btn lb-more" title="more" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)}>⋮</button>
    <button class="lb-btn" onclick={close} title="close (Esc)"><Icon name="x" /></button>
  </div>

  {#if loading}
    <div class="comic-state lb-loading"><span class="spin"></span> opening comic…</div>
  {:else if error}
    <div class="comic-state error">
      <div><Icon name="warn" size={14} /> {error}</div>
      <a class="btn" href={downloadUrl(entry.vpath)}><Icon name="download" size={14} /> download the archive</a>
    </div>
  {:else if mode === "single"}
    <button class="lb-nav prev" onclick={prev} disabled={i === 0} aria-label="previous">‹</button>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="comic-stage" class:fitw={fitW} bind:this={stageEl} onclick={stageClick}
      ontouchstart={swipeStart} ontouchend={swipeEnd} ontouchcancel={() => (swipe = null)}>
      {#key pages[i]}
        <img class="comic-page" class:fitw={fitW} src={zgetUrl(entry.vpath, pages[i])} alt={`page ${i + 1}`} />
      {/key}
    </div>
    <button class="lb-nav next" onclick={next} disabled={i === pages.length - 1} aria-label="next">›</button>
  {:else}
    <div class="comic-strip" bind:this={stripEl}>
      {#each pages as p, idx (p)}
        <img class="comic-page" loading="lazy" src={zgetUrl(entry.vpath, p)} alt={`page ${idx + 1}`} />
      {/each}
    </div>
  {/if}
  </div>

  {#if showInfo}
    <aside class="lb-props">
      <div class="lb-props-head">
        <span class="lb-props-title"><Icon name="info" size={14} /> properties</span>
        <button class="lb-props-x" title="close panel" onclick={() => (showInfo = false)}><Icon name="x" size={14} /></button>
      </div>
      <div class="lb-props-body">
        <table class="props-tbl">
          <tbody>
            <tr><th>Name</th><td>{entry.name}</td></tr>
            <tr><th>Type</th><td>comic archive{entry.ext ? ` (.${entry.ext})` : ""}</td></tr>
            <tr><th>Path</th><td>{entry.vpath}</td></tr>
            <tr><th>Size</th><td>{humanSize(entry.sz)} ({entry.sz.toLocaleString()} bytes)</td></tr>
            {#if entryDate(entry)}
              <tr><th>Modified</th><td>{entryDate(entry)}</td></tr>
            {/if}
            {#if pages.length}
              <tr><th>Pages</th><td>{pages.length}</td></tr>
            {/if}
            {#each tagKeys as k (k)}
              <tr><th>{k}</th><td>{entry.tags[k]}</td></tr>
            {/each}
          </tbody>
        </table>
      </div>
    </aside>
  {/if}
</div>
