<script>
  import { modal } from "./modal.js";
  // The pop-up to add downloads: links, commands, magnets or .torrent files, the folder, and
  // what each kind can be told before it starts.
  import { onDestroy } from "svelte";
  import { checkDownload, addDownload } from "./api.js";
  import { VIA } from "./downloads.js";
  import { phone } from "./phone.svelte.js";
  import DlgTitle from "./DlgTitle.svelte";
  import Icon from "./Icon.svelte";

  let { data, dir = $bindable(""), text = $bindable(""), files = $bindable([]), flash, pickFolder, onadded, onclose } = $props();

  let name = $state("");
  let found = $state([]);
  let checking = $state(false);
  let adding = $state(false);
  let fileInput = $state(null);
  let o = $state({
    start: true, down: "",
    connections: "", referer: "", agent: "", cookie: "", user: "", password: "", headers: "", checksum: "", insecure: false,
    category: "", tags: "", up: "", ratio: "", seedtime: "", layout: "default", stop: "never",
    sequential: false, first_last: false, skip_check: false, top: false,
  });

  let qb = $derived(data?.qbittorrent);
  let isTorrent = $derived(files.length > 0 || found.some((f) => f.kind === "torrent"));
  let isLink = $derived(found.some((f) => f.kind === "file"));
  // the options shown: those of what is there; before that, and with both, one can choose
  let side = $state("link");
  let shown = $derived(isTorrent && !isLink ? "torrent" : isLink && !isTorrent ? "link" : side);
  let one = $derived(files.length + found.length === 1);
  let ready = $derived(files.length > 0 || found.some((f) => !f.error));
  let folders = $derived(qb?.folders ?? []);

  // what the text is, shown while it is typed
  let checkTimer = 0;
  let checkNo = 0;
  $effect(() => {
    const t = text;
    clearTimeout(checkTimer);
    const no = ++checkNo;
    if (!t.trim()) {
      found = [];
      checking = false;
      return;
    }
    checking = true;
    checkTimer = setTimeout(async () => {
      let f;
      try {
        f = await checkDownload(t);
      } catch (e) {
        f = [{ kind: "error", title: "", error: e.message || String(e) }];
      }
      if (no !== checkNo) return;
      found = f;
      checking = false;
    }, 250);
  });
  onDestroy(() => clearTimeout(checkTimer));

  async function take(list) {
    for (const f of list) {
      if (!/\.torrent$/i.test(f.name)) { flash?.("Only .torrent files can be added here", "error"); continue; }
      if (f.size > 16 << 20) { flash?.(`${f.name} is too large`, "error"); continue; }
      files.push(f);
    }
  }
  async function b64(f) {
    const b = new Uint8Array(await f.arrayBuffer());
    let s = "";
    for (let i = 0; i < b.length; i += 0x8000) s += String.fromCharCode(...b.subarray(i, i + 0x8000));
    return btoa(s);
  }

  const bytes = (kb) => (Number(kb) > 0 ? Math.round(Number(kb) * 1024) : null);
  const num = (v) => (v === "" || v == null ? null : Number(v));

  async function start() {
    if (adding || checking || !ready) return;
    adding = true;
    const called = one ? name.trim() : "";
    const options = {
      paused: !o.start, dl_limit: bytes(o.down), up_limit: bytes(o.up),
      category: o.category.trim(), tags: o.tags.trim(), rename: isTorrent ? called : "",
      ratio_limit: num(o.ratio), seeding_time: num(o.seedtime), layout: o.layout, stop: o.stop,
      sequential: o.sequential, first_last: o.first_last, skip_check: o.skip_check, top: o.top,
    };
    const link = {
      connections: num(o.connections), referer: o.referer, agent: o.agent, cookie: o.cookie.trim(),
      user: o.user, password: o.password, headers: o.headers, checksum: o.checksum, insecure: o.insecure,
    };
    let added = 0;
    const errors = [];
    // the text goes with the first file; each .torrent is a request of its own
    const parts = files.length ? files.map((f, i) => ({ file: f, text: i ? "" : text })) : [{ text }];
    for (const { file, text } of parts) {
      try {
        const r = await addDownload({ text, torrent: file && (await b64(file)), dir, name: isLink && called ? called : undefined, options, link });
        added += r.added;
        errors.push(...r.errors);
      } catch (e) {
        errors.push(e.message || String(e));
      }
    }
    adding = false;
    if (errors.length) flash?.(added ? `${added} added, ${errors.length} not: ${errors[0]}` : errors[0], "error");
    if (!added) return;
    text = "";
    files = [];
    onadded?.();
  }

  async function chooseDir() {
    const p = await pickFolder({ title: "Save downloads in", ok: "Save here", start: dir });
    if (p) dir = p;
  }
  // the folder picker lies over this: Esc is its own then
  const onKey = (e) => {
    if (e.key === "Escape" && document.querySelectorAll(".dlg-wrap:not(.dl-wrap)").length === 1) { e.stopPropagation(); onclose(); }
  };
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap add-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget && !text.trim() && !files.length) onclose(); }}
  ondragover={(e) => e.preventDefault()} ondrop={(e) => { e.preventDefault(); e.stopPropagation(); if (e.dataTransfer.files.length) take([...e.dataTransfer.files]); else text = e.dataTransfer.getData("text/uri-list") || e.dataTransfer.getData("text/plain") || text; }}>
  <div class="dlg dl-add" use:modal role="dialog" aria-modal="true" aria-label="add downloads">
  <form onsubmit={(e) => { e.preventDefault(); start(); }}>
    <DlgTitle icon="download" {onclose}>Add downloads</DlgTitle>

    <div class="body">
    <div class="what">
      <!-- svelte-ignore a11y_autofocus -->
      <textarea
        autofocus={!phone.on}
        rows="3"
        spellcheck="false"
        autocapitalize="off"
        aria-label="what to download"
        placeholder={qb ? "Links, magnet links or curl commands, one on each line" : "Links or curl commands, one on each line"}
        bind:value={text}
        onkeydown={(e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); start(); } }}></textarea>
      {#if qb}
        <button type="button" class="btn" title="add .torrent files (or drop them here)" onclick={() => fileInput.click()}><Icon name="file-plus" size={15} /> Choose .torrent files</button>
        <input bind:this={fileInput} type="file" multiple accept=".torrent,application/x-bittorrent" hidden onchange={(e) => { take([...e.target.files]); e.target.value = ""; }} />
      {/if}
    </div>

    {#if found.length || files.length}
      <ul class="dl-found" aria-live="polite">
        {#each files as f, i (f)}
          <li>
            <span class="dl-tag t">Torrent</span><span class="dl-ftitle">{f.name}</span>
            <button type="button" class="dl-mini" title="leave this file out" aria-label="leave this file out" onclick={() => files.splice(i, 1)}><Icon name="x" size={13} /></button>
          </li>
        {/each}
        {#each found.slice(0, 8) as f, i (i)}
          <li class:bad={!!f.error}>
            {#if f.error}
              <Icon name="warn" size={14} /><span class="dl-ftitle">{f.title ? f.title + ": " : ""}{f.error}</span>
            {:else}
              <span class="dl-tag" class:t={f.kind === "torrent"}>{f.kind === "torrent" ? "Torrent" : "Link"}</span>
              <span class="dl-ftitle" title={f.from}>{f.title}</span>
              <span class="dl-via">with {VIA[f.engine] ?? f.engine}</span>
            {/if}
          </li>
        {/each}
        {#if found.length > 8}<li class="dl-via">and {found.length - 8} more</li>{/if}
      </ul>
    {/if}

    <div class="two">
      <div class="f"><span>Save in</span>
        <button type="button" class="btn dl-dir" title="choose the folder to save in" onclick={chooseDir}><Icon name="folder" size={16} /> <span>{dir || "…"}</span></button>
      </div>
      <label class="f"><span>Name</span>
        <input class="dl-name" type="text" aria-label="file name" disabled={!one} placeholder={one ? (files[0]?.name.replace(/\.torrent$/i, "") ?? found[0]?.title ?? "") : "For one download"} bind:value={name} />
      </label>
    </div>
    {#if isTorrent && folders.length && !folders.some((f) => f === "/" || dir === f || dir.startsWith(f + "/"))}
      <div class="dl-hint">
        qBittorrent can only save in
        {#each folders as f (f)}<button type="button" class="link" onclick={() => (dir = f)}>{f}</button> {/each}
      </div>
    {/if}

    {#if qb && isTorrent === isLink}
      <div class="sides" role="group" aria-label="options for">
        <button type="button" class:on={side === "link"} aria-pressed={side === "link"} onclick={() => (side = "link")}><Icon name="link" size={15} /> Links</button>
        <button type="button" class:on={side === "torrent"} aria-pressed={side === "torrent"} onclick={() => (side = "torrent")}><Icon name="repeat" size={15} /> Torrents</button>
      </div>
    {/if}

    <div class="grid">
      {#if shown === "link"}
        <label class="f"><span>Speed limit</span><span class="u"><input type="number" min="0" inputmode="numeric" placeholder="None" aria-label="limit down" bind:value={o.down} /> KB/s</span></label>
        <label class="f"><span>Connections</span><input type="number" min="1" max="16" inputmode="numeric" placeholder="8" bind:value={o.connections} /></label>
        <label class="f"><span>User name</span><input type="text" autocomplete="off" placeholder="If the site asks for a login" bind:value={o.user} /></label>
        <label class="f"><span>Password</span><input type="password" autocomplete="new-password" bind:value={o.password} /></label>
        <label class="f"><span>Coming from (referer)</span><input type="text" placeholder="https://…" bind:value={o.referer} /></label>
        <label class="f"><span>Browser (user agent)</span><input type="text" placeholder="The tool's own" bind:value={o.agent} /></label>
        <label class="f"><span>Cookies</span><input type="text" placeholder="name=value; other=value" bind:value={o.cookie} /></label>
        <label class="f"><span>Checksum</span><input type="text" spellcheck="false" placeholder="MD5, SHA-1, SHA-256 or SHA-512" bind:value={o.checksum} /></label>
        <label class="f wide"><span>More headers</span><textarea rows="2" spellcheck="false" placeholder={"Accept-Language: en\nX-Token: …"} bind:value={o.headers}></textarea></label>
        <label class="c"><input type="checkbox" bind:checked={o.start} /> Start at once</label>
        <label class="c"><input type="checkbox" bind:checked={o.insecure} /> Accept an invalid certificate</label>
      {:else}
        <label class="f"><span>Category</span><input type="text" list="dl-cats" placeholder="None" bind:value={o.category} /></label>
        <label class="f"><span>Tags</span><input type="text" list="dl-tags" placeholder="Separated by commas" bind:value={o.tags} /></label>
        <label class="f"><span>Limit down</span><span class="u"><input type="number" min="0" inputmode="numeric" placeholder="None" bind:value={o.down} /> KB/s</span></label>
        <label class="f"><span>Limit up</span><span class="u"><input type="number" min="0" inputmode="numeric" placeholder="None" bind:value={o.up} /> KB/s</span></label>
        <label class="f"><span>Stop at ratio</span><input type="number" min="0" step="0.01" inputmode="decimal" placeholder="As set in qBittorrent" bind:value={o.ratio} /></label>
        <label class="f"><span>Stop after seeding</span><span class="u"><input type="number" min="0" inputmode="numeric" placeholder="As set in qBittorrent" bind:value={o.seedtime} /> min</span></label>
        <label class="f"><span>Folder for its files</span><select bind:value={o.layout}><option value="default">As set in qBittorrent</option><option value="original">As in the torrent</option><option value="folder">Always make one</option><option value="flat">Never make one</option></select></label>
        <label class="f"><span>Wait</span><select bind:value={o.stop}><option value="never">No</option><option value="metadata">Once its files are known</option><option value="checked">Once its files are checked</option></select></label>
        <label class="c"><input type="checkbox" bind:checked={o.start} /> Start at once</label>
        <label class="c"><input type="checkbox" bind:checked={o.top} /> First in the queue</label>
        <label class="c"><input type="checkbox" bind:checked={o.sequential} /> Download in order</label>
        <label class="c"><input type="checkbox" bind:checked={o.first_last} /> First and last pieces first</label>
        <label class="c wide" title="the files are already there and complete"><input type="checkbox" bind:checked={o.skip_check} /> Skip the check of files already there</label>
      {/if}
    </div>

    </div>
    <div class="dlg-btns">
      <button type="button" class="btn" onclick={onclose}>Cancel</button>
      <button class="btn primary" type="submit" disabled={!ready || adding || checking}>{adding ? "Adding…" : files.length + found.filter((f) => !f.error).length > 1 ? `Download ${files.length + found.filter((f) => !f.error).length}` : "Download"}</button>
    </div>
  </form>
  </div>
</div>

<style>
  /* the middle scrolls; the title and the buttons stay */
  .dl-add { display: flex; flex-direction: column; max-height: 100%; overflow: hidden; }
  .add-wrap { align-items: center; padding: 16px 0; overflow: hidden; }
  .dl-add > form { margin: 0; }
  form { display: flex; flex-direction: column; flex: 1; min-height: 0; }
  form > .body { display: flex; flex-direction: column; gap: 16px; flex: 1; min-height: 0; margin: 0; padding: 16px 20px; overflow-y: auto; overscroll-behavior: contain; }
  .body > :global(*) { flex-shrink: 0; }
  form > .dlg-btns { margin-top: 0; }
  .dl-add { width: min(94vw, 44rem); }
  .what { display: flex; flex-direction: column; align-items: flex-start; gap: 8px; }
  .what .btn, .dl-dir { height: 40px; }
  input:not([type="checkbox"]), select, textarea { width: 100%; min-width: 0; height: 40px; padding: 0 12px; border: 1px solid var(--pop-line); border-radius: var(--radius-sm); background: var(--page); color: var(--txt); font: 14.5px/1.45 var(--sans); }
  textarea { height: auto; padding: 9px 12px; resize: vertical; min-height: 44px; max-height: 40vh; }
  .what textarea { field-sizing: content; min-height: 84px; }
  input:focus, select:focus, textarea:focus { outline: 2px solid var(--accent); outline-offset: -1px; border-color: transparent; }
  input:disabled { opacity: .55; }
  .dl-found { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .dl-found li { display: flex; align-items: center; gap: 10px; min-width: 0; }
  .dl-found .bad { color: var(--err); align-items: flex-start; }
  .dl-found .bad .dl-ftitle { white-space: normal; overflow-wrap: anywhere; }
  .dl-tag { flex: none; padding: 1px 8px; border-radius: 5px; font-size: 13px; font-weight: 600; background: var(--fill); color: var(--accent-fg); }
  .dl-tag.t { background: var(--teal); color: var(--page); }
  .dl-ftitle { min-width: 0; font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-via, .dl-hint { flex: none; color: var(--txt-dim); font-size: 13.5px; }
  .dl-mini { display: grid; place-items: center; width: 30px; height: 30px; border: 0; border-radius: var(--radius-sm); background: none; color: var(--txt-dim); }
  .dl-mini:hover { background: var(--bg-hover); color: var(--txt); }
  .dl-dir { justify-content: flex-start; min-width: 0; }
  .dl-dir span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dl-dir :global(.i) { color: var(--folder); }
  .two, .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px 20px; }
  .grid { padding-top: 16px; border-top: 1px solid var(--line); }
  .f { display: flex; flex-direction: column; gap: 5px; min-width: 0; }
  .f > span:first-child { font-size: 13.5px; font-weight: 600; }
  .u { display: flex; align-items: center; gap: 8px; color: var(--txt-dim); font-size: 13.5px; }
  .wide { grid-column: 1 / -1; }
  .c { display: flex; align-items: center; gap: 10px; min-height: 28px; }
  .c input { flex: none; width: 17px; height: 17px; margin: 0; }
  .sides { display: grid; grid-template-columns: 1fr 1fr; border: 1px solid var(--pop-line); border-radius: var(--radius-sm); overflow: hidden; }
  .sides button { display: flex; align-items: center; justify-content: center; gap: 8px; height: 38px; border: 0; background: none; color: var(--txt-dim); font-size: 14.5px; font-weight: 600; }
  .sides button.on { background: var(--fill); color: var(--accent-fg); }
  @media (max-width: 720px), (max-width: 960px) and (max-height: 500px) and (pointer: coarse) {
    .add-wrap { padding: 32px 0 0; }
    .dl-add { width: 100%; }
    .two, .grid { grid-template-columns: 1fr; }
    input:not([type="checkbox"]), select, textarea { font-size: 16px; }
    .c { min-height: 36px; }
  }
</style>
