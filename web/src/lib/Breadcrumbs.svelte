<script>
  import { ownMenu } from "./settings.svelte.js";
  import { crumbs } from "./api.js";
  import { pathUrl } from "./route.js";
  let { vpath, navigate, onmenu } = $props();
  let all = $derived(crumbs(vpath));
  // a deep folder: the top, "…" (the folder it stands for is its link), and the last three
  let items = $derived(all.length > 5 ? [all[0], { ...all[all.length - 4], short: true }, ...all.slice(-3)] : all);

  function menu(c, ev) {
    if (!onmenu) return;
    if (!ownMenu(ev)) return;
    ev.preventDefault();
    ev.stopPropagation();
    onmenu({ name: c.name, vpath: c.vpath, isDir: true, kind: "dir", ext: "", sz: 0, tags: {} }, ev.clientX, ev.clientY);
  }
</script>

<nav class="crumbs" aria-label="breadcrumb">
  {#each items as c, i}
    {#if i > 0}<span class="sep">/</span>{/if}
    {#if i === items.length - 1}
      <!-- right-click only; not keyboard-interactive on purpose -->
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <span class="crumb current" aria-current="page" oncontextmenu={(ev) => menu(c, ev)}>{c.name}</span>
    {:else}
      <a
        class="crumb"
        href={pathUrl(c.vpath)}
        onclick={(ev) => { if (!ev.ctrlKey && !ev.metaKey && !ev.shiftKey) { ev.preventDefault(); navigate(c.vpath); } }}
        title={c.short ? c.vpath : undefined}
        oncontextmenu={(ev) => menu(c, ev)}>{c.short ? "…" : c.name}</a>
    {/if}
  {/each}
</nav>
