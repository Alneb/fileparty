<script>
  import { modal } from "./modal.js";
  // The settings panel (upstream's ⚙️ "configuration options"), laid out like the settings:
  // a column of areas on the left (icon tile, a count of changed options), one area's page on
  // the right (title, blurb, a card of rows). A row: label + description at the left, the
  // control at the right — a switch for on/off, a segmented control for a few choices. A row
  // that differs from its default has an accent bar and a "reset". The search box spans every
  // area. Per-browser choices from settings.svelte.js; every change applies at once.
  import { settings, setSetting, resetSettings, resetSetting, isChanged } from "./settings.svelte.js";
  import Icon from "./Icon.svelte";
  import { canPlayTarget, transcodeTarget } from "./acode.js";

  let { onclose } = $props();

  const sections = [
    {
      title: "appearance",
      icon: "eye",
      blurb: "how the app looks",
      rows: [
        { key: "theme", label: "colours", desc: "match the system, or pick light, dim (in between) or dark", opts: [["auto", "system"], ["light", "light"], ["dim", "dim"], ["dark", "dark"]] },
        { key: "utc", label: "times", desc: "show dates in your time zone or UTC", opts: [[false, "local"], [true, "UTC"]] },
      ],
    },
    {
      title: "browsing",
      icon: "folder",
      blurb: "folders and how they are listed",
      rows: [
        { key: "view", label: "layout", desc: "thumbnails in a grid, or a detailed list (the toolbar toggles it too)", opts: [["grid", "grid"], ["list", "list"]] },
        { key: "preview", label: "preview", desc: "a pane beside the list with the selected file's picture and details", opts: [[true, "show"], [false, "hide"]] },
        { key: "tileSize", label: "tile size", desc: "how big the grid's thumbnails are", opts: [["s", "small"], ["m", "medium"], ["l", "large"]] },
        { key: "dots", label: "hidden files", desc: "show dotfiles where the folder's permissions allow it", opts: [[false, "hide"], [true, "show"]] },
        { key: "dirsFirst", label: "folders", desc: "keep folders above files whatever the sort", opts: [[true, "first"], [false, "mixed with files"]] },
        { key: "natural", label: "name sort", desc: "order numbers in names by value, not digit by digit", opts: [[true, "natural (2 before 10)"], [false, "plain"]] },
        { key: "readmes", label: "folder READMEs", desc: "show a folder's README above and below the listing", opts: [[true, "show"], [false, "hide"]] },
        { key: "rightClick", label: "right-click", desc: "shift+right-click always gives the browser's menu", opts: [[true, "this app's menu"], [false, "the browser's menu"]] },
      ],
    },
    {
      title: "thumbnails",
      icon: "grid",
      blurb: "the pictures in the grid",
      rows: [
        { key: "thumbFit", label: "shape", desc: "crop each thumbnail to fill its tile, or show it whole", opts: [["server", "fill the tile"], ["fit", "whole picture"]] },
        { key: "thumbHiRes", label: "detail", desc: "3× resolution for dense screens — more data per tile", opts: [[false, "normal"], [true, "high (3×, more data)"]] },
      ],
    },
    {
      title: "viewers",
      icon: "video",
      blurb: "videos and comics when opened",
      rows: [
        { key: "videoAsAudio", label: "videos", desc: "play only the sound, transcoded — far less data on a slow link", opts: [[false, "picture and sound"], [true, "sound only"]] },
        { key: "comicMode", label: "comics", desc: "turn pages one at a time, or scroll one long strip", opts: [["single", "page by page"], ["strip", "continuous strip"]] },
        { key: "comicFit", label: "comic page fit", desc: "a whole page on screen, or full width and scroll down", opts: [["contain", "whole page"], ["width", "fit width"]] },
        { key: "pdfEngine", label: "PDF reader", desc: "the browser's own viewer, or the built-in reader with in-app find, outline and selectable text", opts: [["browser", "browser viewer"], ["pdfium", "advanced reader"]] },
      ],
    },
    {
      title: "uploads",
      icon: "upload",
      blurb: "sending files to the server",
      rows: [
        { key: "uploadPar", label: "at once", desc: "files sent in parallel; hashing overlaps sending", opts: [[1, "1"], [2, "2"], [3, "3"], [4, "4"], [6, "6"]] },
        {
          key: "overwrite",
          label: "if the name exists",
          desc: "replacing a file needs delete permission",
          opts: [["no", "keep both"], ["newer", "replace if newer"], ["always", "replace"], ["skip", "skip the upload"]],
        },
        { key: "uploadOrder", label: "order", desc: "send files as you added them, or alphabetically by path", opts: [["added", "as added"], ["az", "alphabetical"]] },
        { key: "oneTab", label: "several tabs", desc: "let other tabs upload alongside, or make them wait their turn", opts: [[false, "all upload at once"], [true, "one tab at a time"]] },
        {
          key: "postMiB",
          label: "request size",
          desc: "smaller requests suit a flaky link or a buffering proxy",
          opts: [[0, "server's choice"], [1, "1 MiB"], [4, "4 MiB"], [16, "16 MiB"], [32, "32 MiB"], [64, "64 MiB"]],
        },
        { key: "notify", label: "when finished", desc: "a system notification when the queue finishes in the background", opts: [[false, "no notification"], [true, "notify me"]] },
        { key: "doneSound", label: "finished sound", desc: "a short chime when the queue finishes", opts: [[false, "silent"], [true, "chime"]] },
      ],
    },
    {
      title: "downloads",
      icon: "download",
      blurb: "folders downloaded as one archive",
      rows: [
        {
          key: "zipKind",
          label: "zip",
          desc: "normal suits any modern unzipper; the others are for older tools",
          opts: [["", "normal"], ["dos", "old Windows names"], ["crc", "oldest unzippers"]],
        },
        {
          key: "tarKind",
          label: "tar",
          desc: "compressed tars are smaller but slower to build",
          opts: [["", "plain"], ["pax", "pax"], ["gz", "gzip"], ["bz2", "bzip2"], ["xz", "xz"]],
        },
      ],
    },
    {
      title: "audio",
      icon: "music",
      blurb: "the music player",
      rows: [
        {
          key: "convTo",
          label: "converts to",
          desc: "the format the server transcodes music into before sending",
          opts: [
            ["auto", `best here (${transcodeTarget()})`], ["opus", "opus"], ["owa", "opus in WebM"],
            ["caf", "opus in CAF (old iPhones)"], ["mp3", "mp3"], ["flac", "flac (big)"], ["wav", "wav (huge)"],
          ],
        },
        { key: "convFlac", label: "flac / wav", desc: "transcode these to save bandwidth, or stream the original", opts: [[true, "convert (smaller)"], [false, "play the original"]] },
        { key: "convAac", label: "aac / m4a", desc: "most browsers play these directly", opts: [[false, "play the original"], [true, "convert"]] },
        { key: "waves", label: "seek bar", desc: "draw the track's waveform in the player's seek bar", opts: [[true, "waveform"], [false, "plain"]] },
      ],
    },
  ];

  let filter = $state("");
  let page = $state(sections[0].title); // the area shown (no search)
  let words = $derived(filter.toLowerCase().split(/\s+/).filter(Boolean));

  // a row matches when every word appears in its label, description, area or a value's label
  const hay = (s, r) => [s.title, r.label, r.desc, ...r.opts.map(([, t]) => String(t))].join(" ").toLowerCase();
  let hits = $derived(
    words.length
      ? sections.map((s) => ({ ...s, rows: s.rows.filter((r) => words.every((w) => hay(s, r).includes(w))) })).filter((s) => s.rows.length)
      : [],
  );
  let shownPage = $derived(sections.find((s) => s.title === page) ?? sections[0]);
  const changedIn = (s) => s.rows.filter((r) => isChanged(r.key)).length;

  /// An on/off setting (two boolean values) is drawn as a switch; anything else as segments.
  const isSwitch = (r) => r.opts.length === 2 && r.opts.every(([v]) => typeof v === "boolean");
  /// Many choices, or long ones, read better as a dropdown than as segments that wrap.
  const isSelect = (r) => r.opts.length > 4 || r.opts.reduce((n, [, t]) => n + String(t).length, 0) > 34;
  const optLabel = (r) => r.opts.find(([v]) => v === settings[r.key])?.[1] ?? "";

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

