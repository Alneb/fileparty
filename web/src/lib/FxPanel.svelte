<script>
  // The player's sound panel (the bar's sliders button): equalizer with presets, stereo width
  // and level, the compressor ("volume leveller") with its live gain reduction, skip silence,
  // and the clipboard buttons (what is playing as a line, the track as an m3u entry).
  // Upstream's ml_eq / ml_drc / ml_ss and wt_npirc / wt_m3ua. The sound is afx.svelte.js's.
  import { fx, setFx, drcReduction } from "./afx.svelte.js";
  import { BAND_LABELS, PRESETS, LIMITS, presetOf } from "./afx.js";
  import { player, nowPlaying } from "./player.svelte.js";
  import { nowPlayingText, m3uText } from "./trackinfo.js";
  import { fileUrl } from "./api.js";
  import Icon from "./Icon.svelte";

  let { onclose } = $props();

  let now = $derived(nowPlaying());
  let preset = $derived(presetOf(fx.gains));

  // the compressor's meter, read a few times a second while the panel is open
  let reduction = $state(0);
  $effect(() => {
    const t = setInterval(() => (reduction = drcReduction()), 200);
    return () => clearInterval(t);
  });

  const IOS = typeof navigator !== "undefined" && /iP(hone|ad|od)/.test(navigator.userAgent);

  function band(i, v) {
    const g = [...fx.gains];
    g[i] = v;
    setFx({ gains: g });
  }

  let copied = $state("");
  async function copy(what) {
    if (!now) return;
    const txt =
      what === "np"
        ? nowPlayingText(now, player.time, player.dur)
        : m3uText(now, new URL(fileUrl(now.vpath), location.href).href, player.dur);
    try {
      await navigator.clipboard.writeText(txt);
      copied = what === "np" ? "track info copied" : "m3u entry copied";
    } catch {
      copied = txt; // no clipboard (plain http): show it to copy by hand
    }
  }

  const NUMS = [
    ["threshold", "threshold", "dB"],
    ["knee", "knee", "dB"],
    ["ratio", "ratio", ": 1"],
    ["attack", "attack", "s"],
    ["release", "release", "s"],
  ];
  const SS_NUMS = [
    ["ssDb", "quieter than", "dB"],
    ["ssStart", "in the first", "%"],
    ["ssEnd", "and the last", "%"],
    ["ssSpeed", "played", "× faster"],
  ];
  const step = (k) => ({ attack: 0.005, release: 0.05, ratio: 0.5, ssSpeed: 0.5 })[k] || 1;

  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="fx-panel" role="dialog" aria-label="sound">
  <div class="fx-head">
    <span class="fx-title">sound</span>
    <button class="pl-btn" title="close" onclick={onclose}><Icon name="x" size={15} /></button>
  </div>
  {#if fx.problem}<div class="fx-note warn">{fx.problem}</div>{/if}

  <section class="fx-sec">
    <label class="fx-sw"><input type="checkbox" checked={fx.eq} onchange={(e) => setFx({ eq: e.currentTarget.checked })} /> equalizer</label>
    <div class="fx-presets" role="radiogroup" aria-label="equalizer preset">
      {#each Object.keys(PRESETS) as p}
        <button class="chip" class:active={preset === p} role="radio" aria-checked={preset === p} onclick={() => setFx({ gains: [...PRESETS[p]], eq: true })}>{p}</button>
      {/each}
    </div>
    <div class="fx-bands" class:off={!fx.eq}>
      {#each BAND_LABELS as lbl, i}
        <div class="fx-band">
          <span class="fx-val">{fx.gains[i] > 0 ? "+" : ""}{fx.gains[i]}</span>
          <input type="range" min={LIMITS.gain[0]} max={LIMITS.gain[1]} step="0.5" value={fx.gains[i]} aria-label="{lbl} Hz" oninput={(e) => band(i, +e.currentTarget.value)} ondblclick={() => band(i, 0)} />
          <span class="fx-lbl">{lbl}</span>
        </div>
      {/each}
    </div>
    <div class="fx-row" class:off={!fx.eq}>
      <span>level</span>
      <input type="range" min={LIMITS.boost[0]} max={LIMITS.boost[1]} step="0.5" value={fx.boost} aria-label="level" oninput={(e) => setFx({ boost: +e.currentTarget.value })} />
      <span class="fx-val">{fx.boost > 0 ? "+" : ""}{fx.boost} dB</span>
    </div>
    <div class="fx-row" class:off={!fx.eq}>
      <span>stereo width</span>
      <input type="range" min={LIMITS.width[0]} max={LIMITS.width[1]} step="0.05" value={fx.width} aria-label="stereo width" oninput={(e) => setFx({ width: +e.currentTarget.value })} />
      <span class="fx-val">{fx.width === 0 ? "mono" : fx.width === 1 ? "normal" : `${Math.round(fx.width * 100)} %`}</span>
    </div>
  </section>

  <section class="fx-sec">
    <label class="fx-sw">
      <input type="checkbox" checked={fx.drc} onchange={(e) => setFx({ drc: e.currentTarget.checked })} /> volume leveller
      {#if fx.drc}<span class="fx-meter" title="how much the leveller turns the sound down right now">−{reduction.toFixed(1)} dB</span>{/if}
    </label>
    <details class="fx-more">
      <summary>compressor settings</summary>
      <div class="fx-grid">
        {#each NUMS as [k, lbl, unit]}
          <label>{lbl} <input type="number" min={LIMITS[k][0]} max={LIMITS[k][1]} step={step(k)} value={fx[k]} onchange={(e) => setFx({ [k]: +e.currentTarget.value })} /> {unit}</label>
        {/each}
      </div>
    </details>
  </section>

  <section class="fx-sec">
    <label class="fx-sw"><input type="checkbox" checked={fx.ss} onchange={(e) => setFx({ ss: e.currentTarget.checked })} /> skip silence <span class="fx-hint">at the start and end of tracks</span></label>
    <details class="fx-more">
      <summary>what counts as silence</summary>
      <div class="fx-grid">
        {#each SS_NUMS as [k, lbl, unit]}
          <label>{lbl} <input type="number" min={LIMITS[k][0]} max={LIMITS[k][1]} step={step(k)} value={fx[k]} onchange={(e) => setFx({ [k]: +e.currentTarget.value })} /> {unit}</label>
        {/each}
      </div>
    </details>
  </section>

  {#if IOS && (fx.eq || fx.drc || fx.ss)}<div class="fx-note">on iPhone and iPad, music with effects can stop when the screen locks</div>{/if}

  <section class="fx-sec fx-copy">
    <button class="btn" onclick={() => copy("np")} disabled={!now}><Icon name="copy" size={14} /> copy track info</button>
    <button class="btn" onclick={() => copy("m3u")} disabled={!now}><Icon name="copy" size={14} /> copy as m3u</button>
    {#if copied}<div class="fx-copied">{copied}</div>{/if}
  </section>
</div>
