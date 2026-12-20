<script>
  // The settings panel (upstream's ⚙️ "configuration options"): per-browser display choices
  // from settings.svelte.js. Every change applies at once; nothing to save.
  import { settings, setSetting, resetSettings } from "./settings.svelte.js";
  import { canPlayTarget, transcodeTarget } from "./acode.js";

  let { onclose } = $props();

  // label, setting, and the label of each value, in the setting's order
  const rows = [
    { key: "theme", label: "colours", opts: [["auto", "system"], ["light", "light"], ["dark", "dark"]] },
    { key: "utc", label: "times", opts: [[false, "local"], [true, "UTC"]] },
    { key: "dirsFirst", label: "folders", opts: [[true, "first"], [false, "mixed with files"]] },
    { key: "natural", label: "name sort", opts: [[true, "natural (2 before 10)"], [false, "plain"]] },
    { key: "thumbFit", label: "thumbnails", opts: [["server", "fill the tile"], ["fit", "whole picture"]] },
    { key: "thumbHiRes", label: "thumbnail detail", opts: [[false, "normal"], [true, "high (3×, more data)"]] },
    { key: "readmes", label: "folder READMEs", opts: [[true, "show"], [false, "hide"]] },
    { key: "uploadPar", label: "uploads at once", opts: [[1, "1"], [2, "2"], [3, "3"], [4, "4"], [6, "6"]] },
    {
      key: "overwrite",
      label: "if the name exists",
      opts: [["no", "keep both"], ["newer", "replace if newer"], ["always", "replace"], ["skip", "skip the upload"]],
    },
    {
      key: "zipKind",
      label: "zip downloads",
      opts: [["", "normal"], ["dos", "old Windows names"], ["crc", "oldest unzippers"]],
    },
    {
      key: "tarKind",
      label: "tar downloads",
      opts: [["", "plain"], ["pax", "pax"], ["gz", "gzip"], ["bz2", "bzip2"], ["xz", "xz"]],
    },
    { key: "rightClick", label: "right-click", opts: [[true, "this app's menu"], [false, "the browser's menu"]] },
    { key: "notify", label: "uploads finished", opts: [[false, "no notification"], [true, "notify me"]] },
    { key: "doneSound", label: "finished sound", opts: [[false, "silent"], [true, "chime"]] },
    { key: "uploadOrder", label: "upload order", opts: [["added", "as added"], ["az", "alphabetical"]] },
    { key: "oneTab", label: "several tabs", opts: [[false, "all upload at once"], [true, "one tab at a time"]] },
    {
      key: "convTo",
      label: "music converts to",
      opts: [
        ["auto", `best here (${transcodeTarget()})`], ["opus", "opus"], ["owa", "opus in WebM"],
        ["caf", "opus in CAF (old iPhones)"], ["mp3", "mp3"], ["flac", "flac (big)"], ["wav", "wav (huge)"],
      ],
    },
    { key: "convFlac", label: "flac / wav", opts: [[true, "convert (smaller)"], [false, "play the original"]] },
    { key: "convAac", label: "aac / m4a", opts: [[false, "play the original"], [true, "convert"]] },
    { key: "waves", label: "seek bar", opts: [[true, "waveform"], [false, "plain"]] },
    {
      key: "postMiB",
      label: "request size",
      opts: [[0, "server's choice"], [1, "1 MiB"], [4, "4 MiB"], [16, "16 MiB"], [32, "32 MiB"], [64, "64 MiB"]],
    },
  ];

  // a conversion target this browser says it cannot play is allowed, with a warning (upstream mt_c2ng)
  let convNote = $derived(
    settings.convTo !== "auto" && !canPlayTarget(settings.convTo)
      ? "this browser does not seem to play that format; tracks will fall back to the original"
      : ["flac", "wav"].includes(settings.convTo)
        ? "the server converts to flac or wav only when its admin allows it; otherwise the original plays"
        : "",
  );

  // a notification needs the browser's permission, asked when it is switched on
  async function pick(key, v) {
    if (key === "notify" && v && "Notification" in window && Notification.permission === "default")
      await Notification.requestPermission().catch(() => {});
    setSetting(key, v);
  }

  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="dlg st-panel" role="dialog" aria-modal="true" aria-label="settings">
    <div class="dlg-title">settings <span class="st-sub">this browser only</span></div>
    {#each rows as r}
      <div class="st-row">
        <span class="st-label">{r.label}</span>
        <div class="st-opts" role="radiogroup" aria-label={r.label}>
          {#each r.opts as [v, txt]}
            <button
              class="chip"
              class:active={settings[r.key] === v}
              role="radio"
              aria-checked={settings[r.key] === v}
              onclick={() => pick(r.key, v)}>{txt}</button>
          {/each}
        </div>
      </div>
      {#if r.key === "convTo" && convNote}<div class="st-note">{convNote}</div>{/if}
    {/each}
    <div class="dlg-btns">
      <button class="btn ghost" onclick={resetSettings}>defaults</button>
      <button class="btn primary" onclick={onclose}>done</button>
    </div>
  </div>
</div>
