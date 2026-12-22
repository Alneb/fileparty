<script>
  import { can, canPreview, isEditable, downloadUrl, fileUrl, archiveUrl } from "./api.js";
  import { folderLink, pathUrl } from "./route.js";
  import Icon from "./Icon.svelte";

  // menu: { entry, x, y }
  let { menu, perms, navigate, onopen, onedit, onrename, onmove, oncopy, ondelete, oncut, oncopyclip, onpaste, onshare, onprops, onopentext = null, onpick = null, onreveal = null, hasClip, onclose, flash } = $props();
  // "open as text" (upstream's rc_txt): any file in the reader; up to 16 MiB, since the reader
  // loads the whole file
  const TEXT_MAX = 16 * 1024 * 1024;

  let el = $state();
  let pos = $state({ x: -9999, y: -9999 });

  // the component is remounted on every open, so capture the menu once —
  // tracking it reactively crashes mid-close when the parent nulls the prop
  // svelte-ignore state_referenced_locally
  const { entry: e, x: mx, y: my } = menu;

  // position after render so we can clamp to the viewport
  $effect(() => {
    let x = mx, y = my;
    if (el) {
      const r = el.getBoundingClientRect();
      if (x + r.width > innerWidth - 8) x = Math.max(8, innerWidth - r.width - 8);
      if (y + r.height > innerHeight - 8) y = Math.max(8, innerHeight - r.height - 8);
    }
    pos = { x, y };
  });

  function run(fn) {
    onclose();
    fn();
  }

  function open() {
    onopen(e);   // App's openEntry
  }

  async function copyLink() {
    let link;
    if (e.isDir){
      link = folderLink(e.vpath.endsWith("/") ? e.vpath : e.vpath + "/");
    }
    else {
      link = new URL(fileUrl(e.vpath), location.href).href;
    }
    try {
      await navigator.clipboard.writeText(link);
      flash?.("link copied");
    } catch {
      flash?.(link);
    }
  }

  function onKey(ev) {
    if (ev.key === "Escape") {
      ev.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} oncontextmenu={(ev) => { ev.preventDefault(); onclose(); }} onresize={onclose} />

<div class="ctx-backdrop" role="presentation" onclick={onclose} onwheel={onclose}></div>

<div class="ctx" bind:this={el} style="left:{pos.x}px;top:{pos.y}px" role="menu" tabindex="-1">
  <div class="ctx-head" title={e.name}>{e.name}</div>

  <button class="ctx-item" role="menuitem" onclick={() => run(open)}>
    <span class="ctx-ico"><Icon name={e.isDir ? "folder-open" : e.kind === "office" ? "edit" : canPreview(e) ? "eye" : "download"} /></span>
    {e.isDir ? "Open" : e.kind === "office" ? "Open in editor" : canPreview(e) ? "Preview" : "Download"}<span class="ctx-key">Enter</span>
  </button>

  {#if onpick}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onpick(e))}>
      <span class="ctx-ico"><Icon name="check" /></span>Select
    </button>
  {/if}

  {#if onreveal}
    <!-- search results only: go to where the hit lives -->
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onreveal(e))}>
      <span class="ctx-ico"><Icon name="folder-open" /></span>
      Open containing folder
    </button>
  {/if}

  <a
    class="ctx-item"
    role="menuitem"
    href={e.isDir ? pathUrl(e.vpath.endsWith("/") ? e.vpath : e.vpath + "/") : fileUrl(e.vpath)}
    target="_blank"
    rel="noopener"
    onclick={onclose}>
    <span class="ctx-ico"><Icon name="external" /></span>Open in new tab
  </a>

  {#if onopentext && !e.isDir && e.kind !== "text" && (e.sz ?? 0) <= TEXT_MAX}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onopentext(e))}>
      <span class="ctx-ico"><Icon name="edit" /></span>Open as text
    </button>
  {/if}

  {#if !e.isDir}
    <a class="ctx-item" role="menuitem" href={downloadUrl(e.vpath)} onclick={onclose}>
      <span class="ctx-ico"><Icon name="download" /></span>Download
    </a>
  {:else if can.read(perms) || can.get(perms)}
    <a class="ctx-item" role="menuitem" href={archiveUrl(e.vpath, "zip")} onclick={onclose}>
      <span class="ctx-ico"><Icon name="archive" /></span>Download as zip
    </a>
    <a class="ctx-item" role="menuitem" href={archiveUrl(e.vpath, "tar")} onclick={onclose}>
      <span class="ctx-ico"><Icon name="archive" /></span>Download as tar
    </a>
  {/if}

  <button class="ctx-item" role="menuitem" onclick={() => run(copyLink)}>
    <span class="ctx-ico"><Icon name="link" /></span>Copy link
  </button>

  {#if onshare}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onshare(e))}>
      <span class="ctx-ico"><Icon name="share" /></span>Share
    </button>
  {/if}

  {#if (can.write(perms) && !e.isDir && isEditable(e)) || can.move(perms) || can.write(perms) || can.delete(perms)}
    <div class="ctx-sep"></div>
  {/if}

  {#if can.move(perms)}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => oncut(e))}>
      <span class="ctx-ico"><Icon name="scissors" /></span>Cut<span class="ctx-key">Ctrl X</span>
    </button>
  {/if}
  {#if can.write(perms)}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => oncopyclip(e))}>
      <span class="ctx-ico"><Icon name="copy" /></span>Copy<span class="ctx-key">Ctrl C</span>
    </button>
    {#if hasClip && e.isDir}
      <button class="ctx-item" role="menuitem" onclick={() => run(() => onpaste(e.vpath))}>
        <span class="ctx-ico"><Icon name="paste" /></span>Paste into folder
      </button>
    {/if}
  {/if}

  {#if can.write(perms) && !e.isDir && isEditable(e)}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onedit(e))}>
      <span class="ctx-ico"><Icon name="edit" /></span>Edit
    </button>
  {/if}
  {#if can.move(perms)}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onrename(e))}>
      <span class="ctx-ico"><Icon name="pencil" /></span>Rename<span class="ctx-key">F2</span>
    </button>
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onmove(e))}>
      <span class="ctx-ico"><Icon name="folder-input" /></span>Move to
    </button>
  {/if}
  {#if can.write(perms)}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => oncopy(e))}>
      <span class="ctx-ico"><Icon name="copy-plus" /></span>Copy to
    </button>
  {/if}

  <div class="ctx-sep"></div>
  <button class="ctx-item" role="menuitem" onclick={() => run(() => onprops(e))}>
    <span class="ctx-ico"><Icon name="info" /></span>Properties
  </button>
  {#if can.delete(perms)}
    <div class="ctx-sep"></div>
    <button class="ctx-item danger" role="menuitem" onclick={() => run(() => ondelete(e))}>
      <span class="ctx-ico"><Icon name="trash" /></span>Delete<span class="ctx-key">Del</span>
    </button>
  {/if}
</div>
