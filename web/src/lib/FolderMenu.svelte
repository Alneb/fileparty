<script>
  import { can, archiveUrl } from "./api.js";
  import Icon from "./Icon.svelte";

  // menu: { x, y }
  let {
    menu, perms, vpath, hasClip,
    onpaste, onnewfolder, onnewfile, onupload, onuploaddir,
    onrefresh, onshareFolder, onplaylist, onprops, ontoggleview, ontoggledots,
    showDots, view,
    onclose,
  } = $props();

  // svelte-ignore state_referenced_locally
  const mx = menu.x, my = menu.y;
  let el = $state();
  // start at the click point so the menu is visible while the $effect below
  // refines the position to keep it inside the viewport (previously started
  // at -9999/-9999 which left it invisible until the next reactive pass)
  let pos = $state({ x: mx, y: my });

  $effect(() => {
    if (!el) return;
    const r = el.getBoundingClientRect();
    let x = mx, y = my;
    if (x + r.width > innerWidth - 8) x = Math.max(8, innerWidth - r.width - 8);
    if (y + r.height > innerHeight - 8) y = Math.max(8, innerHeight - r.height - 8);
    if (x !== pos.x || y !== pos.y) pos = { x, y };
  });

  function run(fn) {
    onclose();
    fn?.();
  }

  function onKey(ev) {
    if (ev.key === "Escape") {
      ev.stopPropagation();
      onclose();
    }
  }

</script>

<svelte:window onkeydown={onKey} onresize={onclose} />

<div class="ctx-backdrop" role="presentation" onclick={onclose} onwheel={onclose}></div>

<div class="ctx" bind:this={el} style="left:{pos.x}px;top:{pos.y}px" role="menu" tabindex="-1">
  <div class="ctx-head" title={vpath}>{vpath}</div>

  {#if can.write(perms) && hasClip}
    <button class="ctx-item" role="menuitem" onclick={() => run(() => onpaste(vpath))}>
      <span class="ctx-ico"><Icon name="paste" /></span>paste
    </button>
  {/if}

  {#if can.write(perms)}
    <button class="ctx-item" role="menuitem" onclick={() => run(onnewfolder)}>
      <span class="ctx-ico"><Icon name="folder-plus" /></span>new folder
    </button>
    <button class="ctx-item" role="menuitem" onclick={() => run(onnewfile)}>
      <span class="ctx-ico"><Icon name="file-plus" /></span>new file
    </button>
    <button class="ctx-item" role="menuitem" onclick={() => run(onupload)}>
      <span class="ctx-ico"><Icon name="upload" /></span>upload files…
    </button>
    <button class="ctx-item" role="menuitem" onclick={() => run(onuploaddir)}>
      <span class="ctx-ico"><Icon name="upload" /></span>upload folder…
    </button>
  {/if}

  {#if can.read(perms) || can.get(perms)}
    <div class="ctx-sep"></div>
    <a class="ctx-item" role="menuitem" href={archiveUrl(vpath, "zip")} onclick={onclose}>
      <span class="ctx-ico"><Icon name="archive" /></span>download as zip
    </a>
    <a class="ctx-item" role="menuitem" href={archiveUrl(vpath, "tar")} onclick={onclose}>
      <span class="ctx-ico"><Icon name="archive" /></span>download as tar
    </a>
  {/if}

  {#if onshareFolder}
    <button class="ctx-item" role="menuitem" onclick={() => run(onshareFolder)}>
      <span class="ctx-ico"><Icon name="share" /></span>share this folder…
    </button>
  {/if}

  {#if onplaylist}
    <button class="ctx-item" role="menuitem" title="save an .m3u of every audio/video in this folder and copy its URL (curl-able; works with mpv, vlc)" onclick={() => run(onplaylist)}>
      <span class="ctx-ico"><Icon name="music" /></span>save playlist (.m3u)
    </button>
  {/if}

  <div class="ctx-sep"></div>
  <button class="ctx-item" role="menuitem" onclick={() => run(ontoggleview)}>
    <span class="ctx-ico"><Icon name={view === "grid" ? "list" : "grid"} /></span>
    {view === "grid" ? "list view" : "grid view"}
  </button>
  <button class="ctx-item" role="menuitem" onclick={() => run(ontoggledots)}>
    <span class="ctx-ico"><Icon name={showDots ? "eye-off" : "eye"} /></span>
    {showDots ? "hide hidden files" : "show hidden files"}
  </button>
  <button class="ctx-item" role="menuitem" onclick={() => run(onrefresh)}>
    <span class="ctx-ico"><Icon name="refresh" /></span>refresh
  </button>

  <div class="ctx-sep"></div>
  <button class="ctx-item" role="menuitem" onclick={() => run(() => onprops({ name: vpath.replace(/\/+$/, "").split("/").pop() || "/", vpath: vpath.replace(/\/+$/, "") || "/", isDir: true }))}>
    <span class="ctx-ico"><Icon name="info" /></span>properties
  </button>
</div>
