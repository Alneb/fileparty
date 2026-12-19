<script>
  import { keepOnScreen } from "./onscreen.js";
  import { can } from "./api.js";
  import Icon from "./Icon.svelte";

  let {
    perms,
    view = $bindable(),
    showDots = $bindable(),
    sort = $bindable(),
    count,
    downloadHref,
    tarHref,
    onUpload,
    onMkdir,
    onNewFile,
    onRefresh,
    onSettings,
    clip, // { op, items } | null
    onPaste,
    onClearClip,
    onShareFolder,
    onUnpost,
  } = $props();

  let fileInput = $state();
  let dirInput = $state();
  let more = $state(false);
  let upMenu = $state(false);

  const sortKeys = [
    { key: "name", label: "name" },
    { key: "ts", label: "date" },
    { key: "sz", label: "size" },
  ];

  function setSort(key) {
    if (sort.key === key) sort = { key, dir: -sort.dir };
    else sort = { key, dir: 1 };
  }

  function pick(e) {
    onUpload?.(e.currentTarget.files);
    e.currentTarget.value = "";
  }

  // Esc closes the open pop-up (upload / more actions), as it does every other menu; it used to
  // stay open, its backdrop swallowing the next click
  function onKey(e) {
    if (e.key !== "Escape" || !(more || upMenu)) return;
    e.stopPropagation();
    more = false;
    upMenu = false;
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="toolbar">
  <div class="group">
    <button
      class="seg"
      class:active={view === "grid"}
      title="grid view"
      onclick={() => (view = "grid")}><Icon name="grid" /></button>
    <button
      class="seg"
      class:active={view === "list"}
      title="list view"
      onclick={() => (view = "list")}><Icon name="list" /></button>
  </div>

  <div class="group sortgroup">
    <span class="lbl">sort</span>
    {#each sortKeys as s}
      <button
        class="chip"
        class:active={sort.key === s.key}
        onclick={() => setSort(s.key)}>
        {s.label}<span class="chip-dir">{sort.key === s.key ? (sort.dir > 0 ? "↑" : "↓") : ""}</span>
      </button>
    {/each}
  </div>

  <label class="dots">
    <input type="checkbox" bind:checked={showDots} />
    <span>hidden</span>
  </label>

  <span class="count">{count} item{count === 1 ? "" : "s"}</span>

  <button class="seg solo" title="refresh" onclick={() => onRefresh?.()}><Icon name="refresh" /></button>
  <button class="seg solo" title="settings (this browser)" onclick={() => onSettings?.()}><Icon name="settings" /></button>

  <div class="spacer"></div>

  {#if can.write(perms)}
    {#if clip}
      <span class="clipgroup">
        <button class="btn" title="paste {clip.items.length} item{clip.items.length === 1 ? '' : 's'} here" onclick={() => onPaste?.()}>
          <Icon name="paste" /> paste ({clip.items.length})
        </button>
        <button class="btn clip-x" title="clear clipboard" onclick={() => onClearClip?.()}><Icon name="x" size={13} /></button>
      </span>
    {/if}
    <button class="btn" title="new folder" onclick={() => onMkdir?.()}><Icon name="folder-plus" /> <span class="btxt">new folder</span></button>
    <button class="btn" title="create a markdown file and edit it" onclick={() => onNewFile?.()}><Icon name="file-plus" /> <span class="btxt">new file</span></button>
    <input
      type="file"
      multiple
      bind:this={fileInput}
      style="display:none"
      onchange={pick}
    />
    <input
      type="file"
      webkitdirectory
      bind:this={dirInput}
      style="display:none"
      onchange={pick}
    />
    <div class="upsplit">
      <button class="btn primary" class:active={upMenu} onclick={() => (upMenu = !upMenu)}>
        <Icon name="upload" /> <span class="btxt">upload</span>
      </button>
      {#if upMenu}
        <div class="ctx-backdrop" role="presentation" onclick={() => (upMenu = false)}></div>
        <div class="ctx more-pop" role="menu" tabindex="-1" use:keepOnScreen>
          <button class="ctx-item" role="menuitem" onclick={() => { upMenu = false; fileInput.click(); }}>
            <span class="ctx-ico"><Icon name="upload" /></span>upload files…
          </button>
          <button class="ctx-item" role="menuitem" onclick={() => { upMenu = false; dirInput.click(); }}>
            <span class="ctx-ico"><Icon name="folder" /></span>upload a folder…
          </button>
        </div>
      {/if}
    </div>
  {/if}

  {#if onShareFolder}
    <button class="btn" title="share this folder" onclick={() => onShareFolder()}>
      <Icon name="share" /> <span class="btxt">share</span>
    </button>
  {/if}

  {#if can.get(perms) || can.read(perms)}
    <div class="more">
      <button class="seg solo" class:active={more} title="more actions" onclick={() => (more = !more)}><Icon name="more" /></button>
      {#if more}
        <div class="ctx-backdrop" role="presentation" onclick={() => (more = false)}></div>
        <div class="ctx more-pop" role="menu" tabindex="-1" use:keepOnScreen>
          <a class="ctx-item" role="menuitem" href={downloadHref} onclick={() => (more = false)}>
            <span class="ctx-ico"><Icon name="archive" /></span>download folder as zip
          </a>
          <a class="ctx-item" role="menuitem" href={tarHref} onclick={() => (more = false)}>
            <span class="ctx-ico"><Icon name="archive" /></span>download folder as tar
          </a>
          {#if onUnpost}
            <div class="ctx-sep"></div>
            <button class="ctx-item" role="menuitem" onclick={() => { more = false; onUnpost(); }}>
              <span class="ctx-ico"><Icon name="undo" /></span>recent uploads (unpost)
            </button>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</div>
