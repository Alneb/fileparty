<script>
  import { nowPlaying } from "./player.svelte.js";
  import { STEP, nearEnd, folderOf } from "./progressive.js";
  import { fmtTs, ownMenu } from "./settings.svelte.js";
  import { downloadUrl, humanSize, hasThumb, canPreview, folderCount, folderSummary, kindName } from "./api.js";
  import { phone } from "./phone.svelte.js";
  import Thumb from "./Thumb.svelte";
  import FileIcon from "./FileIcon.svelte";
  import Icon from "./Icon.svelte";
  import { tagLabel, tagText, hiddenCols, saveHiddenCols, NOT_COLUMNS } from "./tagcols.js";

  // the track the player bar is playing, marked in the listing
  let nowV = $derived(nowPlaying()?.vpath);
  let { entries, selected, onselect, navigate, sort, onsort, onopen, onmenu, cursorV = null, dragPayload, ondropmove, taglist = [], picking = false } = $props();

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

  // tag columns: the folder's tag keys minus the ones hidden here (× in the header)
  let hidden = $state(hiddenCols());
  let tagkeys = $derived(taglist.filter((k) => !NOT_COLUMNS.includes(k)));
  let cols = $derived(tagkeys.filter((k) => !hidden.includes(k)));
  function hide(k, ev) {
    ev.stopPropagation();
    hidden = [...hidden, k];
    saveHiddenCols(hidden);
  }
  function showAll() {
    hidden = [];
    saveHiddenCols(hidden);
  }

  let dropTarget = $state(null);

  // keep the keyboard cursor in view
  function keepVisible(node, isCur) {
    if (isCur) node.scrollIntoView({ block: "nearest" });
    return {
      update(v) {
        if (v) node.scrollIntoView({ block: "nearest" });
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

  function head(key) {
    if (sort.key === key) onsort({ key, dir: -sort.dir });
    else onsort({ key, dir: 1 });
  }
  const arrow = (key) => (sort.key === key ? (sort.dir > 0 ? " ↑" : " ↓") : "");
</script>

<table class="list" class:fixed={!cols.length || phone.on} class:picking>
  <thead>
    <tr>
      <th class="c-sel"></th>
      <th class="c-icon"></th>
      <th class="c-name sortable" onclick={() => head("name")}>Name{arrow("name")}</th>
      <th class="c-kind">Kind</th>
      <th class="c-size sortable" onclick={() => head("sz")}>Size{arrow("sz")}</th>
      <th class="c-date sortable" onclick={() => head("ts")}>Changed{arrow("ts")}</th>
      {#each cols as k}
        <th class="c-tag sortable" onclick={() => head("tag:" + k)}>
          {tagLabel(k)}{arrow("tag:" + k)}<button class="c-hide" title="hide this column" aria-label="hide {tagLabel(k)}" onclick={(ev) => hide(k, ev)}>×</button>
        </th>
      {/each}
      <th class="c-menu">
        {#if tagkeys.some((k) => hidden.includes(k))}
          <button class="c-showall" title="show the hidden tag columns" onclick={showAll}>+{tagkeys.filter((k) => hidden.includes(k)).length}</button>
        {/if}
      </th>
    </tr>
  </thead>
  <tbody>
    {#each shown as e (e.vpath)}
      <tr
        class:dir={e.isDir}
        class:selected={selected.has(e.vpath)}
        class:now-playing={nowV === e.vpath}
        class:droptarget={dropTarget === e.vpath}
        class:cursor={cursorV === e.vpath}
        use:keepVisible={cursorV === e.vpath}
        draggable="true"
        ondragstart={(ev) => dragstart(ev, e)}
        ondragover={(ev) => dragover(ev, e)}
        ondragleave={() => { if (dropTarget === e.vpath) dropTarget = null; }}
        ondrop={(ev) => drop(ev, e)}
        onclick={(ev) => onselect(e, ev)}
        oncontextmenu={(ev) => { if (!ownMenu(ev)) return; ev.preventDefault(); ev.stopPropagation(); onmenu(e, ev.clientX, ev.clientY); }}>
        <td class="c-sel">
          <input
            type="checkbox"
            checked={selected.has(e.vpath)}
            aria-label="select {e.name}"
            onclick={(ev) => { ev.stopPropagation(); onselect(e, ev); }} />
        </td>
        <!-- the thumbnail opens, like the name (a tap on a phone's photo selected the row) -->
        <td class="c-icon" onclick={(ev) => { ev.stopPropagation(); activate(ev, e); }}>
          {#if e.isDir}
            <Thumb entry={e} small />
          {:else if hasThumb(e)}
            <Thumb entry={e} small />
          {:else}
            <FileIcon kind={e.kind} ext={e.ext} small />
          {/if}
        </td>
        <td class="c-name" onclick={(ev) => { ev.stopPropagation(); activate(ev, e); }}>
          <button class="name namebtn" title={e.name} onclick={(ev) => { ev.stopPropagation(); activate(ev, e); }}>{e.name}</button>
          {#if phone.on}<span class="row-sub">{[e.isDir ? folderSummary(e) : humanSize(e.sz), e.ts ? fmtTs(e.ts).slice(0, 10) : ""].filter(Boolean).join(" · ")}</span>{/if}
        </td>
        <td class="c-kind">{kindName(e)}</td>
        <td class="c-size" title={e.isDir ? folderCount(e) : ""}>{e.isDir ? (e.tags?.[".files"] != null ? humanSize(e.sz) : "") : humanSize(e.sz)}</td>
        <td class="c-date">{e.ts ? fmtTs(e.ts) : e.dt || ""}</td>
        {#each cols as k}
          <td class="c-tag">{tagText(k, e.tags?.[k])}</td>
        {/each}
        <td class="c-menu">
          <button
            class="menu-btn"
            title="more actions"
            aria-label="actions for {e.name}"
            onclick={(ev) => {
              ev.stopPropagation();
              const r = ev.currentTarget.getBoundingClientRect();
              onmenu(e, r.left, r.bottom + 4);
            }}><Icon name="more" size={14} /></button>
        </td>
      </tr>
    {/each}
  </tbody>
</table>
{#if shown.length < entries.length}
  <div class="more-rows" use:nearEnd={() => (limit += STEP)}>showing {shown.length} of {entries.length}…</div>
{/if}
