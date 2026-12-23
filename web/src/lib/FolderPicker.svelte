<script>
  import { modal } from "./modal.js";
  import DlgTitle from "./DlgTitle.svelte";
  import { list, shareRoot } from "./api.js";
  import Icon from "./Icon.svelte";

  // picker: { title, ok, start } — resolves via ondone(vpath | null)
  let { picker, ondone } = $props();

  // inside a share, the tree is rooted at the share itself
  // svelte-ignore state_referenced_locally
  const sr = shareRoot(picker.start || "");

  // node: { name, vpath, open, loading, err, kids: node[] | null }
  let root = $state({
    name: sr ? "share" : "/",
    vpath: sr || "/",
    open: true,
    loading: false,
    err: "",
    kids: null,
  });
  // the component is remounted for every picker, so capturing the initial
  // value is intended
  // svelte-ignore state_referenced_locally
  let chosen = $state(picker.start || sr || "/");

  async function loadKids(node) {
    node.loading = true;
    node.err = "";
    try {
      const l = await list(node.vpath, {});
      node.kids = l.dirs.map((d) => ({
        name: d.name,
        vpath: d.vpath,
        open: false,
        loading: false,
        err: "",
        kids: null,
      }));
    } catch (e) {
      node.err = e.name === "AuthError" ? "no access" : (e.message || "failed");
      node.kids = [];
    } finally {
      node.loading = false;
    }
  }

  function toggle(node) {
    node.open = !node.open;
    if (node.open && node.kids === null) loadKids(node);
  }

  function pick(node) {
    chosen = node.vpath;
    if (!node.open) toggle(node);
  }

  // expand down to the starting folder so it's visible
  async function expandTo(p) {
    p = p || "/";
    if (sr && (p + "/").startsWith(sr + "/")) p = p.slice(sr.length);
    const segs = p.split("/").filter(Boolean);
    let node = root;
    if (node.kids === null) await loadKids(node);
    node.open = true;
    for (const s of segs) {
      const kid = node.kids?.find((k) => k.name === s);
      if (!kid) break;
      if (kid.kids === null) await loadKids(kid);
      kid.open = true;
      node = kid;
    }
  }
  // svelte-ignore state_referenced_locally
  expandTo(picker.start);

  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      ondone(null);
    }
  }
</script>

{#snippet branch(node)}
  <div class="fp-node">
    <div class="fp-row" class:chosen={chosen === node.vpath}>
      <button class="fp-tgl" onclick={() => toggle(node)} aria-label="expand">
        <Icon name={node.open ? "chevron-down" : "chevron-right"} size={14} />
      </button>
      <button class="fp-name" onclick={() => pick(node)} ondblclick={() => ondone(node.vpath)}>
        <Icon name={node.open ? "folder-open" : "folder"} size={16} />
        {node.name}
      </button>
    </div>
    {#if node.open}
      <div class="fp-kids">
        {#if node.err}
          <div class="fp-err">{node.err}</div>
        {:else if node.kids}
          {#each node.kids as kid (kid.vpath)}
            {@render branch(kid)}
          {/each}
          {#if !node.kids.length && !node.loading}
            <div class="fp-empty">No subfolders</div>
          {/if}
        {/if}
      </div>
    {/if}
  </div>
{/snippet}

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) ondone(null); }}>
  <div class="dlg fp" use:modal role="dialog" aria-modal="true" aria-label={picker.title}>
    <DlgTitle icon="folder" onclose={() => ondone(null)}>{picker.title}</DlgTitle>
    <div class="fp-tree">
      {@render branch(root)}
    </div>
    <div class="fp-dest" title={chosen}>Into <b>{chosen}</b></div>
    <div class="dlg-btns">
      <button class="btn ghost" onclick={() => ondone(null)}>Cancel</button>
      <button class="btn primary" onclick={() => ondone(chosen)}>{picker.ok ? picker.ok[0].toUpperCase() + picker.ok.slice(1) : "Select"}</button>
    </div>
  </div>
</div>
