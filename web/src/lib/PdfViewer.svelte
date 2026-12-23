<script>
  // A PDF in the Lightbox, drawn by PDFium in a worker (pdfium.js): every page laid out at its
  // real proportions, drawn only when it nears the screen, at the device's pixel density, and
  // redrawn sharp after a zoom. The same on every browser and on phones; if the engine cannot
  // start or the PDF does not open, the browser's own viewer takes over (`fallback`).
  //
  // Reading aids, from PDFium's text and bookmarks:
  //  - find (Ctrl+F or the search button): matches highlighted on the pages, Enter / Shift+Enter
  //    for the next / previous, the count; long documents are searched in time-boxed slices, so
  //    the first matches show while the rest are still being looked for;
  //  - the outline (the PDF's own table of contents), when it has one: a side list that jumps;
  //  - selectable text: each page near the screen gets an invisible text layer (one span per
  //    line, stretched to the line's width as pdf.js does), so text can be selected and copied;
  //  - links: the PDF's own links (to a page of it, or a web address) and addresses written as
  //    text, as boxes over the page.
  //
  // Each page's box carries `--s`, CSS pixels per PDF point, so the text layer and the
  // highlights (given in points) follow every zoom without being recomputed.
  import { onDestroy } from "svelte";
  import { pdfOpen, pdfPage, pdfText, pdfFind, pdfDrop } from "./pdfium.js";
  import { settings } from "./settings.svelte.js";
  import Icon from "./Icon.svelte";

  let { url, name } = $props();

  // Default: the browser's own PDF viewer (familiar toolbar, print, forms). The built-in pdfium
  // reader (find, outline, selectable text) is opt-in via Settings → viewers → PDF reader, and its
  // 4.6 MB engine loads only when chosen. "fallback" is the pdfium reader giving up on a file.
  let usePdfium = $derived(settings.pdfEngine === "pdfium");

  let info = $state(null); // { pages, sizes, outline }
  let error = $state("");
  let fallback = $state(false);
  const READ_W = 980;
  let zoom = $state(1); // 1 = the page fits the viewer
  let width = $state(0); // the scroller's inner width (CSS px)
  let current = $state(1);
  let scroller = $state();

  // find
  let findOpen = $state(false);
  let findQ = $state("");
  let findEl = $state();
  let matches = $state([]); // [{ page, boxes: [[x, y, w, h]] }], in document order
  let findAt = $state(-1); // the current match
  let findBusy = $state(false);
  let findGen = 0; // a newer search makes older answers stale
  let findTimer;
  // outline
  let tocOpen = $state(false);

  $effect(() => {
    const u = url;
    info = null;
    error = "";
    fallback = false;
    current = 1;
    findGen++;
    matches = [];
    findAt = -1;
    findQ = "";
    findOpen = false;
    tocOpen = false;
    if (!usePdfium) return; // browser viewer: never load the pdfium engine
    pdfOpen(u).then(
      (r) => { if (u === url) info = r; },
      (e) => { if (u === url) { error = e.message; fallback = true; } }
    );
    return () => pdfDrop(u);
  });

  const GAP = 12;
  // a page's CSS width at 100 %: the viewer's width (minus padding), on a wide screen what reads
  // well; times the zoom, never above 4096 px
  let pageW = $derived(Math.max(100, Math.min(Math.min(width - 2 * GAP, READ_W) * zoom, 4096 / (window.devicePixelRatio || 1))));

  // ---- pages: drawn, and given their text, when they come near the screen -----------------
  // `node` is the page's box: its canvas is redrawn when it nears the screen and when its width
  // changes (a zoom); its text layer is filled once.
  function page(node, idx) {
    const canvas = node.querySelector("canvas");
    const layer = node.querySelector(".pdf-text");
    let drawnAt = 0;
    let ctrl = null;
    let textCtrl = null;
    let textDone = false;
    let near = false;
    const draw = async () => {
      if (!near || !info) return;
      const px = Math.round(canvas.clientWidth * (window.devicePixelRatio || 1));
      if (!px || Math.abs(px - drawnAt) < 2) return;
      ctrl?.abort();
      const c = (ctrl = new AbortController());
      try {
        const bmp = await pdfPage(url, idx, px, c.signal);
        if (c.signal.aborted) return bmp.close();
        canvas.width = bmp.width;
        canvas.height = bmp.height;
        canvas.getContext("2d").drawImage(bmp, 0, 0);
        bmp.close();
        drawnAt = px;
      } catch {
        // cancelled (scrolled away / zoomed again) or a broken page: left blank
      }
    };
    const loadText = async () => {
      if (textDone || textCtrl) return;
      const c = (textCtrl = new AbortController());
      try {
        const { lines, links } = await pdfText(url, idx, c.signal);
        if (c.signal.aborted) return;
        fillText(layer, lines);
        fillLinks(node.querySelector(".pdf-links"), links);
        textDone = true;
      } catch (e) {
        // cancelled (scrolled away) is normal; anything else is said in the console, not swallowed
        if (!c.signal.aborted && e?.message !== "cancelled") console.warn(`PDF page ${idx + 1}: text/links failed:`, e?.message || e);
      } finally {
        textCtrl = null;
      }
    };
    const io = new IntersectionObserver(
      ([e]) => {
        near = e.isIntersecting;
        if (near) {
          draw();
          loadText();
        } else {
          ctrl?.abort();
          textCtrl?.abort();
          // free the bitmap too: a visited page would otherwise keep w*h*4 bytes alive for
          // the viewer's whole life
          canvas.width = 0;
          canvas.height = 0;
          drawnAt = 0;
        }
      },
      { root: scroller, rootMargin: "150% 0px" }
    );
    io.observe(node);
    let t;
    const ro = new ResizeObserver(() => {
      clearTimeout(t);
      t = setTimeout(draw, 150); // after a zoom settles
    });
    ro.observe(node);
    return {
      destroy() {
        io.disconnect();
        ro.disconnect();
        ctrl?.abort();
        textCtrl?.abort();
        clearTimeout(t);
      },
    };
  }

  /// One invisible span per line, placed in points (× `--s`) and stretched to the line's width,
  /// so a selection covers the words it appears to.
  function fillText(layer, lines) {
    const spans = lines.map(([x, y, w, h, s]) => {
      const el = document.createElement("span");
      el.textContent = s;
      el.style.left = `calc(${x}px * var(--s))`;
      el.style.top = `calc(${y}px * var(--s))`;
      el.style.fontSize = `calc(${h}px * var(--s))`;
      el.dataset.w = w;
      return el;
    });
    layer.replaceChildren(...spans);
    // the stretch is a ratio, the same at every zoom (font size and width scale together)
    requestAnimationFrame(() => {
      const s = layer.parentElement.clientWidth / (+layer.parentElement.dataset.pw || 1);
      for (const el of spans) {
        const have = el.getBoundingClientRect().width;
        if (have > 0) el.style.transform = `scaleX(${(+el.dataset.w * s) / have})`;
      }
    });
  }

  /// The page's links as boxes over it: to a page of this PDF (scrolls there) or to an address
  /// (a new tab; only http(s)/mailto reach here, the worker drops the rest).
  function fillLinks(layer, links) {
    layer.replaceChildren(
      ...links.map(({ box: [x, y, w, h], page: to, url: href }) => {
        const a = document.createElement("a");
        a.className = "pdf-link";
        a.style.cssText = `left: calc(${x}px * var(--s)); top: calc(${y}px * var(--s)); width: calc(${w}px * var(--s)); height: calc(${h}px * var(--s))`;
        if (href) {
          a.href = href;
          a.target = "_blank";
          a.rel = "noopener noreferrer";
          a.title = href;
        } else {
          a.href = "#";
          a.title = `page ${to + 1}`;
          a.onclick = (e) => {
            e.preventDefault();
            e.stopPropagation();
            goTo(to);
          };
        }
        return a;
      })
    );
  }

  // the page in the middle of the view, for "n / N"
  function onScroll() {
    if (!info || !scroller) return;
    const mid = scroller.scrollTop + scroller.clientHeight / 2;
    let y = GAP, n = 1;
    for (const [w, h] of info.sizes) {
      y += (pageW * h) / w + GAP;
      if (y > mid) break;
      n++;
    }
    current = Math.min(n, info.pages);
  }

  const pageEl = (i) => scroller?.querySelector(`.pdf-pg[data-page="${i}"]`);
  /// Scrolls page `i` (0-based) to the top, or point (x, y) on it to a third of the view.
  function goTo(i, x = null, y = null) {
    const el = pageEl(i);
    if (!el || !info) return;
    const s = pageW / info.sizes[i][0];
    if (y == null) scroller.scrollTop = el.offsetTop - GAP;
    else {
      scroller.scrollTop = el.offsetTop + y * s - scroller.clientHeight / 3;
      if (scroller.scrollWidth > scroller.clientWidth) scroller.scrollLeft = el.offsetLeft + (x ?? 0) * s - scroller.clientWidth / 3;
    }
  }

  // zoom around the view's centre, keeping the reading position
  function setZoom(z) {
    const before = scroller ? (scroller.scrollTop + scroller.clientHeight / 2) / scroller.scrollHeight : 0;
    zoom = Math.max(0.25, Math.min(z, 5));
    requestAnimationFrame(() => {
      if (scroller) scroller.scrollTop = before * scroller.scrollHeight - scroller.clientHeight / 2;
    });
  }

  // ---- pinch (touch screens) ---------------------------------------------------------------
  // Two fingers zoom the document about the point between them; the scroll area lets the
  // browser do one-finger scrolling only (app.css .pdf-scroll `touch-action: pan-x pan-y`), so
  // a pinch no longer zooms the whole page with the toolbar. The pages are laid out at the new
  // zoom at once and drawn sharp when it settles (the redraw after a zoom).
  let pz = null; // { d0, z0, cx, cy }: the pinch start; (cx, cy) in zoom-1 content pixels
  function fingers(e) {
    const [a, b] = e.touches;
    const r = scroller.getBoundingClientRect();
    return {
      d: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) || 1,
      mx: (a.clientX + b.clientX) / 2 - r.left,
      my: (a.clientY + b.clientY) / 2 - r.top,
    };
  }
  function onPinchStart(e) {
    if (e.touches.length !== 2 || !scroller) return;
    const f = fingers(e);
    pz = { d0: f.d, z0: zoom, cx: (scroller.scrollLeft + f.mx) / zoom, cy: (scroller.scrollTop + f.my) / zoom };
  }
  function onPinchMove(e) {
    if (!pz || e.touches.length < 2) return;
    const f = fingers(e);
    const z = Math.max(0.25, Math.min((pz.z0 * f.d) / pz.d0, 5));
    zoom = z;
    // the document point first under the fingers stays under them (content scales with zoom)
    requestAnimationFrame(() => {
      if (!scroller || !pz) return;
      scroller.scrollLeft = pz.cx * z - f.mx;
      scroller.scrollTop = pz.cy * z - f.my;
    });
  }
  function onPinchEnd(e) {
    if (e.touches.length < 2) pz = null;
  }

  // ---- find ------------------------------------------------------------------------------
  async function runFind() {
    const q = findQ.trim();
    const gen = ++findGen;
    matches = [];
    findAt = -1;
    if (!q || !info) {
      findBusy = false;
      return;
    }
    findBusy = true;
    const near = current - 1; // jump to the first match from the page being read
    try {
      for (let from = 0; from != null && gen === findGen; ) {
        const r = await pdfFind(url, q, from);
        if (gen !== findGen) return;
        matches = [...matches, ...r.matches];
        if (findAt < 0) {
          const k = matches.findIndex((m) => m.page >= near);
          if (k >= 0) {
            findAt = k;
            showMatch();
          }
        }
        from = r.next;
      }
      if (findAt < 0 && matches.length) {
        findAt = 0;
        showMatch();
      }
    } catch {
      // the engine went away: the count just stays where it is
    } finally {
      if (gen === findGen) findBusy = false;
    }
  }
  function onFindInput() {
    clearTimeout(findTimer);
    findTimer = setTimeout(runFind, 250);
  }
  function showMatch() {
    const m = matches[findAt];
    if (m) goTo(m.page, m.boxes[0][0], m.boxes[0][1]);
  }
  function step(by) {
    if (!matches.length) return;
    findAt = (findAt + by + matches.length) % matches.length;
    showMatch();
  }
  function openFind() {
    findOpen = true;
    requestAnimationFrame(() => {
      findEl?.focus();
      findEl?.select();
    });
  }
  function closeFind() {
    findOpen = false;
    findGen++;
    findQ = "";
    matches = [];
    findAt = -1;
    findBusy = false;
  }
  function onFindKey(e) {
    if (e.key === "Enter") {
      e.preventDefault();
      clearTimeout(findTimer);
      // Enter before the debounce fired: search now; else the next (Shift: previous) match
      if (!matches.length && !findBusy) runFind();
      else step(e.shiftKey ? -1 : 1);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation(); // closes the find bar, not the lightbox
      closeFind();
    }
  }
  // the matches on each page, with their index (the current one is drawn differently)
  let hitsByPage = $derived.by(() => {
    const by = new Map();
    matches.forEach((m, k) => {
      if (!by.has(m.page)) by.set(m.page, []);
      by.get(m.page).push({ boxes: m.boxes, k });
    });
    return by;
  });

  function onKey(e) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "f" && !fallback && info) {
      e.preventDefault();
      openFind();
      return;
    }
    if (e.target.closest("input,textarea")) return;
    if ((e.ctrlKey || e.metaKey) && (e.key === "+" || e.key === "=")) { e.preventDefault(); setZoom(zoom * 1.25); }
    else if ((e.ctrlKey || e.metaKey) && e.key === "-") { e.preventDefault(); setZoom(zoom / 1.25); }
    else if ((e.ctrlKey || e.metaKey) && e.key === "0") { e.preventDefault(); setZoom(1); }
  }

  onDestroy(() => {
    clearTimeout(findTimer);
    findGen++; // an in-flight find must not re-open the dropped document
    pdfDrop(url);
  });
