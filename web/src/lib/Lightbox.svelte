<script>
  import { entryDate, audioConv, settings } from "./settings.svelte.js";
  import { fileUrl, downloadUrl, thumbUrl, isRealPicture, humanSize, isEditable, parentVpath } from "./api.js";
  import { renderMarkdown } from "./md.js";
  import { audioSources } from "./acode.js";
  import { pausePlayer } from "./player.svelte.js";
  import Icon from "./Icon.svelte";
  import PdfViewer from "./PdfViewer.svelte";

  let { files, index = $bindable(), onclose, onedit, onrename, onmoveto, ondelete, onshare, flash } = $props();

  let current = $derived(files[index]);

  // Audio, and a video played as audio only (upstream's "gt_vau": on a phone, the sound of a
  // long video for a fraction of the bytes). Sources are tried in order, the next one after
  // a playback error: an audio file → the original if this browser says it can play the type,
  // then the server's transcode (acode.js); a video as audio → the transcode first (the audio
  // track only), then the original in an <audio> element. Past the last: failed.
  // remembered as the `videoAsAudio` setting (also in the settings dialog)
  function toggleVideoAsAudio() {
    settings.videoAsAudio = !settings.videoAsAudio;
  }
  let asAudio = $derived(current?.kind === "audio" || (current?.kind === "video" && settings.videoAsAudio));
  let audioOrder = $derived(asAudio ? audioSources(current, fileUrl, audioConv()) : []);
  let audioTry = $state({ key: "", step: 0 });
  let audioStep = $derived(audioTry.key === current?.vpath ? audioTry.step : 0);
  let audioSrc = $derived(audioOrder[audioStep] || "");
  let audioFail = $derived(asAudio && audioStep >= audioOrder.length);
  function onAudioError() {
    audioTry = { key: current.vpath, step: audioStep + 1 };
  }
  // A video's state, so the stage is never a silent gray box: "loading" until the first frame
  // (a big file over a slow link takes seconds), "ok", or "failed" with the browser's reason
  // (most often a codec it lacks: HEVC, AC-3/DTS audio, …) and what can still be done.
  let video = $state({ key: "", state: "loading", why: "" });
  let videoState = $derived(video.key === current?.vpath ? video.state : "loading");
  function videoIs(state, why = "") {
    video = { key: current.vpath, state, why };
  }
  function onVideoError(e) {
    const err = e.currentTarget.error;
    // MEDIA_ERR_SRC_NOT_SUPPORTED (4) / DECODE (3): the format; NETWORK (2): the connection
    const why =
      err?.code === 2 ? "the connection broke while loading it" :
      err?.code === 3 || err?.code === 4 ? "this browser cannot decode it (often HEVC/H.265 video or AC-3/DTS sound)" :
      "the browser could not play it";
    videoIs("failed", why);
  }
  // Any of these means a frame is there: browsers differ in which they fire (and when the file
  // came from the cache, loadeddata may be long gone before anyone listened — see videoReady).
  const videoOk = () => videoState !== "failed" && videoIs("ok");
  // mid-play stall (seeking into an unloaded part, a slow link): the spinner again, over the video
  const videoWaits = () => videoState === "ok" && videoIs("buffering");
  // action: a video that already has its first frame when mounted or when its src changes
  function videoReady(node, _src) {
    const check = () => node.readyState >= 2 && videoOk();
    check();
    return { update: check };
  }

  // The picture on the audio card: a song's embedded cover, or a frame of a video played as
  // audio. Probed first (isRealPicture) so a placeholder never shows as "art"; meanwhile and
  // without one, the card shows a big icon.
  let coverSrc = $derived(asAudio && current ? thumbUrl(current.vpath, current.kind === "video" ? "wf3" : "w") : "");
  let cover = $state({ src: "", ok: false });
  let coverOk = $derived(cover.src === coverSrc && cover.ok);
  $effect(() => {
    const src = coverSrc;
    if (!src) return;
    isRealPicture(src).then((ok) => {
      if (src === coverSrc) cover = { src, ok };
    });
  });
  let folderName = $derived(current ? parentVpath(current.vpath).split("/").filter(Boolean).pop() || "/" : "");

  // A photo's state, for the same reason: "loading" (a spinner, shown only after a moment so
  // a fast load does not flash it) until it has loaded, "ok"; when the browser cannot decode it
  // (HEIC, JPEG XL, …) "converted": the server's large preview (`?th=wf3`, fit, 3×) instead;
  // when that fails too, "failed" with "open in a new tab" / "download". Before session 006 a
  // slow photo was an empty dark stage, and an undecodable one a broken-image icon.
  let img = $state({ key: "", state: "loading" });
  let imgState = $derived(img.key === current?.vpath ? img.state : "loading");
  function imgIs(state) {
    img = { key: current.vpath, state };
  }
  // Swiping through photos: once the current one has loaded, the next and the previous load in
  // the background (never competing with the one on screen), so the next swipe shows at once
  // instead of a spinner. The last few Image objects are kept (an Image that is dropped may
  // lose its request, and a live one is what the browser reuses), and a photo is preloaded once:
  // the effect re-runs whenever the listing refreshes, and with the server's `no-cache` each new
  // Image of the same photo would cost another request.
  const PRELOAD_KEEP = 6;
  const preloaded = new Map(); // url → Image, oldest first
  $effect(() => {
    if (imgState !== "ok" || files.length < 2) return;
    for (const f of [files[(index + 1) % files.length], files[(index - 1 + files.length) % files.length]]) {
      if (!f || f.kind !== "image" || f.vpath === current?.vpath) continue;
      const u = fileUrl(f.vpath);
      if (preloaded.has(u)) continue;
      const im = new Image();
      im.decoding = "async";
      im.src = u;
      preloaded.set(u, im);
      if (preloaded.size > PRELOAD_KEEP) preloaded.delete(preloaded.keys().next().value);
    }
  });

  async function onImgError() {
    const key = current.vpath;
    if (imgState === "converted") return imgIs("failed");
    // does the server have a real preview? upstream answers a format it cannot convert with a
    // 200 SVG placeholder icon (fileparty with a 404): only a raster image counts. The probe
    // fills the browser cache, so the <img> then loads it without a second download.
    const ok = await isRealPicture(thumbUrl(key, "wf3"));
    if (current?.vpath === key) imgIs(ok ? "converted" : "failed");
  }

  let showInfo = $state(false);
  let tagKeys = $derived(Object.keys(current?.tags || {}).filter((k) => !k.startsWith(".")));
  let textContent = $state("");
  let textLoading = $state(false);

  // image transform
  let zoom = $state(1);
  let rot = $state(0);
  let pan = $state({ x: 0, y: 0 });
  let panning = null; // { sx, sy, ox, oy }

  // slideshow
  let playing = $state(false);
  let playTimer;

  let boxEl = $state();
  let isFs = $state(false);

  let mdMode = $state(true);
  let isMd = $derived(current?.ext === "md");

  // pause + clear the src of a media / iframe element when it leaves the DOM
  // so the browser actually stops downloading. without this, switching files
  // or closing the lightbox leaves the previous fetch streaming until the
  // socket finally idles out (especially noticeable for big videos).
  function killOnDestroy(node) {
    return {
      destroy() {
        try { node.pause?.(); } catch {}
        try {
          node.removeAttribute("src");
          // <video>/<audio> only release the connection after load() is
          // called on the now-empty src; <iframe> just needs the attribute
          // gone (and a src=about:blank to be extra sure)
          if (node.tagName === "IFRAME") node.src = "about:blank";
          else node.load?.();
        } catch {}
      },
    };
  }

  // on phones the toolbar has way too many buttons; collapse secondary ones
  // (rotate, slideshow, properties, share, rename, move, delete, ...) into a
  // dropdown behind a kebab button. desktop layout is unchanged.
  let menuOpen = $state(false);

  // grep-style filter for the text viewer; mirrors Editor.svelte
  let filter = $state("");
  let filterRe = $state(false);
  let filterIv = $state(false);
  let filterCi = $state(true);
  let filterEl = $state();
  let filterCompiled = $derived.by(() => {
    if (!filter) return { re: null, err: "" };
    try {
      if (filterRe) return { re: new RegExp(filter, filterCi ? "i" : ""), err: "" };
      const esc = filter.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      return { re: new RegExp(esc, filterCi ? "i" : ""), err: "" };
    } catch (e) {
      return { re: null, err: e.message };
    }
  });
  let filterRegex = $derived(filterCompiled.re);
  let filterErr = $derived(filterCompiled.err);
  let shownText = $derived.by(() => {
    if (!filterRegex) return textContent;
    const out = [];
    for (const ln of textContent.split("\n")) {
      const hit = filterRegex.test(ln);
      if (hit !== filterIv) out.push(ln);
    }
    return out.join("\n");
  });
  let filterHits = $derived.by(() => {
    if (!filterRegex || !textContent) return 0;
    let n = 0;
    for (const ln of textContent.split("\n")) {
      const hit = filterRegex.test(ln);
      if (hit !== filterIv) n++;
    }
    return n;
  });
  let totalLines = $derived(textContent ? textContent.split("\n").length : 0);

  function resetView() {
    zoom = 1;
    rot = 0;
    pan = { x: 0, y: 0 };
  }

  function prev() {
    index = (index - 1 + files.length) % files.length;
    resetView();
  }
  function next() {
    index = (index + 1) % files.length;
    resetView();
  }

  function setZoom(z, cx = 0, cy = 0) {
    const nz = Math.min(8, Math.max(0.2, z));
    // keep the point under the cursor roughly stable
    const f = nz / zoom;
    pan = { x: cx - (cx - pan.x) * f, y: cy - (cy - pan.y) * f };
    zoom = nz;
  }

  function onWheel(e) {
    if (current.kind !== "image") return;
    e.preventDefault();
    const r = e.currentTarget.getBoundingClientRect();
    const cx = e.clientX - r.left - r.width / 2;
    const cy = e.clientY - r.top - r.height / 2;
    setZoom(zoom * (e.deltaY < 0 ? 1.2 : 1 / 1.2), cx, cy);
  }

  function panStart(e) {
    if (current.kind !== "image" || zoom <= 1) return;
    panning = { sx: e.clientX, sy: e.clientY, ox: pan.x, oy: pan.y };
    e.preventDefault();
  }
  function panMove(e) {
    if (!panning) return;
    pan = { x: panning.ox + e.clientX - panning.sx, y: panning.oy + e.clientY - panning.sy };
  }
  function panEnd() {
    panning = null;
  }

  // touch gestures: horizontal swipe = prev/next; vertical swipe down on
  // unzoomed image / any other media = close. images that are zoomed in fall
  // through to pan instead so the gesture doesn't fight image inspection.
  // dragX/dragY animate the stage content under the finger; on release we
  // either animate out (navigate / dismiss) or snap back.
  let touch = null; // { sx, sy, t, multi, axis }
  let dragX = $state(0);
  let dragY = $state(0);
  let snapping = $state(false); // applies a transition during the release animation
  // a photo on a touch screen: two fingers zoom (about the point between them, which also
  // moves the photo along), one finger pans a zoomed photo. The photo has `touch-action: none`
  // (app.css .lb-media), so the browser leaves these gestures to us instead of zooming the whole
  // page; before, a zoomed photo (double tap) could not be moved at all on a phone, since
  // panning only listened to the mouse.
  let pinch = null; // { d0, z0, m0, p0 }
  let touchPan = null; // { sx, sy, ox, oy }
  /// Two touches' distance and midpoint (relative to the stage's centre, like `pan`).
  function twoFingers(e) {
    const [a, b] = e.touches;
    const r = e.currentTarget.getBoundingClientRect();
    return {
      d: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) || 1,
      m: { x: (a.clientX + b.clientX) / 2 - r.left - r.width / 2, y: (a.clientY + b.clientY) / 2 - r.top - r.height / 2 },
    };
  }
  function onTouchStart(e) {
    if (snapping) return;
    if (e.touches.length > 1) {
      touch = { multi: true };
      touchPan = null;
      if (current.kind === "image") {
        const f = twoFingers(e);
        pinch = { d0: f.d, z0: zoom, m0: f.m, p0: { ...pan } };
      }
      return;
    }
    if (current.kind === "image" && zoom > 1) {
      touch = null;
      const t = e.touches[0];
      touchPan = { sx: t.clientX, sy: t.clientY, ox: pan.x, oy: pan.y };
      return;
    }
    const t = e.touches[0];
    // a video's own controls (the seek bar) sit along its bottom: a drag there seeks, it does
    // not change the file
    const v = e.target.closest?.("video");
    if (v && t.clientY > v.getBoundingClientRect().bottom - 64) {
      touch = null;
      return;
    }
    // inside scrollable content (the PDF viewer, a long text) the finger scrolls that content:
    // remember it, so the gesture only becomes "close" or "next" when there is nothing to scroll
    // (session 006: scrolling a PDF back up closed the lightbox, panning a zoomed PDF changed file)
    const sc = scroller(e.target);
    touch = {
      sx: t.clientX, sy: t.clientY, t: Date.now(), multi: false, axis: null,
      sc, top: sc ? sc.scrollTop : 0,
    };
    dragX = 0;
    dragY = 0;
  }
  /// The nearest element between `node` and the lightbox that can scroll, or null.
  function scroller(node) {
    for (let n = node; n && n !== boxEl && n.nodeType === 1; n = n.parentElement) {
      const st = getComputedStyle(n);
      const canY = /(auto|scroll)/.test(st.overflowY) && n.scrollHeight > n.clientHeight + 1;
      const canX = /(auto|scroll)/.test(st.overflowX) && n.scrollWidth > n.clientWidth + 1;
      if (canY || canX) return n;
    }
    return null;
  }
  function onTouchMove(e) {
    if (pinch && e.touches.length > 1) {
      const f = twoFingers(e);
      const z = Math.min(8, Math.max(0.5, (pinch.z0 * f.d) / pinch.d0));
      const k = z / pinch.z0;
      // the photo point under the fingers' first midpoint stays under their current midpoint
      pan = { x: f.m.x - (pinch.m0.x - pinch.p0.x) * k, y: f.m.y - (pinch.m0.y - pinch.p0.y) * k };
      zoom = z;
      return;
    }
    if (touchPan) {
      const t = e.touches[0];
      pan = { x: touchPan.ox + t.clientX - touchPan.sx, y: touchPan.oy + t.clientY - touchPan.sy };
      return;
    }
    if (!touch || touch.multi) return;
    const t = e.touches[0];
    const dx = t.clientX - touch.sx;
    const dy = t.clientY - touch.sy;
    const adx = Math.abs(dx);
    const ady = Math.abs(dy);
    if (!touch.axis) {
      // lock to whichever axis the user's drift is dominant on, after a
      // small dead zone, so the gesture doesn't flicker between modes
      if (adx > 8 && adx > ady) touch.axis = "x";
      else if (ady > 8 && ady > adx) touch.axis = "y";
      const sc = touch.sc;
      // content that can still scroll that way keeps the gesture: down only from its very top,
      // sideways only when it is not wider than its box
      if (sc && ((touch.axis === "y" && touch.top > 0) || (touch.axis === "x" && sc.scrollWidth > sc.clientWidth + 1))) {
        touch = null;
        return;
      }
    }
    if (touch.axis === "x") {
      e.preventDefault();
      dragX = dx;
      dragY = 0;
    } else if (touch.axis === "y") {
      // dismiss only downward; ignore upward drag (keeps the player gestures
      // for video controls feeling natural)
      dragY = Math.max(0, dy);
      dragX = 0;
    }
  }
  function onTouchEnd(e) {
    if (pinch) {
      // the last finger up ends it; zoomed out below the fit, it springs back to the fit
      if (e.touches.length === 0) {
        pinch = null;
        if (zoom <= 1) resetView();
      }
      touch = null;
      return;
    }
    if (touchPan) {
      touchPan = null;
      return;
    }
    if (!touch || touch.multi) {
      touch = null;
      return;
    }
    const ct = e.changedTouches[0];
    const dx = ct.clientX - touch.sx;
    const dy = ct.clientY - touch.sy;
    const adx = Math.abs(dx);
    const ady = Math.abs(dy);
    const dt = Date.now() - touch.t;
    const axis = touch.axis;
    touch = null;
    const w = window.innerWidth || 600;
    const h = window.innerHeight || 800;
    // dismiss
    if (axis === "y" && dy > 0 && (ady > 120 || (ady > 50 && dt < 300))) {
      snapping = true;
      dragY = h;
      setTimeout(() => {
        close();
        snapping = false;
        dragX = 0;
        dragY = 0;
      }, 220);
      return;
    }
    // navigate: animate the current item off-screen, then swap to the new
    // one already at rest (no fly-in from the opposite side; that always
    // looked off-beat because the new media also has to load)
    if (axis === "x" && files.length > 1 && (adx > w * 0.3 || (adx > 50 && dt < 350))) {
      snapping = true;
      dragX = dx < 0 ? -w : w;
      setTimeout(() => {
        snapping = false;
        dragX = 0;
        dragY = 0;
        if (dx < 0) next();
        else prev();
      }, 220);
      return;
    }
    // snap back
    snapping = true;
    dragX = 0;
    dragY = 0;
    setTimeout(() => (snapping = false), 220);
  }

  // visual transform applied to the staged media during a gesture; opacity
  // dips as the user pulls the media down toward a dismiss
  let stageStyle = $derived.by(() => {
    if (!dragX && !dragY) return snapping ? "transition: transform .22s ease-out, opacity .22s ease-out;" : "";
    const op = dragY > 0 ? Math.max(0.3, 1 - dragY / 600) : 1;
    const tr = `translate(${dragX}px, ${dragY}px)`;
    return `transform: ${tr}; opacity: ${op};${snapping ? " transition: transform .22s ease-out, opacity .22s ease-out;" : ""}`;
  });

  function togglePlay() {
    playing = !playing;
  }
  $effect(() => {
    clearInterval(playTimer);
    if (playing) playTimer = setInterval(next, 4000);
    return () => clearInterval(playTimer);
  });

  async function toggleFs() {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await boxEl?.requestFullscreen?.();
  }
  $effect(() => {
    const onFs = () => (isFs = !!document.fullscreenElement);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  });

  async function copyLink() {
    // lightbox is always a file: copy the direct copyparty file URL, not
    // the SPA hash route. for folders we'd want #/path so the UI opens it,
    // but the lightbox never previews folders.
    const link = new URL(fileUrl(current.vpath), location.href).href;
    try {
      await navigator.clipboard.writeText(link);
      flash?.("link copied");
    } catch {}
  }

  function close() {
    if (document.fullscreenElement) document.exitFullscreen();
    onclose();
  }

  // A click on the dark backdrop closes, except the tail of the click that opened the viewer:
  // a double-click on a file (a desktop habit; one click opens) used to open the viewer and
  // close it again at once. `detail` counts the clicks of a multi-click; the time guard covers
  // a slow second click.
  const openedAt = performance.now();
  function backdropClick(e) {
    if (e.detail > 1 || performance.now() - openedAt < 400) return;
    close();
  }

  // auto-advance through the playlist when a track/clip finishes
  function onMediaEnd() {
    if (files.length > 1) next();
  }

  function onKey(e) {
    if (e.target.closest("input,textarea")) return;
    // a dialog (share / move / delete / rename) is open above the preview
    if (document.querySelector(".dlg-wrap")) return;
    // let the native player keep its own keys (space, arrows, f, ...)
    if (e.target.closest("video,audio")) {
      if (e.key === "Escape") close();
      return;
    }
    if (e.key === "Escape") close();
    else if (e.key === "/" && current?.kind === "text") {
      e.preventDefault();
      filterEl?.focus();
    }
    else if (e.key === "ArrowLeft") prev();
    else if (e.key === "ArrowRight" || e.key === " ") {
      e.preventDefault();
      next();
    } else if (e.key === "+" || e.key === "=") setZoom(zoom * 1.2);
    else if (e.key === "-") setZoom(zoom / 1.2);
    else if (e.key === "0") resetView();
    else if (e.key.toLowerCase() === "f") toggleFs();
    else if (e.key.toLowerCase() === "r") rot = (rot + 90) % 360;
  }

  // lazily fetch text bodies for the text viewer; abort when the viewer
  // closes or moves to another file so the download doesn't linger
  $effect(() => {
    const c = current;
    textContent = "";
    if (!c || c.kind !== "text") return;
    const ac = new AbortController();
    textLoading = true;
    (async () => {
      const r = await fetch(fileUrl(c.vpath), { credentials: "include", signal: ac.signal });
      const reader = r.body.getReader();
      const dec = new TextDecoder();
      let t = "";
      while (t.length < 500_000) {
        const { done, value } = await reader.read();
        if (done) break;
        t += dec.decode(value, { stream: true });
      }
      try {
        await reader.cancel();
      } catch {}
      textContent = t.slice(0, 500_000);
    })()
      .catch((e) => {
        if (e.name !== "AbortError") textContent = "failed to load: " + e;
      })
      .finally(() => (textLoading = false));
    return () => ac.abort();
  });
