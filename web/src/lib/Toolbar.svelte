<script>
  // The folder's bar: where you are on the left, what you can do on the right. On a phone it is
  // the page's header (back, the folder's name, search, ⋯) and the ⋯ sheet holds everything;
  // uploading is in the tabs along the bottom (PhoneTabs.svelte).
  import { can, crumbs, shareRoot } from "./api.js";
  import { phone } from "./phone.svelte.js";
  import { settings } from "./settings.svelte.js";
  import Breadcrumbs from "./Breadcrumbs.svelte";
  import UploadMenu from "./UploadMenu.svelte";
  import Icon from "./Icon.svelte";
  import Menu from "./Menu.svelte";

  let {
    vpath,
    navigate,
    onmenu,
    summary = "",
    perms,
    view = $bindable(),
    showDots = $bindable(),
    sort = $bindable(),
    downloadHref,
    tarHref,
    onUpload,
    onMkdir,
    onNewFile,
    onRefresh,
    onSearch,
    onPick,
    clip, // { op, items } | null
    onPaste,
    onClearClip,
    onShareFolder,
    onUnpost,
  } = $props();

  const KEYS = [
    ["name", "Name", "name"],
    ["ts", "Changed", "date"],
    ["sz", "Size", "size"],
  ];
  let sortWord = $derived(
    sort.key.startsWith("tag:") ? sort.key.slice(4).replace(/^\./, "") : KEYS.find(([k]) => k === sort.key)?.[2] ?? sort.key,
  );

  function setSort(key) {
    sort = { key, dir: sort.key === key ? -sort.dir : 1 };
  }

  let path = $derived(crumbs(vpath));
  let atTop = $derived(path.length < 2);
  let zipOk = $derived(can.get(perms) || can.read(perms));
</script>