{#snippet row(r)}
  <div class="row st-row" class:modified={isChanged(r.key)}>
    <div class="label">
      <span class="st-name">{r.label}</span>
      <p>{r.desc}</p>
      {#if isChanged(r.key)}<button class="reset" onclick={() => resetSetting(r.key)}>Reset</button>{/if}
    </div>
    <div class="control">
      {#if isSwitch(r)}
        <label class="switch-wrap">
          <span class="st-state">{optLabel(r)}</span>
          <button
            class="switch"
            class:on={settings[r.key] === true}
            role="switch"
            aria-checked={settings[r.key] === true}
            aria-label={r.label}
            onclick={() => pick(r.key, !settings[r.key])}><span></span></button>
        </label>
      {:else if isSelect(r)}
        <select
          class="st-select"
          aria-label={r.label}
          value={r.opts.findIndex(([v]) => v === settings[r.key])}
          onchange={(e) => pick(r.key, r.opts[+e.currentTarget.value][0])}>
          {#each r.opts as [, txt], i}<option value={i}>{txt}</option>{/each}
        </select>
      {:else}
        <div class="st-seg" role="radiogroup" aria-label={r.label}>
          {#each r.opts as [v, txt]}
            <button
              class:on={settings[r.key] === v}
              role="radio"
              aria-checked={settings[r.key] === v}
              onclick={() => pick(r.key, v)}>{txt}</button>
          {/each}
        </div>
      {/if}
    </div>
  </div>
  {#if r.key === "convTo" && convNote}<div class="note">{convNote}</div>{/if}
{/snippet}

<div class="dlg-wrap" role="presentation" onclick={(e) => e.target === e.currentTarget && onclose()}>
  <div class="settings" class:searching={words.length > 0} use:modal role="dialog" aria-modal="true" aria-label="settings">
    <nav>
      <div class="title">Settings</div>
      <input class="filter" type="search" placeholder="Search settings…" aria-label="search settings" bind:value={filter} />
            {#each sections as s (s.title)}
        {@const n = changedIn(s)}
        <button class="nav" class:on={!words.length && page === s.title} onclick={() => ((page = s.title), (filter = ""))}>
          <span class="ico"><Icon name={s.icon} size={14} /></span>
          <span class="t">{s.title}</span>
          {#if n}<i title="{n} changed">{n}</i>{/if}
        </button>
      {/each}
      <div class="st-spacer"></div>
      <button class="nav defaults" onclick={resetSettings}>Reset all settings</button>
    </nav>

    <main>
      <button class="close" title="close (Esc)" aria-label="close" onclick={onclose}><Icon name="x" size={16} /></button>
      {#if words.length}
        {@const n = hits.reduce((n, h) => n + h.rows.length, 0)}
        {#if hits.length}<p class="muted">{n} {n === 1 ? "option matches" : "options match"} “{filter}”</p>{/if}
        {#each hits as h (h.title)}
          <section class="hit">
            <button class="hit-h" onclick={() => ((page = h.title), (filter = ""))}><Icon name={h.icon} size={13} /> {h.title} →</button>
            {#each h.rows as r (r.key)}{@render row(r)}{/each}
          </section>
        {:else}
          <p class="muted">No option matches “{filter}”. Descriptions and values are searched too.</p>
        {/each}
      {:else}
        <header>
          <h2><span class="w">{shownPage.title}</span></h2>
          <p class="blurb">{shownPage.blurb}</p>
        </header>
        <div class="fields">
          {#each shownPage.rows as r (r.key)}{@render row(r)}{/each}
        </div>
        <p class="where">Saved in this browser only. Changes apply at once.</p>
      {/if}
    </main>
  </div>
</div>

<style>
  /* a column of areas, one page each */
  .settings {
    width: min(96vw, 60rem); height: min(90vh, 44rem); display: flex; overflow: hidden;
    background: var(--bg-alt, var(--bg-elev)); border: 1px solid var(--pop-line); border-radius: 10px;
  }
  nav {
    flex: none; width: 236px; display: flex; flex-direction: column; gap: 1px; padding: 18px 10px 12px;
    background: var(--bg-app, var(--bg)); overflow-y: auto;
  }
  .title { font-size: 1.15rem; font-weight: 700; color: var(--heading, var(--txt)); padding: 0 8px 12px; }
  .filter {
    margin: 0 2px 6px; font: inherit; font-size: 13px; color: var(--txt); background: var(--bg-elev);
    border: 1px solid var(--line); border-radius: 6px; padding: 7px 10px;
  }
  .filter:focus { outline: none; border-color: var(--accent); }
  .st-group { margin: 14px 10px 4px; font-size: 13px; color: var(--txt-faint); font-weight: 600; }
  .nav {
    display: flex; gap: 10px; align-items: center; height: 36px; padding: 0 10px; border: 0; border-radius: 6px;
    background: none; color: var(--txt); text-align: left; font-size: 14px;
  }
  .nav .t { flex: 1; }
  .nav .ico {
    flex: none; display: grid; place-items: center; width: 20px; height: 20px;
    color: inherit;
  }
  .nav:hover { background: var(--bg-hover, rgba(255, 255, 255, .045)); }
  .nav.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .nav.on .ico { color: var(--accent); }
  .nav i { font-style: normal; font-size: 13px; color: var(--accent); background: var(--accent-soft); border-radius: 9px; padding: 1px 7px; }
  .st-spacer { flex: 1; }
  .nav.defaults { color: var(--txt-dim); font-size: 13.5px; padding-left: 14px; }
  .nav.defaults:hover { color: var(--danger); }

  main { position: relative; flex: 1; min-width: 0; overflow-y: auto; padding: 30px 36px 40px; display: flex; flex-direction: column; gap: 14px; }
  .close {
    position: absolute; top: 14px; right: 14px; display: grid; place-items: center; width: 30px; height: 30px;
    border: 0; border-radius: 6px; background: none; color: var(--txt-dim);
  }
  .close:hover { background: var(--bg-hover, rgba(255, 255, 255, .06)); color: var(--txt); }
  header h2 {
    display: flex; gap: 10px; align-items: center; margin: 0; font-size: 22px; font-weight: 700;
    color: var(--heading, var(--txt));
  }
  .blurb { margin: 4px 0 0; color: var(--txt-dim); }
  .fields { border-top: 1px solid var(--line); }
  .row { display: flex; gap: 24px; align-items: center; justify-content: space-between; padding: 13px 0; border-top: 1px solid var(--line-soft); }
  .fields > .row:first-child, .hit-h + .row { border-top: 0; }
  .row.modified { box-shadow: inset 2px 0 0 var(--accent); padding-left: 10px; margin-left: -12px; }
  .label { min-width: 0; }
  .st-name { font-weight: 500; color: var(--txt); }
  .label p { margin: 2px 0 0; color: var(--txt-dim); font-size: 13.5px; line-height: 1.4; }
  .reset { margin-top: 3px; padding: 0; border: 0; background: none; color: var(--accent); font-size: 13px; }
  .reset:hover { text-decoration: underline; }
  .control { flex: none; display: flex; align-items: center; }
  .st-seg { display: inline-flex; flex-wrap: wrap; justify-content: flex-end; border: 1px solid var(--line); border-radius: 6px; overflow: hidden; max-width: 22rem; }
  .st-seg button {
    padding: 5px 12px; font-size: 13.5px; color: var(--txt-dim); background: none; border: 0;
    border-right: 1px solid var(--line-soft);
  }
  .st-seg button:last-child { border-right: 0; }
  .st-seg button:hover { background: var(--bg-hover, rgba(255, 255, 255, .045)); color: var(--txt); }
  .st-seg button.on { background: var(--accent-soft); color: var(--accent); font-weight: 600; }
  .st-select {
    width: 15rem; font: inherit; font-size: 13px; color: var(--txt); background: var(--bg-app);
    border: 1px solid var(--line); border-radius: 6px; padding: 6px 9px; cursor: pointer;
  }
  .st-select:focus { outline: none; border-color: var(--accent); }
  .switch-wrap { display: flex; align-items: center; gap: 10px; cursor: pointer; }
  .st-state { font-size: 13.5px; color: var(--txt-faint); }
  .switch {
    position: relative; width: 36px; height: 20px; padding: 0; border: 0; border-radius: 999px;
    background: var(--txt-faint); transition: background .15s;
  }
  .switch span {
    position: absolute; top: 2px; left: 2px; width: 16px; height: 16px; border-radius: 50%;
    background: var(--bg); transition: transform .15s var(--ease, ease);
  }
  .switch.on { background: var(--fill); }
  .switch.on span { transform: translateX(16px); background: var(--accent-fg, #0b0d12); }
  .note { font-size: 13px; color: var(--accent); padding: 0 0 10px; }
  .muted { color: var(--txt-dim); margin: 0; }
  .where { margin: 4px 0 0; color: var(--txt-faint); font-size: 13px; }
  .hit-h {
    display: inline-flex; gap: 8px; align-items: center; margin: 10px 0 2px; padding: 0; border: 0; background: none;
    font-size: 13px; font-weight: 600; color: var(--txt-dim);
  }
  .hit-h:hover { color: var(--accent); }

  /* a phone: the areas as a strip above the page */
  @media (max-width: 720px) {
    .settings { flex-direction: column; width: 100vw; height: 100dvh; border-radius: 0; }
    nav { width: 100%; display: grid; grid-auto-flow: column; grid-auto-columns: max-content; gap: 4px; padding: 14px 12px 10px; overflow: auto hidden; scrollbar-width: none; border-bottom: 1px solid var(--line); }
    .title, .filter { grid-column: 1 / span 5; position: sticky; left: 0; width: calc(100vw - 24px); }
    .title { grid-row: 1; padding: 0 4px 8px; }
    .filter { grid-row: 2; margin: 0 0 6px; font-size: 16px; min-height: 40px; }
    .st-group, .st-spacer, .nav.defaults { display: none; }
    .nav { grid-row: 3; padding: 4px 10px 4px 4px; }
    .nav { min-height: 40px; }
    .close { position: fixed; top: 6px; right: 8px; width: 44px; height: 44px; }
    main { padding: 18px 16px 32px; }
    .row { flex-wrap: wrap; gap: 10px 16px; }
    .st-seg { justify-content: flex-start; }
    .st-seg button { padding: 8px 14px; }
  }
  /* the settings' own words are kept in lower case in one table (SettingsDialog's sections) */
  .t::first-letter, .st-name::first-letter, .label p::first-letter, .st-seg button::first-letter, h2 .w::first-letter,
  .blurb::first-letter, .st-state::first-letter { text-transform: uppercase; }
  .t, .st-name, .st-state, h2 .w { display: inline-block; }
</style>