</script>

<svelte:window onkeydown={onKey} onmousemove={panMove} onmouseup={panEnd} />

<!-- How a video plays: picture or sound only. One switch, in the same place under the video and
     on the audio card, so it reads as a mode of the same file rather than a stray button. -->
{#snippet playAs()}
  <div class="lb-playas" role="group" aria-label="play as">
    <button class:on={!settings.videoAsAudio} aria-pressed={!settings.videoAsAudio}
      onclick={() => settings.videoAsAudio && toggleVideoAsAudio()}><Icon name="video" size={14} /> video</button>
    <button class:on={settings.videoAsAudio} aria-pressed={settings.videoAsAudio}
      title="play only the sound (less data; remembered)"
      onclick={() => !settings.videoAsAudio && toggleVideoAsAudio()}><Icon name="music" size={14} /> audio only</button>
  </div>
{/snippet}

<div class="lightbox" bind:this={boxEl} onclick={backdropClick} role="presentation">
  <div class="lb-main">
  <div class="lb-top" class:menu-open={menuOpen} onclick={(e) => e.stopPropagation()} role="presentation">
    <span class="lb-title" title={current.name}>{current.name}</span>
    <span class="lb-meta">{humanSize(current.sz)}{entryDate(current) ? " · " + entryDate(current) : ""}</span>
    <span class="lb-spacer"></span>

    {#if current.kind === "image"}
      <button class="lb-btn" title="zoom out (-)" onclick={() => setZoom(zoom / 1.2)}><Icon name="zoom-out" /></button>
      <span class="lb-zoom" title="reset (0)" role="presentation" onclick={resetView}>{Math.round(zoom * 100)}%</span>
      <button class="lb-btn" title="zoom in (+)" onclick={() => setZoom(zoom * 1.2)}><Icon name="zoom-in" /></button>
      <button class="lb-btn lb-2" title="rotate (r)" onclick={() => (rot = (rot + 90) % 360)}><Icon name="rotate" /></button>
      {#if files.length > 1}
        <button class="lb-btn lb-2" class:on={playing} title="slideshow" onclick={togglePlay}><Icon name={playing ? "pause" : "play"} /></button>
      {/if}
      <span class="lb-sep lb-2"></span>
    {/if}

    {#if current.kind === "text"}
      <span class="ed-filter lb-filter" title={filterErr || "filter lines; .* = regex, ! = invert, Aa = match case (press /)"}>
        <Icon name="search" size={13} />
        <input
          bind:this={filterEl}
          bind:value={filter}
          type="text"
          spellcheck="false"
          placeholder="filter"
          class:bad={!!filterErr} />
        {#if filter}
          <span class="ed-filter-hits">{filterHits}/{totalLines}</span>
          <button class="btn ghost ed-filter-x" title="clear" onclick={() => (filter = "")}>×</button>
        {/if}
        <button class="btn ghost" class:primary={filterRe} title="regex" onclick={() => (filterRe = !filterRe)}>.*</button>
        <button class="btn ghost" class:primary={filterIv} title="invert" onclick={() => (filterIv = !filterIv)}>!</button>
        <button class="btn ghost" class:primary={!filterCi} title="match case" onclick={() => (filterCi = !filterCi)}>Aa</button>
      </span>
      {#if isMd}
        <button class="lb-btn lb-txtbtn" title="toggle rendered markdown" onclick={() => (mdMode = !mdMode)}>
          {mdMode ? "raw" : "rendered"}
        </button>
      {/if}
    {/if}
    {#if onedit && isEditable(current)}
      <button class="lb-btn lb-2 lb-txtbtn" title="edit this file" onclick={() => onedit(current)}><Icon name="edit" size={14} /> edit</button>
    {/if}

    {#if onrename}
      <button class="lb-btn lb-2" title="rename" onclick={() => onrename(current)}><Icon name="pencil" /></button>
    {/if}
    {#if onmoveto}
      <button class="lb-btn lb-2" title="move to…" onclick={() => onmoveto(current)}><Icon name="folder-input" /></button>
    {/if}
    {#if onshare}
      <button class="lb-btn lb-2" title="share…" onclick={() => onshare(current)}><Icon name="share" /></button>
    {/if}
    {#if ondelete}
      <button class="lb-btn lb-2 danger" title="delete" onclick={() => ondelete(current)}><Icon name="trash" /></button>
    {/if}
    <span class="lb-sep lb-2"></span>

    <button class="lb-btn lb-2" class:on={showInfo} title="properties" onclick={() => (showInfo = !showInfo)}><Icon name="info" /></button>
    <button class="lb-btn lb-2" title="copy link" onclick={copyLink}><Icon name="link" /></button>
    <a class="lb-btn lb-2" href={fileUrl(current.vpath)} target="_blank" rel="noopener" title="open in new tab"><Icon name="external" /></a>
    <a class="lb-btn" href={downloadUrl(current.vpath)} title="download"><Icon name="download" /></a>
    <button class="lb-btn lb-2" title="fullscreen (f)" onclick={toggleFs}><Icon name={isFs ? "minimize" : "maximize"} /></button>
    <button class="lb-btn lb-more" title="more" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)}>⋮</button>
    <button class="lb-btn" onclick={close} title="close (Esc)"><Icon name="x" /></button>
  </div>

  {#if files.length > 1}
    <button class="lb-nav prev" onclick={(e) => (e.stopPropagation(), prev())} aria-label="previous">‹</button>
    <button class="lb-nav next" onclick={(e) => (e.stopPropagation(), next())} aria-label="next">›</button>
  {/if}

  <div
    class="lb-stage"
    onclick={(e) => {
      // empty area around the media: close. media element itself: swallow
      // the click so the outer .lightbox close handler doesn't also fire
      // (otherwise tapping the image / video / pdf would dismiss). Not the tail of the
      // double-click that opened the viewer (backdropClick).
      if (e.target === e.currentTarget) backdropClick(e);
      else e.stopPropagation();
    }}
    onwheel={onWheel}
    ontouchstart={onTouchStart}
    ontouchmove={onTouchMove}
    ontouchend={onTouchEnd}
    ontouchcancel={() => {
      touch = null;
      pinch = null;
      touchPan = null;
    }}
    role="presentation">
    <div class="lb-frame" style={stageStyle}>
    {#key current.vpath}
      {#if current.kind === "image"}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        {#if imgState === "failed"}
          <div class="lb-fail">
            <div class="lb-fail-title"><Icon name="warn" /> {current.name} cannot be shown here</div>
            <div class="lb-fail-why">this browser cannot decode it, and the server could not make a preview</div>
            <div class="lb-fail-acts">
              <a class="btn" href={fileUrl(current.vpath)} target="_blank" rel="noopener"><Icon name="external" size={14} /> open in a new tab</a>
              <a class="btn primary" href={downloadUrl(current.vpath)}><Icon name="download" size={14} /> download</a>
            </div>
          </div>
        {:else}
          <img
            class="lb-media"
            class:zoomed={zoom > 1}
            style="transform: translate({pan.x}px,{pan.y}px) scale({zoom}) rotate({rot}deg)"
            src={imgState === "converted" ? thumbUrl(current.vpath, "wf3") : fileUrl(current.vpath)}
            alt={current.name}
            draggable="false"
            onload={() => imgState !== "converted" && imgIs("ok")}
            onerror={onImgError}
            onmousedown={panStart}
            ondblclick={(e) => {
              if (zoom > 1) return resetView();
              const r = e.currentTarget.parentElement.getBoundingClientRect();
              setZoom(2.5, e.clientX - r.left - r.width / 2, e.clientY - r.top - r.height / 2);
            }} />
          {#if imgState === "loading"}
            <div class="lb-note lb-loading lb-img-wait"><span class="spin"></span> loading the photo…</div>
          {:else if imgState === "converted"}
            <div class="lb-note lb-img-conv">this browser cannot show this format: the server's preview</div>
          {/if}
        {/if}
      {:else if asAudio}
        <!-- a player card: art, title, folder, the player, then how it plays -->
        <div class="lb-audio">
          <div class="lb-audio-art" class:has={coverOk}>
            {#if coverOk}
              <img src={coverSrc} alt="" />
            {:else}
              <Icon name="music" size={64} />
            {/if}
          </div>
          <div class="lb-audio-title" title={current.name}>{current.name}</div>
          <div class="lb-audio-sub"><Icon name="folder" size={13} /> {folderName}</div>
          {#if !audioFail}
            <audio use:killOnDestroy src={audioSrc} controls autoplay onplay={pausePlayer} onended={onMediaEnd} onerror={onAudioError}></audio>
          {/if}
          {#if audioFail}
            <div class="lb-audio-note fail">this browser cannot play this file, and the server could not convert it</div>
          {:else if audioSrc.includes("th=")}
            <div class="lb-audio-note">{current.kind === "video" ? "the sound only, converted by the server" : "converted by the server for this browser"}</div>
          {/if}
          {#if current.kind === "video"}
            {@render playAs()}
          {/if}
        </div>
      {:else if current.kind === "video"}
        <div class="lb-video">
          {#if videoState !== "failed"}
            <!-- svelte-ignore a11y_media_has_caption -->
            <video
              use:killOnDestroy
              use:videoReady={current.vpath}
              class="lb-media"
              src={fileUrl(current.vpath)}
              poster={thumbUrl(current.vpath, "wf3")}
              controls
              autoplay
              playsinline
              onplay={pausePlayer}
              onloadeddata={videoOk}
              oncanplay={videoOk}
              onplaying={videoOk}
              onwaiting={videoWaits}
              onerror={onVideoError}
              onended={onMediaEnd}></video>
            {#if videoState === "loading" || videoState === "buffering"}
              <!-- over the video, not under it; fades in late so a quick load never flashes -->
              <div class="lb-video-wait"><span class="lb-loading"><span class="spin"></span></span>{videoState === "loading" ? "loading the video…" : ""}</div>
            {/if}
            {@render playAs()}
          {:else}
            <div class="lb-fail">
              <div class="lb-fail-title"><Icon name="video" /> {current.name} cannot play here</div>
              <div class="lb-fail-why">{video.why}</div>
              <div class="lb-fail-acts">
                <button class="btn" onclick={toggleVideoAsAudio}><Icon name="music" size={14} /> play the sound only</button>
                <a class="btn" href={fileUrl(current.vpath)} target="_blank" rel="noopener"><Icon name="external" size={14} /> open in a new tab</a>
                <a class="btn primary" href={downloadUrl(current.vpath)}><Icon name="download" size={14} /> download</a>
              </div>
            </div>
          {/if}
        </div>
      {:else if current.kind === "pdf"}
        <PdfViewer url={fileUrl(current.vpath)} name={current.name} />
      {:else if current.kind === "text"}
        {#if textLoading}
          <div class="lb-note lb-loading"><span class="spin"></span> loading…</div>
        {:else if isMd && mdMode && !filterRegex}
          <div class="lb-text lb-md readme">{@html renderMarkdown(textContent)}</div>
        {:else}
          <pre class="lb-text">{shownText}</pre>
        {/if}
      {/if}
    {/key}
    </div>
  </div>

  {#if files.length > 1}
    <div class="lb-count">{index + 1} / {files.length}</div>
  {/if}
  </div>

  {#if showInfo}
    <aside class="lb-props" onclick={(e) => e.stopPropagation()} role="presentation">
      <div class="lb-props-head">
        <span class="lb-props-title"><Icon name="info" size={14} /> properties</span>
        <button class="lb-props-x" title="close panel" onclick={() => (showInfo = false)}><Icon name="x" size={14} /></button>
      </div>
      <div class="lb-props-body">
      <table class="props-tbl">
        <tbody>
          <tr><th>name</th><td>{current.name}</td></tr>
          <tr><th>type</th><td>{current.kind}{current.ext ? ` (.${current.ext})` : ""}</td></tr>
          <tr><th>path</th><td>{current.vpath}</td></tr>
          <tr><th>size</th><td>{humanSize(current.sz)} ({current.sz.toLocaleString()} bytes)</td></tr>
          {#if entryDate(current)}
            <tr><th>modified</th><td>{entryDate(current)}</td></tr>
          {/if}
          {#each tagKeys as k (k)}
            <tr><th>{k}</th><td>{current.tags[k]}</td></tr>
          {/each}
        </tbody>
      </table>
      </div>
    </aside>
  {/if}
</div>