</script>

<svelte:window onkeydown={onKey} />

{#if !usePdfium}
  <div class="pdf-wrap pdf-browser">
    <iframe class="lb-pdf" src={url} title={name}></iframe>
  </div>
{:else if fallback}
  <div class="pdf-wrap pdf-browser">
    {#if error}<div class="pdf-note">advanced reader: {error}; showing the browser's viewer</div>{/if}
    <iframe class="lb-pdf" src={url} title={name}></iframe>
  </div>
{:else}
  <div class="pdf-wrap">
    <div class="pdf-bar">
      {#if info?.outline?.length}
        <button class="btn ghost" class:on={tocOpen} title="contents" aria-pressed={tocOpen} onclick={() => (tocOpen = !tocOpen)}><Icon name="list" size={14} /></button>
      {/if}
      <span class="pdf-n">{info ? `${current} / ${info.pages}` : "opening…"}</span>
      <div class="pdf-zoom" role="group" aria-label="zoom">
        <button class="btn ghost" title="zoom out (Ctrl −)" onclick={() => setZoom(zoom / 1.25)}>−</button>
        <button class="btn ghost pdf-zoom-pct" title="fit the page (Ctrl 0)" onclick={() => setZoom(1)}>{Math.round(zoom * 100)}%</button>
        <button class="btn ghost" title="zoom in (Ctrl +)" onclick={() => setZoom(zoom * 1.25)}>+</button>
      </div>
      <span class="pdf-spacer"></span>
      <button class="btn ghost" class:on={findOpen} title="find in the PDF (Ctrl F)" disabled={!info} onclick={() => (findOpen ? closeFind() : openFind())}><Icon name="search" size={14} /></button>
      <button class="btn ghost pdf-native" title="the browser's own PDF viewer (print, forms)" onclick={() => (fallback = true)}><Icon name="external" size={14} /> Browser viewer</button>
    </div>
    {#if findOpen}
      <div class="pdf-find">
        <input bind:this={findEl} bind:value={findQ} oninput={onFindInput} onkeydown={onFindKey} placeholder="Find in the PDF" aria-label="find in the PDF" spellcheck="false" />
        <span class="pdf-find-n">
          {#if findBusy && !matches.length}searching…
          {:else if findQ.trim() && !matches.length}no matches
          {:else if matches.length}{findAt + 1} / {matches.length}{findBusy ? "+" : ""}{/if}
        </span>
        <button class="btn ghost" title="previous (Shift Enter)" disabled={!matches.length} onclick={() => step(-1)}>↑</button>
        <button class="btn ghost" title="next (Enter)" disabled={!matches.length} onclick={() => step(1)}>↓</button>
        <button class="btn ghost" title="close (Esc)" onclick={closeFind}><Icon name="x" size={14} /></button>
      </div>
    {/if}
    <div class="pdf-body">
      {#if tocOpen && info?.outline?.length}
        <nav class="pdf-toc" aria-label="contents">
          {#each info.outline as o}
            <button
              class="pdf-toc-item"
              style="padding-left: {0.6 + o.depth * 0.9}rem"
              disabled={o.page == null}
              onclick={() => {
                goTo(o.page);
                if (window.innerWidth < 700) tocOpen = false;
              }}>
              <span>{o.title || "(untitled)"}</span>{#if o.page != null}<span class="pdf-toc-p">{o.page + 1}</span>{/if}
            </button>
          {/each}
        </nav>
      {/if}
      <div class="pdf-scroll" bind:this={scroller} bind:clientWidth={width} onscroll={onScroll}
        ontouchstart={onPinchStart} ontouchmove={onPinchMove} ontouchend={onPinchEnd} ontouchcancel={() => (pz = null)}>
        {#if info}
          {#each info.sizes as [w, h], i (i)}
            <div class="pdf-pg" data-page={i} data-pw={w} use:page={i} style="width: {pageW}px; aspect-ratio: {w} / {h}; --s: {pageW / w}">
              <canvas class="pdf-page" aria-label="page {i + 1}"></canvas>
              <div class="pdf-text"></div>
              <div class="pdf-links"></div>
              {#each hitsByPage.get(i) || [] as hit}
                {#each hit.boxes as [x, y, bw, bh]}
                  <div class="pdf-hit" class:cur={hit.k === findAt} style="left: calc({x}px * var(--s)); top: calc({y}px * var(--s)); width: calc({bw}px * var(--s)); height: calc({bh}px * var(--s))"></div>
                {/each}
              {/each}
            </div>
          {/each}
        {:else}
          <div class="pdf-note lb-note lb-loading"><span class="spin"></span> opening the PDF…</div>
        {/if}
      </div>
    </div>
  </div>
{/if}