{#snippet sortItems()}
  {#each KEYS as [key, label] (key)}
    <button class="ctx-item" role="menuitemradio" aria-checked={sort.key === key} data-stay onclick={() => setSort(key)}>
      <span class="ctx-ico">{#if sort.key === key}<Icon name="check" />{/if}</span>{label}
      {#if sort.key === key}<span class="ctx-key">{sort.dir > 0 ? "Ascending" : "Descending"}</span>{/if}
    </button>
  {/each}
{/snippet}

{#snippet viewItems()}
  <button class="ctx-item" role="menuitemcheckbox" aria-checked={showDots} data-stay onclick={() => (showDots = !showDots)}>
    <span class="ctx-ico">{#if showDots}<Icon name="check" />{/if}</span>Show hidden files
  </button>
{/snippet}

{#snippet folderItems()}
  <button class="ctx-item" role="menuitem" title="refresh" onclick={() => onRefresh?.()}>
    <span class="ctx-ico"><Icon name="refresh" /></span>Refresh
  </button>
  {#if zipOk}
    <a class="ctx-item" role="menuitem" href={downloadHref}><span class="ctx-ico"><Icon name="archive" /></span>Download folder as zip</a>
    <a class="ctx-item" role="menuitem" href={tarHref}><span class="ctx-ico"><Icon name="archive" /></span>Download folder as tar</a>
  {/if}
  {#if onUnpost}
    <div class="ctx-sep"></div>
    <button class="ctx-item" role="menuitem" onclick={onUnpost}>
      <span class="ctx-ico"><Icon name="undo" /></span>Recent uploads
    </button>
  {/if}
{/snippet}

{#if phone.on}
  <header class="toolbar ph-head">
    {#if atTop}
      <span class="ph-pad"></span>
    {:else}
      <button class="icon-btn" title="up one folder" aria-label="up one folder" onclick={() => navigate(path[path.length - 2].vpath)}><Icon name="chevron-left" size={22} /></button>
    {/if}
    <div class="ph-title">
      <Breadcrumbs {vpath} {navigate} {onmenu} />
      <span class="count">{summary}</span>
    </div>
    <button class="icon-btn" title="search" aria-label="search" onclick={onSearch}><Icon name="search" size={20} /></button>
    <Menu wrap="more" cls="icon-btn" title="more actions" label="more actions" head={path[path.length - 1].name}>
      {#snippet button()}<Icon name="more" size={20} />{/snippet}
      {#snippet items()}
        {#if clip && can.write(perms)}
          <button class="ctx-item" role="menuitem" onclick={() => onPaste?.()}><span class="ctx-ico"><Icon name="paste" /></span>Paste {clip.items.length} item{clip.items.length === 1 ? "" : "s"} here</button>
          <button class="ctx-item" role="menuitem" onclick={() => onClearClip?.()}><span class="ctx-ico"><Icon name="x" /></span>Clear the clipboard</button>
          <div class="ctx-sep"></div>
        {/if}
        <button class="ctx-item" role="menuitem" onclick={onPick}><span class="ctx-ico"><Icon name="check" /></span>Select</button>
        <button class="ctx-item" role="menuitem" title={view === "grid" ? "list view" : "grid view"} onclick={() => (view = view === "grid" ? "list" : "grid")}>
          <span class="ctx-ico"><Icon name={view === "grid" ? "list" : "grid"} /></span>{view === "grid" ? "Show as a list" : "Show as thumbnails"}
        </button>
        {#if onShareFolder}
          <button class="ctx-item" role="menuitem" onclick={onShareFolder}><span class="ctx-ico"><Icon name="share" /></span>Share this folder</button>
        {/if}
        <div class="ctx-sep"></div>
        <div class="ctx-label">Sort by</div>
        {@render sortItems()}
        {@render viewItems()}
        <div class="ctx-sep"></div>
        {@render folderItems()}
      {/snippet}
    </Menu>
  </header>
{:else}
  <div class="toolbar">
    <Breadcrumbs {vpath} {navigate} {onmenu} />
    <div class="spacer"></div>

    {#if clip && can.write(perms)}
      <span class="clipgroup">
        <button class="btn" title="paste {clip.items.length} item{clip.items.length === 1 ? '' : 's'} here" onclick={() => onPaste?.()}>
          <Icon name="paste" /> Paste {clip.items.length}
        </button>
        <button class="btn clip-x" title="clear clipboard" aria-label="clear clipboard" onclick={() => onClearClip?.()}><Icon name="x" size={14} /></button>
      </span>
    {/if}

    <Menu wrap="sortgroup" cls="btn quiet" title="how the folder is sorted and shown">
      {#snippet button()}{#if view === "grid"}<span class="btxt">Sorted by {sortWord}</span>{/if}<span class="sort-ico" class:show={view === "list"}><Icon name="sort" /></span>{/snippet}
      {#snippet items()}
        {@render sortItems()}
        <div class="ctx-sep"></div>
        {@render viewItems()}
        <button class="ctx-item" role="menuitemcheckbox" aria-checked={settings.preview} data-stay onclick={() => (settings.preview = !settings.preview)}>
          <span class="ctx-ico">{#if settings.preview}<Icon name="check" />{/if}</span>Preview beside the list
        </button>
      {/snippet}
    </Menu>
    <div class="group" role="group" aria-label="layout">
      <button class="seg" class:active={view === "grid"} aria-pressed={view === "grid"} title="grid view" onclick={() => (view = "grid")}><Icon name="grid" /></button>
      <button class="seg" class:active={view === "list"} aria-pressed={view === "list"} title="list view" onclick={() => (view = "list")}><Icon name="list" /></button>
    </div>
    <span class="bar-line"></span>

    {#if can.write(perms)}
      <Menu wrap="newsplit" title="new folder or file">
        {#snippet button()}<Icon name="plus" /> <span class="btxt">New</span>{/snippet}
        {#snippet items()}
          <button class="ctx-item" role="menuitem" title="new folder" onclick={() => onMkdir?.()}><span class="ctx-ico"><Icon name="folder-plus" /></span>New folder</button>
          <button class="ctx-item" role="menuitem" title="create a markdown file and edit it" onclick={() => onNewFile?.()}><span class="ctx-ico"><Icon name="file-plus" /></span>New file</button>
        {/snippet}
      </Menu>
    {/if}
    {#if onShareFolder}
      <button class="btn" title="share this folder" onclick={() => onShareFolder()}><Icon name="share" /> <span class="btxt">Share</span></button>
    {/if}
    <Menu wrap="more" cls="seg solo" title="more actions" label="more actions">
      {#snippet button()}<Icon name="more" />{/snippet}
      {#snippet items()}{@render folderItems()}{/snippet}
    </Menu>
    {#if can.write(perms)}
      <UploadMenu {onUpload} />
    {/if}
  </div>
{/if}
