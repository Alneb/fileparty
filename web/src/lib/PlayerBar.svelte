<script>
  // The music player's bar (player.svelte.js holds the state and the <audio> elements): fixed
  // at the bottom while something is queued, over every folder. Cover, title and artist (from
  // the index's tags; the file name without them), previous / play / next, the seek bar, shuffle,
  // repeat (all → next folder → one → off), stop after this track, the sound panel (FxPanel:
  // equalizer, leveller, skip silence, copy track info), volume (not on phones: their buttons
  // do it) and × to stop.
  // Keys, as upstream: J previous, P play/pause, L next, U/O 10 s back/forward.
  import {
    player, nowPlaying, toggle, next, prev, seek, seekBy, setVolume, cycleRepeat, toggleShuffle,
    stopPlayer, toggleStopAfter, trackTitle, trackArtist, clock, REPEAT,
  } from "./player.svelte.js";
  import Icon from "./Icon.svelte";
  import FxPanel from "./FxPanel.svelte";
  import { fx, fxOn } from "./afx.svelte.js";

  // `onlocate(entry)`: show the track's folder (a click on its title)
  let { onlocate = null } = $props();

  let now = $derived(nowPlaying());
  let fxOpen = $state(false);
  $effect(() => {
    if (!now) fxOpen = false;
  });

  // while the seek bar is dragged it shows the finger's position, and seeks on release
  let dragging = $state(false);
  let dragVal = $state(0);
  let shown = $derived(dragging ? dragVal : player.time);

  let lastVol = 1;
  function toggleMute() {
    if (player.volume > 0) {
      lastVol = player.volume;
      setVolume(0);
    } else setVolume(lastVol || 1);
  }

  const REPEAT_TITLE = {
    [REPEAT.all]: "repeat: the whole list (click: then the next folder)",
    [REPEAT.folder]: "at the end: the next folder with music (click: repeat one)",
    [REPEAT.one]: "repeat: this track (click: stop at the end)",
    [REPEAT.off]: "repeat: off, stops at the end (click: repeat all)",
  };

  function onKey(e) {
    if (!now || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.target.closest?.("input,textarea,select,[contenteditable]")) return;
    // the editor and dialogs keep their keys
    if (document.querySelector(".editor-wrap,.dlg-wrap")) return;
    const k = e.key.toLowerCase();
    const act = { j: prev, l: next, p: toggle, u: () => seekBy(-10), o: () => seekBy(10) }[k];
    if (!act) return;
    e.preventDefault();
    act();
  }

  // space from the bar's top to the window's bottom (the bar and the status bar under it), so the
  // floating bars sit above both (app.css `--player-h`)
  let barH = $state(0), barEl = $state(null), winH = $state(0);
  $effect(() => {
    const off = now && barEl ? Math.max(0, winH - barEl.getBoundingClientRect().top) : 0;
    void barH;
    document.documentElement.style.setProperty("--player-h", `${off}px`);
  });
</script>

<svelte:window onkeydown={onKey} bind:innerHeight={winH} />

{#if now}
  <div class="player" bind:this={barEl} bind:clientHeight={barH} role="region" aria-label="music player">
    <div class="pl-seek">
      <span class="pl-t">{clock(shown)}</span>
      <div class="pl-bar" class:waved={!!player.wave}>
      {#if player.wave}
        <div class="pl-wave" aria-hidden="true" style="--pl-wave: url('{player.wave}'); --pl-fill: {player.dur ? (shown / player.dur) * 100 : 0}%"></div>
      {/if}
      <input
        type="range"
        min="0"
        max={player.dur || 1}
        step="any"
        value={shown}
        disabled={!player.dur}
        aria-label="position"
        oninput={(e) => {
          dragging = true;
          dragVal = +e.currentTarget.value;
        }}
        onchange={(e) => {
          seek(+e.currentTarget.value);
          dragging = false;
        }}
        style="--pl-fill: {player.dur ? (shown / player.dur) * 100 : 0}%" />
      </div>
      <span class="pl-t">{player.dur ? clock(player.dur) : "–:––"}</span>
    </div>
    <div class="pl-main">
      <div class="pl-track">
        {#if player.cover}
          <img class="pl-cover" src={player.cover} alt="" />
        {:else}
          <span class="pl-cover pl-nocover"><Icon name="music" size={18} /></span>
        {/if}
        <button class="pl-names" title={onlocate ? `show ${now.name} in its folder` : now.name} onclick={() => onlocate?.(now)}>
          <span class="pl-title">{trackTitle(now)}</span>
          <span class="pl-artist">
            {#if player.error}<span class="pl-err">{player.error}</span>
            {:else}{trackArtist(now) || `${player.pos + 1} of ${player.queue.length}`}{#if player.converted}{" · converted"}{/if}{/if}
          </span>
        </button>
      </div>
      <div class="pl-ctl">
        <button class="pl-btn" class:on={player.shuffle} title={player.shuffle ? "shuffle: on" : "shuffle: off"} aria-pressed={player.shuffle} onclick={toggleShuffle}><Icon name="shuffle" size={16} /></button>
        <button class="pl-btn" title="previous (J)" onclick={prev}><Icon name="skip-back" size={18} /></button>
        <button class="pl-btn pl-play" title={player.playing ? "pause (P)" : player.loading ? "loading; click to stop it (P)" : "play (P)"} onclick={toggle}>
          {#if player.loading}<span class="spin"></span>
          {:else}<Icon name={player.playing ? "pause" : "play"} size={20} />{/if}
        </button>
        <button class="pl-btn" title="next (L)" onclick={next}><Icon name="skip-forward" size={18} /></button>
        <button class="pl-btn" class:on={player.repeat !== REPEAT.off} title={REPEAT_TITLE[player.repeat]} onclick={cycleRepeat}>
          <Icon name={{ [REPEAT.one]: "repeat-1", [REPEAT.folder]: "folder-next" }[player.repeat] || "repeat"} size={16} />
        </button>
      </div>
      <div class="pl-side">
        <button class="pl-btn pl-stop-after" class:on={player.stopAfter} aria-pressed={player.stopAfter} title={player.stopAfter ? "stops after this track (click: keep playing)" : "stop after this track"} onclick={toggleStopAfter}><Icon name="stop-after" size={16} /></button>
        <button class="pl-btn pl-fx-btn" class:on={fxOn() && !fx.problem} aria-pressed={fxOpen} aria-expanded={fxOpen} title="sound: equalizer, leveller, skip silence, copy track info" onclick={() => (fxOpen = !fxOpen)}><Icon name="sliders" size={16} /></button>
        <button class="pl-btn pl-vol-btn" title={player.volume ? "mute" : "unmute"} onclick={toggleMute}><Icon name={player.volume ? "volume" : "volume-x"} size={16} /></button>
        <input class="pl-vol" type="range" min="0" max="1" step="0.02" value={player.volume} aria-label="volume" oninput={(e) => setVolume(+e.currentTarget.value)} style="--pl-fill: {player.volume * 100}%" />
        <button class="pl-btn" title="stop and close the player" onclick={stopPlayer}><Icon name="x" size={16} /></button>
      </div>
    </div>
    {#if fxOpen}<FxPanel onclose={() => (fxOpen = false)} />{/if}
  </div>
{/if}
