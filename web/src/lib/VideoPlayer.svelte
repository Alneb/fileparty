<script>
  // The lightbox's video player: our own controls instead of the browser's, so the keys work
  // wherever the focus is (Lightbox routes every key to `key()` while a video shows; with the
  // native controls, Space/arrows changed the file as soon as the focus left the <video>),
  // plus speed, picture-in-picture, sidecar subtitles and resume. Sliders are plain elements
  // with pointer events, not <input type=range>, which would keep the keys to itself.
  import { onDestroy } from "svelte";
  import Icon from "./Icon.svelte";
  import { phone } from "./phone.svelte.js";
  import { fileUrl, thumbUrl } from "./api.js";
  import { killOnDestroy, clock } from "./media.js";
  import { findSubtitles, decodeText, toVtt, cueText, streamLabel, readPref, prefOf, preferred } from "./subtitles.js";
  import { resumeAt, remember, forget } from "./resume.js";

  // shown: whether the controls show (they hide while a video plays); onoutside(e): a click on
  // the empty space around the picture
  let { entry, siblings = [], poster, status = "loading", shown = $bindable(true), onplay, onok, onwaits, onfail, onended, onoutside } = $props();

  let v = $state(null);          // the <video>
  let box = $state(null);        // the player, the element that goes fullscreen
  let ar = $state(undefined);    // width / height, once known
  // The player fills its place and the picture is fitted into it (object-fit), so no frame can be
  // cut whatever its shape, and the controls have the whole width whatever the picture's.
  let boxW = $state(0);
  let boxH = $state(0);
  // the empty space over and under the picture, and at its sides
  let gapY = $derived(ar ? Math.max(0, (boxH - boxW / ar) / 2) : 0);
  let gapX = $derived(ar ? Math.max(0, (boxW - boxH * ar) / 2) : 0);
  let paused = $state(true);
  let t = $state(0);
  let dur = $state(0);
  let buffered = $state(0);      // the end of the buffered range around t, in seconds
  let vol = $state(1);
  let muted = $state(false);
  let rate = $state(1);
  let isFs = $state(false);
  let pip = $state(false);

  // the volume and mute choice, across videos and visits
  try {
    const s = JSON.parse(localStorage.getItem("fp.vol") || "null");
    if (s) { vol = Math.min(1, Math.max(0, +s.vol || 0)); muted = !!s.muted; }
  } catch {}
  $effect(() => {
    try { localStorage.setItem("fp.vol", JSON.stringify({ vol, muted })); } catch {}
    if (v) { v.volume = vol; v.muted = muted; }
  });
  $effect(() => { if (v) v.playbackRate = rate; });

  // ---- controls that hide while playing ---------------------------------------------------
  let menu = $state("");         // "", "speed", "subs"
  let hideTimer;
  function poke() {
    shown = true;
    clearTimeout(hideTimer);
    hideTimer = setTimeout(() => { if (!paused && !menu && !dragging) shown = false; }, 2500);
  }
  $effect(() => { if (paused) shown = true; else poke(); });

  // a short note in the middle ("+10 s", "volume 40 %", "1.5×")
  let note = $state("");
  let noteTimer;
  function flashNote(s) {
    note = s;
    clearTimeout(noteTimer);
    noteTimer = setTimeout(() => (note = ""), 700);
  }

  // ---- playback ------------------------------------------------------------------------------
  function toggle() {
    if (!v) return;
    if (v.paused) v.play().catch(() => {});
    else v.pause();
  }
  function seekTo(s) {
    if (!v || !dur) return;
    v.currentTime = Math.min(Math.max(0, s), dur - 0.1);
    t = v.currentTime;
  }
  function seekBy(d) {
    seekTo(t + d);
    flashNote((d > 0 ? "+" : "−") + Math.abs(d) + " s");
  }
  function setVol(x, say = true) {
    vol = Math.round(Math.min(1, Math.max(0, x)) * 100) / 100;
    muted = vol === 0;
    if (say) flashNote(`volume ${Math.round(vol * 100)} %`);
  }
  function toggleMute() {
    if (muted && vol === 0) vol = 0.5;
    muted = !muted;
    flashNote(muted ? "muted" : `volume ${Math.round(vol * 100)} %`);
  }
  const RATES = [0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
  function setRate(r) {
    rate = r;
    flashNote(`${r}×`);
  }
  function stepRate(d) {
    const i = RATES.indexOf(rate);
    setRate(RATES[Math.min(RATES.length - 1, Math.max(0, (i < 0 ? 2 : i) + d))]);
  }
  async function toggleFs() {
    if (document.fullscreenElement) return document.exitFullscreen().catch(() => {});
    // an iPhone gives full screen to the <video> only, with its own controls
    if (!box?.requestFullscreen) return v?.webkitEnterFullscreen?.();
    await box.requestFullscreen().catch(() => {});
    // a phone turns to the picture's shape, as video apps do (leaving full screen undoes it)
    if (phone.compact && ar) screen.orientation?.lock?.(ar > 1 ? "landscape" : "portrait").catch(() => {});
  }
  const canPip = typeof document !== "undefined" && document.pictureInPictureEnabled;
  async function togglePip() {
    try {
      if (document.pictureInPictureElement) await document.exitPictureInPicture();
      else await v?.requestPictureInPicture();
    } catch {}
  }
  $effect(() => {
    const onFs = () => (isFs = document.fullscreenElement === box);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  });

  function onTime() {
    // unmounting empties the src (killOnDestroy) and reports 0: keep the last real position
    if (!v.getAttribute("src")) return;
    t = v.currentTime;
    for (let i = 0; i < v.buffered.length; i++) {
      if (v.buffered.start(i) <= t + 0.5 && v.buffered.end(i) >= t) { buffered = v.buffered.end(i); break; }
    }
    if (Date.now() - lastSave > 5000) save();
  }

  // ---- resume ---------------------------------------------------------------------------------
  let lastSave = 0;
  let resumedFrom = $state(0);
  function save() {
    lastSave = Date.now();
    if (dur) remember(entry.vpath, t, dur);
  }
  function onMeta() {
    dur = v.duration;
    const at = resumeAt(entry.vpath, dur);
    if (at) {
      v.currentTime = at;
      resumedFrom = at;
      setTimeout(() => (resumedFrom = 0), 8000);
    }
  }
  function startOver() {
    forget(entry.vpath);
    resumedFrom = 0;
    seekTo(0);
  }
  function ended() {
    forget(entry.vpath);
    lastSave = Infinity;  // no save from the last timeupdate / unmount
    onended?.();
  }
  onDestroy(() => {
    if (lastSave !== Infinity) save();
    clearTimeout(hideTimer);
    clearTimeout(noteTimer);
    // later, not now: a <track> turned on just before closing may still be fetching its blob
    // (ERR_FILE_NOT_FOUND in the console). A few KB of text each, so the delay costs nothing.
    const urls = subs.map((s) => s.url).filter(Boolean);
    setTimeout(() => urls.forEach((u) => URL.revokeObjectURL(u)), 30000);
  });

  // a video already past its first frame when mounted (from the cache) never fires loadeddata
  // for a listener added after it: check once
  $effect(() => { if (v && v.readyState >= 2) onok?.(); });

  // ---- subtitles ----------------------------------------------------------------------------
  // Two sources: sidecar files (fetched at once, converted to WebVTT here) and the video's own
  // text streams (listed by the server, `?th=subs`; extracted on the server when picked,
  // `?th=vtt&sub=N`, which reads the whole file the first time: 202 until done, then cached).
  // Shown by us (mode "hidden" + cuechange) so they sit above the controls.
  // item: { key, label, lang, url, sub (embedded stream) | null, state: ready|idle|loading|failed }
  let subs = $state([]);
  let subOn = $state(-1);
  let cue = $state("");
  const life = new AbortController();   // stops embedded-subtitle polling when the player goes
  onDestroy(() => life.abort());
  let pickedByUser = () => {};
  const blobUrl = (vtt) => URL.createObjectURL(new Blob([vtt], { type: "text/vtt" }));
  const wait = (ms) => new Promise((ok) => setTimeout(ok, ms));
  $effect(() => {
    const found = findSubtitles(entry, siblings);
    const ac = new AbortController();
    const sidecars = Promise.all(found.map(async (s) => {
      try {
        const r = await fetch(fileUrl(s.entry.vpath), { credentials: "include", signal: ac.signal });
        if (!r.ok) return null;
        const url = blobUrl(toVtt(decodeText(await r.arrayBuffer())));
        return { key: "f:" + s.entry.name, label: s.label, lang: s.lang, url, sub: null, state: "ready" };
      } catch { return null; }
    }));
    const embedded = fetch(thumbUrl(entry.vpath, "subs"), { credentials: "include", signal: ac.signal })
      // 200 only: a 202 (the list is still being made) offers no streams this time
      .then((r) => (r.status === 200 ? r.json() : []))
      .then((list) => list.map((t) => ({
        key: "s:" + t.s,
        label: streamLabel(t),
        lang: (t.lang || "").slice(0, 3),
        url: "", sub: t.s, state: "idle",
      })))
      .catch(() => []);
    // sidecars show at once; the server's list (up to 20 s while the thumbnailer is busy) joins
    // them when it comes, appended so an index already picked keeps pointing at its item
    let touched = false;   // the viewer picked during this video: a late list must not override
    const remembered = () => {
      try { return readPref(localStorage.getItem("fp.subs")); } catch { return null; }
    };
    const apply = () => {
      if (touched || subOn >= 0) return;
      const i = preferred(subs, remembered());
      if (i >= 0) pickSub(i, false);
    };
    pickedByUser = () => (touched = true);
    subs = [];
    subOn = -1;
    sidecars.then((a) => {
      if (ac.signal.aborted) return;
      subs = a.filter(Boolean);
      apply();
      return embedded;
    }).then((b) => {
      if (ac.signal.aborted || !b) return;
      // a sidecar and a stream with the same name: say which is which
      const names = new Set(subs.map((x) => x.label));
      for (const x of b) if (names.has(x.label)) x.label += " · in the file";
      subs = [...subs, ...b];
      apply();
    });
    return () => ac.abort();
  });
  /// Fetch an embedded stream's WebVTT, asking again while the server is still making it.
  async function loadEmbedded(item) {
    item.state = "loading";
    try {
      for (;;) {
        const r = await fetch(thumbUrl(entry.vpath, `vtt&sub=${item.sub}`), { credentials: "include", signal: life.signal });
        if (r.status === 202) {
          await wait(1000 * Math.min(30, Math.max(2, +r.headers.get("retry-after") || 5)));
          continue;
        }
        if (!r.ok) throw new Error(String(r.status));
        item.url = blobUrl(await r.text());
        item.state = "ready";
        return;
      }
    } catch (e) {
      if (life.signal.aborted) return;
      item.state = "failed";
      flashNote(`subtitles "${item.label}" could not be read`);
      console.warn("subtitles", item.label, e);
    }
  }
  // <track> elements come and go with the list: set the modes once they exist (by id)
  $effect(() => {
    if (!v) return;
    const on = subOn >= 0 ? subs[subOn] : null;
    const want = on?.url ? "vp-sub-" + on.key : "";
    void subs.map((x) => x.url);
    queueMicrotask(() => {
      const tracks = [...(v?.textTracks || [])];
      for (const tt of tracks) tt.mode = tt.id === want ? "hidden" : "disabled";
      cue = "";
      const tr = tracks.find((tt) => tt.id === want);
      if (tr) tr.oncuechange = () => (cue = [...(tr.activeCues || [])].map(cueText).join("\n"));
    });
  });
  /// In an iPhone's own full screen our subtitles are not there: the browser draws them.
  function nativeSubs(on) {
    for (const tt of v?.textTracks || []) if (tt.mode !== "disabled") tt.mode = on ? "showing" : "hidden";
  }
  function pickSub(i, say = true) {
    subOn = i;
    const item = i >= 0 ? subs[i] : null;
    if (say) {
      pickedByUser();
      try { localStorage.setItem("fp.subs", JSON.stringify(prefOf(item))); } catch {}
      menu = "";
    }
    if (item && (item.state === "idle" || item.state === "failed")) {
      loadEmbedded(item);
      if (say) flashNote(`loading subtitles: ${item.label}…`);
    } else if (say) flashNote(item ? `subtitles: ${item.label}` : "subtitles off");
  }
  function cycleSubs() {
    if (!subs.length) return flashNote("no subtitles");
    pickSub(subOn + 1 >= subs.length ? -1 : subOn + 1);
  }

  // ---- the seek bar and the volume slider ----------------------------------------------------
  let dragging = $state(false);
  let hoverX = $state(-1);
  let bar = $state(null);
  const frac = (e, el) => {
    const r = el.getBoundingClientRect();
    return Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  };
  function seekDown(e) {
    e.preventDefault();
    dragging = true;
    e.currentTarget.setPointerCapture(e.pointerId);
    seekTo(frac(e, bar) * dur);
  }
  function seekMove(e) {
    hoverX = frac(e, bar);
    if (dragging) seekTo(hoverX * dur);
  }
  function seekUp() {
    dragging = false;
    poke();
  }
  let volEl = $state(null);
  let volDrag = false;
  function volDown(e) {
    e.preventDefault();
    volDrag = true;
    e.currentTarget.setPointerCapture(e.pointerId);
    setVol(frac(e, volEl), false);
  }
  const volMove = (e) => volDrag && setVol(frac(e, volEl), false);
  const volUp = () => (volDrag = false);

  // a click on the picture: play/pause with a mouse; with a finger, show or hide the controls
  let lastPointer = "mouse";
  // the double-click that opened the viewer ends on the new picture: not a pause, not full screen
  const bornAt = Date.now();
  const opening = () => Date.now() - bornAt < 700;
  function outside(e) {
    const r = box.getBoundingClientRect();
    const x = e.clientX - r.left, y = e.clientY - r.top;
    return x < gapX || x > boxW - gapX || y < gapY || y > boxH - gapY;
  }
  function onPicture(e) {
    if (opening()) return;
    if (menu) return (menu = "");
    if (lastPointer === "mouse" && !isFs && outside(e)) return onoutside?.(e);
    if (lastPointer === "touch") {
      if (shown && !paused) { shown = false; clearTimeout(hideTimer); } else poke();
      return;
    }
    toggle();
  }

  /// The lightbox hands every key here while this video shows; true = handled.
  export function key(e) {
    if (e.ctrlKey || e.metaKey || e.altKey) return false;
    const k = e.key;
    // Shift+arrows and PageUp/PageDown stay with the lightbox: the previous / next file
    if (e.shiftKey && (k === "ArrowLeft" || k === "ArrowRight")) return false;
    const act = {
      " ": toggle, k: toggle, K: toggle,
      ArrowLeft: () => seekBy(-5), ArrowRight: () => seekBy(5),
      j: () => seekBy(-10), l: () => seekBy(10), J: () => seekBy(-10), L: () => seekBy(10),
      ArrowUp: () => setVol(vol + 0.05), ArrowDown: () => setVol(vol - 0.05),
      m: toggleMute, M: toggleMute,
      f: toggleFs, F: toggleFs,
      c: cycleSubs, C: cycleSubs,
      "<": () => stepRate(-1), ">": () => stepRate(1),
      Home: () => seekTo(0), End: () => seekTo(dur - 1),
      ",": () => { v?.pause(); seekTo(t - 1 / 25); },
      ".": () => { v?.pause(); seekTo(t + 1 / 25); },
    }[k] ?? (/^[0-9]$/.test(k) ? () => seekTo((+k / 10) * dur) : null);
    if (k === "Escape" && (menu || isFs)) {
      if (menu) menu = "";
      else toggleFs();
      e.preventDefault();
      return true;
    }
    if (!act) return false;
    e.preventDefault();   // also: Space on a focused button does not click it as well
    act();
    poke();
    return true;
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="vp"
  class:idle={!shown}
  class:fs={isFs}
  bind:this={box}
  bind:clientWidth={boxW}
  bind:clientHeight={boxH}
  style:--vp-h="{boxH}px"
  style:--vp-gap="{gapY}px"
  onpointermove={(e) => { lastPointer = e.pointerType; if (e.pointerType === "mouse") poke(); }}
  onpointerdown={(e) => (lastPointer = e.pointerType)}
  onmouseleave={() => { if (!paused && !menu) shown = false; }}>
  <!-- svelte-ignore a11y_media_has_caption -->
  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <video
    bind:this={v}
    use:killOnDestroy
    class="vp-video"
    src={fileUrl(entry.vpath)}
    {poster}
    autoplay
    playsinline
    onclick={onPicture}
    ondblclick={() => !opening() && toggleFs()}
    onplay={() => { paused = false; onplay?.(); }}
    onpause={() => { paused = true; save(); }}
    onloadedmetadata={(e) => { if (v.videoWidth && v.videoHeight) ar = v.videoWidth / v.videoHeight; onMeta(e); }}
    ondurationchange={() => (dur = v.duration)}
    ontimeupdate={onTime}
    onprogress={onTime}
    onloadeddata={onok}
    oncanplay={onok}
    onplaying={onok}
    onwaiting={onwaits}
    onerror={onfail}
    onenterpictureinpicture={() => (pip = true)}
    onleavepictureinpicture={() => (pip = false)}
    onwebkitbeginfullscreen={() => nativeSubs(true)}
    onwebkitendfullscreen={() => nativeSubs(false)}
    onended={ended}>
    {#each subs.filter((x) => x.url) as s (s.key)}
      <track id={"vp-sub-" + s.key} kind="subtitles" src={s.url} label={s.label} srclang={s.lang || undefined} />
    {/each}
  </video>

  {#if status === "loading" || status === "buffering"}
    <!-- fades in late so a quick load never flashes -->
    <div class="vp-wait" role="status">
      <div class="vp-wait-card">
        <span class="vp-spin" aria-hidden="true"></span>
        <span>{status === "loading" ? "loading the video…" : "buffering…"}</span>
      </div>
    </div>
  {/if}
  {#if note}<div class="vp-note">{note}</div>{/if}
  <!-- with room under the picture (a wide film on an upright phone) they go there, not over it -->
  {#if cue}<div class="vp-cue" class:lifted={shown} class:under={phone.compact && gapY > 170}>{cue}</div>{/if}
  {#if resumedFrom}
    <div class="vp-resume">
      resumed at {clock(resumedFrom)}
      <button onclick={startOver}><Icon name="undo" size={13} /> Start over</button>
    </div>
  {/if}

  <!-- svelte-ignore a11y_click_events_have_key_events -->
  <div class="vp-bar" onclick={(e) => e.stopPropagation()} role="toolbar" aria-label="video controls" tabindex="-1">
    <div class="vp-line">
    {#if phone.compact}<span class="vp-t">{clock(t)}</span>{/if}
    <div
      class="vp-seek"
      bind:this={bar}
      onpointerdown={seekDown}
      onpointermove={seekMove}
      onpointerup={seekUp}
      onpointercancel={seekUp}
      onpointerleave={() => (hoverX = -1)}
      role="slider"
      aria-label="seek"
      aria-valuemin="0"
      aria-valuemax={Math.floor(dur)}
      aria-valuenow={Math.floor(t)}
      aria-valuetext={clock(t)}
      tabindex="-1">
      <div class="vp-track">
        <div class="vp-buf" style="width: {dur ? (buffered / dur) * 100 : 0}%"></div>
        <div class="vp-done" style="width: {dur ? (t / dur) * 100 : 0}%"></div>
      </div>
      <div class="vp-knob" style="left: {dur ? (t / dur) * 100 : 0}%"></div>
      {#if hoverX >= 0 && dur}
        <div class="vp-tip" style="left: {hoverX * 100}%">{clock(hoverX * dur)}</div>
      {/if}
    </div>
    {#if phone.compact}<span class="vp-t">{dur ? clock(dur) : "–:––"}</span>{/if}
    </div>

    <div class="vp-row">
      <button class="vp-b" onclick={toggle} title={paused ? "play (Space, K)" : "pause (Space, K)"}>
        <Icon name={paused ? "play" : "pause"} size={20} />
      </button>
      <button class="vp-b" onclick={() => seekBy(-10)} title="back 10 s (J; ← 5 s)"><Icon name="rewind-10" size={18} /></button>
      <button class="vp-b" onclick={() => seekBy(10)} title="forward 10 s (L; → 5 s)"><Icon name="forward-10" size={18} /></button>
      <div class="vp-vol">
        <button class="vp-b" onclick={toggleMute} title="mute (M; ↑ ↓ volume)">
          <Icon name={muted || vol === 0 ? "volume-x" : "volume"} size={18} />
        </button>
        <div
          class="vp-vslider"
          bind:this={volEl}
          onpointerdown={volDown}
          onpointermove={volMove}
          onpointerup={volUp}
          onpointercancel={volUp}
          role="slider"
          aria-label="volume"
          aria-valuemin="0"
          aria-valuemax="100"
          aria-valuenow={Math.round((muted ? 0 : vol) * 100)}
          tabindex="-1">
          <div class="vp-track"><div class="vp-done" style="width: {(muted ? 0 : vol) * 100}%"></div></div>
          <div class="vp-knob" style="left: {(muted ? 0 : vol) * 100}%"></div>
        </div>
      </div>
      {#if !phone.compact}<span class="vp-time">{clock(t)} <span class="faint">/ {dur ? clock(dur) : "–:––"}</span></span>{/if}
      <span class="vp-grow"></span>

      {#if subs.length}
        <div class="vp-pop">
          <button class="vp-b" class:on={subOn >= 0} onclick={() => (menu = menu === "subs" ? "" : "subs")} title="subtitles (C)">
            <Icon name="captions" size={18} />
          </button>
          {#if menu === "subs"}
            <div class="vp-menu" role="menu">
              <button role="menuitemradio" aria-checked={subOn < 0} class:on={subOn < 0} onclick={() => pickSub(-1)}>Off</button>
              {#each subs as s, i (s.key)}
                <button role="menuitemradio" aria-checked={subOn === i} class:on={subOn === i} onclick={() => pickSub(i)}>
                  {s.label}{#if s.state === "loading"}<span class="vp-dim"> · loading…</span>{:else if s.state === "failed"}<span class="vp-dim"> · failed</span>{/if}
                </button>
              {/each}
            </div>
          {/if}
        </div>
      {/if}
      <div class="vp-pop">
        <button class="vp-b vp-rate" class:on={rate !== 1} onclick={() => (menu = menu === "speed" ? "" : "speed")} title="speed (&lt; &gt;)">
          {rate}×
        </button>
        {#if menu === "speed"}
          <div class="vp-menu" role="menu">
            {#each RATES as r (r)}
              <button role="menuitemradio" aria-checked={rate === r} class:on={rate === r} onclick={() => { setRate(r); menu = ""; }}>{r}×</button>
            {/each}
          </div>
        {/if}
      </div>
      {#if canPip}
        <button class="vp-b" class:on={pip} onclick={togglePip} title="picture in picture"><Icon name="pip" size={18} /></button>
      {/if}
      <button class="vp-b" onclick={toggleFs} title="full screen (F, double-click)">
        <Icon name={isFs ? "minimize" : "maximize"} size={18} />
      </button>
    </div>
  </div>
</div>
