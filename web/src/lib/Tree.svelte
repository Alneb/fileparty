<script>
  import { ownMenu } from "./settings.svelte.js";
  import { list, shareRoot } from "./api.js";
  import FolderIcon from "./FolderIcon.svelte";

  let { vpath, navigate, onmenu, tick = 0 } = $props();

  // bumped by the parent when files land on the server (e.g. during uploads)
  // so already-open folders pick up new subfolders without a manual reload
  let lastTick = 0;
  $effect(() => {
    if (tick !== lastTick) {
      lastTick = tick;
      if (root) refreshOpen(root);
      else expandTo(vpath); // first probe may have failed (e.g. before a password was entered)
    }
  });

  async function refreshOpen(node) {
    if (!node.open || node.children === null) return;
    const kids = await tryKids(node.vpath);
    if (kids) {
      const old = new Map(node.children.map((k) => [k.vpath, k]));
      node.children = kids.map((k) => old.get(k.vpath) || k);
    }
    for (const k of node.children) await refreshOpen(k);
  }

  function menu(node, ev) {
    if (!ownMenu(ev)) return;
    ev.preventDefault();
    ev.stopPropagation();
    onmenu?.({ name: node.name, vpath: node.vpath, isDir: true, kind: "dir", ext: "", sz: 0, tags: {} }, ev.clientX, ev.clientY);
  }

  // lazy-loaded tree; nodes: { name, vpath, open, children: null|[], failed }
  // root is the highest listable folder: "/" if possible, otherwise the
  // topmost listable ancestor of the current path (e.g. share visitors).
  let root = $state(null);
  let probing = false;

  function mknode(name, vp, kids = null) {
    return { name, vpath: vp, open: true, children: kids };
  }

  async function tryKids(vp) {
    try {
      const l = await list(vp, {});
      return l.dirs.map((d) => ({ name: d.name, vpath: d.vpath, open: false, children: null }));
    } catch {
      return null;
    }
  }

  async function loadKids(node) {
    if (node.loading) return;
    node.loading = true;
    const kids = await tryKids(node.vpath);
    if (kids) node.children = kids;
    else {
      node.children = node.children || [];
      node.failed = true;
    }
    node.loading = false;
  }

  function toggle(node) {
    node.open = !node.open;
    if (node.open && node.children === null) loadKids(node);
  }

  // pick the root: "/", else each ancestor of p from the top down
  async function probeRoot(p) {
    if (probing) return;
    probing = true;
    try {
      // inside a share, root the tree at the share itself — never at the
      // shares container or "/" (which would list other people's shares)
      const sr = shareRoot(p);
      const cands = sr ? [sr] : ["/"];
      let acc = sr || "";
      for (const seg of (sr ? p.slice(sr.length) : p).split("/").filter(Boolean)) {
        acc += "/" + seg;
        cands.push(acc);
      }
      for (const c of cands) {
        const kids = await tryKids(c);
        if (kids) {
          root = mknode(c === "/" ? "/" : c.split("/").pop(), c, kids);
          return;
        }
      }
      root = null;
    } finally {
      probing = false;
    }
  }

  $effect(() => {
    expandTo(vpath);
  });

  async function expandTo(p) {
    const norm = p.replace(/\/+$/, "") || "/";
    const under = (vp) => norm === vp || vp === "/" || (norm + "/").startsWith(vp + "/");
    const sr = shareRoot(norm);
    // inside a share the tree is always rooted at the share itself
    if (sr ? root?.vpath !== sr : !root || !under(root.vpath)) await probeRoot(norm);
    if (!root) return;
    let node = root;
    const rel = root.vpath === "/" ? norm : norm.slice(root.vpath.length);
    for (const seg of rel.split("/").filter(Boolean)) {
      const next = (node.children || []).find((c) => c.name === seg);
      if (!next) return;
      next.open = true;
      if (next.children === null) await loadKids(next);
      node = next;
    }
  }
</script>

{#snippet branch(node)}
  <div class="tn">
    <div class="tn-row" class:current={node.vpath === vpath.replace(/\/+$/, "") || (node.vpath === "/" && vpath === "/")}>
      <button
        class="tn-arrow"
        class:open={node.open}
        class:leaf={node.children !== null && node.children.length === 0}
        aria-label={node.open ? "collapse" : "expand"}
        onclick={() => toggle(node)}>▸</button>
      <button class="tn-name" title={node.name} onclick={() => navigate(node.vpath)} oncontextmenu={(ev) => menu(node, ev)}>
        <span class="tn-ico"><FolderIcon /></span>{node.name}
      </button>
    </div>
    {#if node.open && node.children}
      <div class="tn-kids">
        {#each node.children as kid (kid.vpath)}
          {@render branch(kid)}
        {/each}
        {#if node.children.length === 0}
          <div class="tn-empty">{node.failed ? "no access" : "no folders"}</div>
        {/if}
      </div>
    {/if}
  </div>
{/snippet}

{#if root}
  <aside class="tree" aria-label="folders">
    {@render branch(root)}
  </aside>
{/if}
