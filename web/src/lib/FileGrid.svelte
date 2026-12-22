<script>
  import { ownMenu } from "./settings.svelte.js";
  // a name in two parts: a long one is cut in the middle ("IMG_2023…3451.jpg"), so its number and
  // its extension stay readable (app.css .card .name)
  const TAIL = 9;
  const head = (n) => (n.length > TAIL + 4 ? n.slice(0, -TAIL) : n);
  const tail = (n) => (n.length > TAIL + 4 ? n.slice(-TAIL) : "");
  import { phone } from "./phone.svelte.js";
  import { nowPlaying } from "./player.svelte.js";
  import { STEP, nearEnd, folderOf } from "./progressive.js";
  import { downloadUrl, hasThumb, humanSize, canPreview, folderSummary } from "./api.js";
  import Thumb from "./Thumb.svelte";
  import FileIcon from "./FileIcon.svelte";
  import Icon from "./Icon.svelte";

  // the track the player bar is playing, marked in the listing
  let nowV = $derived(nowPlaying()?.vpath);
  let { entries, selected, onselect, navigate, onopen, onmenu, cursorV = null, dragPayload, ondropmove, picking = false } = $props();

  // a big folder is drawn STEP entries at a time (progressive.js): `limit` grows as the end
  // nears, starts again in a new folder, and always covers the keyboard cursor
  let limit = $state(STEP);
  let limitFolder = "";
  $effect.pre(() => {
    const f = folderOf(entries);
    if (f !== limitFolder) {
      limitFolder = f;
      limit = STEP;
    }
  });
  $effect.pre(() => {
    if (!cursorV) return;
    const i = entries.findIndex((x) => x.vpath === cursorV);
    if (i >= limit) limit = i + STEP;
  });
  let shown = $derived(entries.length > limit ? entries.slice(0, limit) : entries);

  // mostly pictures: a phone shows them edge to edge without names (app.css .photos)
  let photos = $derived.by(() => {
    const files = entries.filter((e) => !e.isDir);
    return files.length > 2 && files.filter((e) => e.kind === "image" || e.kind === "video").length > files.length * 0.7;
  });
  // folders are squares among the others; only above a phone's edge-to-edge pictures they are a
  // block of their own, because those have no names
  let firstFile = $derived(shown.findIndex((e) => !e.isDir));
  let split = $derived(!phone.on || !photos ? 0 : firstFile < 0 ? shown.length : shown.slice(firstFile).some((e) => e.isDir) ? 0 : firstFile);
  let groups = $derived([shown.slice(0, split), shown.slice(split)]);

  let dropTarget = $state(null);

  // keep the keyboard cursor in view
  function keepVisible(node, isCur) {
    // twice: cards off the screen have an estimated height until they come near it (app.css
    // .card), so after a long jump (End) the first scroll can land a little off
    const show = () => {
      node.scrollIntoView({ block: "nearest" });
      requestAnimationFrame(() => requestAnimationFrame(() => {
        if (node.isConnected && node.classList.contains("cursor")) node.scrollIntoView({ block: "nearest" });
      }));
    };
    if (isCur) show();
    return {
      update(v) {
        if (v) show();
      },
    };
  }

  function activate(ev, e) {
    if (picking || ev.ctrlKey || ev.metaKey || ev.shiftKey) return onselect(e, ev);
    onopen(e);   // App's openEntry: the one place that decides how a file opens
  }

  const MIME = "application/x-cpp-items";
  function dragstart(ev, e) {
    ev.dataTransfer.setData(MIME, dragPayload(e));
    ev.dataTransfer.effectAllowed = "copyMove";
  }
  function dragover(ev, e) {
    if (!e.isDir || !ev.dataTransfer.types.includes(MIME)) return;
    ev.preventDefault();
    ev.stopPropagation();
    ev.dataTransfer.dropEffect = "move";
    dropTarget = e.vpath;
  }
  function drop(ev, e) {
    if (!e.isDir) return;
    const data = ev.dataTransfer.getData(MIME);
    if (!data) return;
    ev.preventDefault();
    ev.stopPropagation();
    dropTarget = null;
    try {
      ondropmove(e.vpath, JSON.parse(data));
    } catch {}
  }
</script>

{#each groups as group, g}{#if group.length}
<div class="grid" class:photos={g === 1 && photos} class:picking={picking}>
  {#each group as e (e.vpath)}
    <div
      class="card"
      class:dir={e.isDir}
      class:selected={selected.has(e.vpath)}
      class:now-playing={nowV === e.vpath}
      class:droptarget={dropTarget === e.vpath}
      class:cursor={cursorV === e.vpath}
      use:keepVisible={cursorV === e.vpath}
      role="button"
      tabindex="0"
      draggable="true"
      ondragstart={(ev) => dragstart(ev, e)}
      ondragover={(ev) => dragover(ev, e)}
      ondragleave={() => { if (dropTarget === e.vpath) dropTarget = null; }}
      ondrop={(ev) => drop(ev, e)}
      onclick={(ev) => activate(ev, e)}
      oncontextmenu={(ev) => { if (!ownMenu(ev)) return; ev.preventDefault(); ev.stopPropagation(); onmenu(e, ev.clientX, ev.clientY); }}
      onkeydown={(ev) => (ev.key === "Enter" || ev.key === " ") && (ev.preventDefault(), activate(ev, e))}>
      <div class="thumb">
        {#if e.isDir}
          <Thumb entry={e} />
        {:else if hasThumb(e)}
          <Thumb entry={e} />
          {#if e.kind === "video"}<span class="play"><Icon name="play" size={14} /></span>{/if}
          {#if e.kind === "comic"}<span class="badge">CBZ</span>{/if}
        {:else}
          <FileIcon kind={e.kind} ext={e.ext} />
        {/if}
      </div>
      <div class="meta">
        <span class="name" title={e.name}><span class="nm-a">{head(e.name)}</span><span class="nm-b">{tail(e.name)}</span></span>
        {#if e.isDir}
          <span class="sub">{folderSummary(e)}</span>
        {:else}
          <span class="sub">{humanSize(e.sz)}</span>
        {/if}
      </div>

      <button
        class="sel"
        class:on={selected.has(e.vpath)}
        title="select"
        aria-label="select {e.name}"
        onclick={(ev) => { ev.stopPropagation(); onselect(e, ev); }}><Icon name="check" size={14} /></button>

      <button
        class="corner menu-btn"
        title="more actions"
        aria-label="actions for {e.name}"
        onclick={(ev) => {
          ev.stopPropagation();
          const r = ev.currentTarget.getBoundingClientRect();
          onmenu(e, r.left, r.bottom + 4);
        }}><Icon name="more" size={14} /></button>
    </div>
  {/each}
</div>
{/if}{/each}
{#if shown.length < entries.length}
  <div class="more-rows" use:nearEnd={() => (limit += STEP)}>showing {shown.length} of {entries.length}…</div>
{/if}
