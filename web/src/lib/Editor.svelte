<script>
  import { modal } from "./modal.js";
  import DlgTitle from "./DlgTitle.svelte";
  import { readText, saveText, uploadFile } from "./api.js";
  import { fileStamp } from "./settings.svelte.js";
  import { renderMarkdown } from "./md.js";
  import { tick } from "svelte";
  import { hasAnsi, ansiToHtml } from "./ansi.js";
  import Icon from "./Icon.svelte";

  // entry: text file. onclose(saved:boolean)
  // viewer: open as a read-only reader; canEdit shows the "edit" button there
  let { entry, onclose, viewer = false, canEdit = true } = $props();

  let text = $state("");
  let original = $state("");
  // The editor works in "\n" (a textarea turns "\r\n" into "\n" anyway); a file that used
  // "\r\n" gets it back when saved, so a save never changes a file's line endings.
  let crlf = false;
  let bom = false; // the mark some Windows programs need at the start is kept too
  let old = $state(""); // the encoding, when it is not UTF-8: a save makes it that
  let locked = $state(true); // nothing to save over: not loaded (an empty box would have replaced the file), or no text
  const lf = (t) => t.replace(/\r\n/g, "\n");
  const onDisk = (t) => (bom ? "\uFEFF" : "") + (crlf ? t.replace(/\n/g, "\r\n") : t);
  let loading = $state(true);
  let saving = $state(false);
  let error = $state("");
  let isMd = $derived(entry.ext === "md");
  // svelte-ignore state_referenced_locally -- intentional: initial mode per open
  let editing = $state(!viewer);
  // svelte-ignore state_referenced_locally -- intentional: md preview starts on, user can toggle.
  // Not on a phone: two columns of ~170 px each were too narrow to read or write in (and,
  // toggled on there, the two stack instead: app.css .ed-body.split)
  let preview = $state(entry.ext === "md" && (typeof innerWidth !== "number" || innerWidth >= 700));

  let dirty = $derived(text !== original);

  // leaving the page (reload, closing the tab, the browser's back past the app) with unsaved
  // changes asks first; it used to drop them without a word. Esc and close have their own ask.
  $effect(() => {
    if (!dirty || !editing) return;
    const ask = (ev) => {
      ev.preventDefault();
      ev.returnValue = ""; // older browsers need it set
    };
    addEventListener("beforeunload", ask);
    return () => removeEventListener("beforeunload", ask);
  });

  // read view rendering: ansi colors for logs, syntax highlighting for code.
  // highlight.js is heavy, so it's a lazy chunk loaded on first use.
  let hljs = $state(null);
  import("highlight.js/lib/common").then((m) => (hljs = m.default));

  const HL_MAX = 300_000;
  let useAnsi = $derived(!editing && shownText.length <= HL_MAX && hasAnsi(shownText));
  // skip syntax highlight when a filter is on; line-based hl is meaningless
  // once we've dropped context lines
  let hl = $derived.by(() => {
    if (!hljs || editing || isMd || useAnsi || !shownText || shownText.length > HL_MAX || filterRegex) return null;
    try {
      if (entry.ext && hljs.getLanguage(entry.ext)) return hljs.highlight(shownText, { language: entry.ext }).value;
      const auto = hljs.highlightAuto(shownText);
      return auto.relevance >= 5 ? auto.value : null;
    } catch {
      return null;
    }
  });

  // grep-style filter applied before render in read mode (and in follow);
  // editing mode shows the raw textarea unaffected
  let filter = $state("");
  let filterRe = $state(false); // regex mode
  let filterIv = $state(false); // invert: keep lines that DON'T match
  let filterCi = $state(true); // case-insensitive
  let filterEl = $state();
  let filterCompiled = $derived.by(() => {
    if (!filter) return { re: null, err: "" };
    try {
      if (filterRe) return { re: new RegExp(filter, filterCi ? "i" : ""), err: "" };
      const esc = filter.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      return { re: new RegExp(esc, filterCi ? "i" : ""), err: "" };
    } catch (e) {
      return { re: null, err: e.message };
    }
  });
  let filterRegex = $derived(filterCompiled.re);
  let filterErr = $derived(filterCompiled.err);
  let shownText = $derived.by(() => {
    if (!filterRegex) return text;
    const out = [];
    for (const ln of text.split("\n")) {
      const hit = filterRegex.test(ln);
      if (hit !== filterIv) out.push(ln);
    }
    return out.join("\n");
  });
  let filterHits = $derived.by(() => {
    if (!filterRegex || !text) return 0;
    let n = 0;
    for (const ln of text.split("\n")) {
      const hit = filterRegex.test(ln);
      if (hit !== filterIv) n++;
    }
    return n;
  });
  let totalLines = $derived(text ? text.split("\n").length : 0);

  // follow mode: poll the file and stick to the bottom (tail -f for logs).
  // each poll fetch is bound to an AbortController whose signal flips on
  // cleanup so closing the editor mid-fetch actually closes the socket.
  let follow = $state(false);
  let readEl = $state();
  $effect(() => {
    if (!follow || editing) return;
    const ac = new AbortController();
    const timer = setInterval(async () => {
      try {
        const t = lf((await readText(entry.vpath, { signal: ac.signal })).text);
        if (t !== text) {
          text = t;
          original = t;
          await tick();
          readEl?.scrollTo(0, readEl.scrollHeight);
        }
      } catch {}
    }, 2000);
    readEl?.scrollTo(0, readEl.scrollHeight);
    return () => {
      clearInterval(timer);
      ac.abort();
    };
  });

  // initial load — abort if the editor is closed before the bytes arrive
  $effect(() => {
    const ac = new AbortController();
    (async () => {
      try {
        const f = await readText(entry.vpath, { signal: ac.signal });
        crlf = f.text.split("\r\n").length * 2 > f.text.split("\n").length + 1; // most of its lines
        bom = f.bom;
        old = f.encoding === "utf-8" ? "" : f.encoding;
        text = lf(f.text);
        original = text;
        locked = f.binary;
        if (f.binary) error = "This is not a text file: it can be looked at here, not changed.";
      } catch (e) {
        if (e.name !== "AbortError") error = e.message || String(e);
      } finally {
        loading = false;
      }
    })();
    return () => ac.abort();
  });

  // Saving checks first that nobody changed the file since it was opened (another device, a
  // sync, another tab): or the last save would simply win, and the other edit was
  // lost without a word. On a change the conflict dialog offers: keep editing, save mine as a
  // copy beside it, or replace theirs.
  let conflict = $state(false);
  async function save(force = false) {
    saving = true;
    error = "";
    try {
      if (force !== true) {
        const now = await readText(entry.vpath).catch(() => null); // gone or unreadable: nothing to lose
        if (now && lf(now.text) !== original) {
          conflict = true;
          askClose = false;
          return;
        }
      }
      conflict = false;
      await saveText(entry.vpath, onDisk(text));
      original = text;
      onclose(true);
    } catch (e) {
      error = e.message || String(e);
      askClose = false; // surface the error instead of the prompt
    } finally {
      saving = false;
    }
  }

  /// The edited text as a new file beside the original ("name (conflict 2026-11-21 19-30).md"),
  /// leaving the server's version as it is.
  async function saveCopy() {
    saving = true;
    error = "";
    try {
      const dot = entry.name.lastIndexOf(".");
      const base = dot > 0 ? entry.name.slice(0, dot) : entry.name;
      const ext = dot > 0 ? entry.name.slice(dot) : "";
      const name = `${base} (conflict ${fileStamp(new Date(), false)})${ext}`;
      const dir = entry.vpath.slice(0, entry.vpath.lastIndexOf("/") + 1);
      await uploadFile(dir, new File([onDisk(text)], name, { type: "text/plain" }));
      original = text;
      conflict = false;
      onclose(true, `saved as “${name}”; “${entry.name}” keeps the other version`);
    } catch (e) {
      error = e.message || String(e);
      conflict = false;
    } finally {
      saving = false;
    }
  }

  let askClose = $state(false);
  // also the app's, for Back (layers.js): asks first when there are unsaved changes
  export function tryClose() {
    if (dirty) askClose = true;
    else onclose(false);
  }
  // explicit "leave the editor entirely" — used by the cancel button so it
  // never gets reinterpreted as "drop back to read mode"
  function cancelEdit() {
    if (dirty) askClose = true;
    else onclose(false);
  }

  function onKey(e) {
    if (e.key === "Escape") {
      if (conflict) conflict = false;
      else if (askClose) askClose = false;
      else tryClose();
    }
    else if (editing && (e.ctrlKey || e.metaKey) && e.key === "s") {
      e.preventDefault();
      if (dirty && !saving) save();
    }
    else if (!editing && e.key === "/" && !e.target.closest("input,textarea")) {
      e.preventDefault();
      filterEl?.focus();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="editor-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) tryClose(); }}>
  <div class="editor">
    <div class="editor-top">
      <span class="ed-title"><Icon name={editing ? "edit" : "eye"} size={14} /> {entry.name}{dirty ? " •" : ""}</span>
      <span class="lb-spacer"></span>
      {#if editing}
        {#if isMd}
          <button class="btn ghost" onclick={() => (preview = !preview)}>
            {preview ? "Edit only" : "Preview"}
          </button>
        {/if}
        <button class="btn" onclick={cancelEdit}>Cancel</button>
        <button class="btn primary" disabled={!dirty || saving} onclick={save}>
          {saving ? "Saving…" : "Save"}
        </button>
      {:else}
        <span class="ed-filter" title={filterErr || "filter lines; .* = regex, ! = invert, Aa = match case (press /)"}>
          <Icon name="search" size={13} />
          <input
            bind:this={filterEl}
            bind:value={filter}
            type="text"
            spellcheck="false"
            placeholder="Filter"
            class:bad={!!filterErr} />
          {#if filter}
            <span class="ed-filter-hits">{filterHits}/{totalLines}</span>
            <button class="btn ghost ed-filter-x" title="clear" onclick={() => (filter = "")}>×</button>
          {/if}
          <button class="btn ghost" class:primary={filterRe} title="regex" onclick={() => (filterRe = !filterRe)}>.*</button>
          <button class="btn ghost" class:primary={filterIv} title="invert match" onclick={() => (filterIv = !filterIv)}>!</button>
          <button class="btn ghost" class:primary={!filterCi} title="match case" onclick={() => (filterCi = !filterCi)}>Aa</button>
        </span>
        {#if !isMd}
          <button class="btn" class:primary={follow} title="follow the file — reload every 2s and stick to the bottom" onclick={() => (follow = !follow)}>
            <Icon name={follow ? "pause" : "play"} size={13} /> Follow
          </button>
        {/if}
        {#if canEdit && !locked}
          <button class="btn" onclick={() => (editing = true)}><Icon name="edit" size={13} /> Edit</button>
        {/if}
        <button class="btn" onclick={tryClose}>Close</button>
      {/if}
    </div>

    {#if error}<div class="ed-error"><Icon name="warn" size={14} /> {error}</div>{/if}

    {#if loading}
      <div class="ed-body"><div class="ed-loading"><span class="spin"></span> loading…</div></div>
    {:else if !editing}
      <div class="ed-body">
        {#if isMd && !filterRegex}
          <div class="ed-preview readme full">{@html renderMarkdown(text)}</div>
        {:else if useAnsi}
          <pre class="ed-read ansi" bind:this={readEl}>{@html ansiToHtml(shownText)}</pre>
        {:else if hl}
          <pre class="ed-read hljs-view" bind:this={readEl}>{@html hl}</pre>
        {:else}
          <pre class="ed-read" bind:this={readEl}>{shownText}</pre>
        {/if}
      </div>
    {:else}
      <div class="ed-body" class:split={isMd && preview}>
        <textarea
          class="ed-area"
          bind:value={text}
          readonly={locked || saving}
          spellcheck="false"
          placeholder={locked ? "" : "(empty file)"}></textarea>
        {#if isMd && preview}
          <div class="ed-preview readme">{@html renderMarkdown(text)}</div>
        {/if}
      </div>
    {/if}

    {#if editing}
      <div class="ed-hint">{#if old}This file is in an older encoding ({old}); saving makes it UTF-8 · {/if}Ctrl/⌘+S to save · Esc to close</div>
    {/if}
  </div>

  {#if conflict}
    <div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) (conflict = false); }}>
      <div class="dlg" use:modal role="dialog" aria-modal="true" aria-label="changed on the server">
        <DlgTitle icon="warn" onclose={() => (conflict = false)}>Changed since you opened it</DlgTitle>
        <div class="dlg-msg">
          “{entry.name}” was changed on the server after you opened it (another device, person or
          sync). Saving now would replace that version.
        </div>
        <div class="dlg-btns">
          <button class="btn" onclick={() => (conflict = false)}>Keep editing</button>
          <button class="btn" disabled={saving} onclick={saveCopy}>Save mine as a copy</button>
          <button class="btn danger" disabled={saving} onclick={() => save(true)}>Replace theirs</button>
        </div>
      </div>
    </div>
  {/if}
  {#if askClose}
    <div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) (askClose = false); }}>
      <div class="dlg" use:modal role="dialog" aria-modal="true" aria-label="unsaved changes">
        <DlgTitle icon="warn" onclose={() => (askClose = false)}>Unsaved changes</DlgTitle>
        <div class="dlg-msg">“{entry.name}” has unsaved changes.</div>
        <div class="dlg-btns">
          <button class="btn" onclick={() => (askClose = false)}>Keep editing</button>
          <button class="btn danger" onclick={() => onclose(false)}>Discard</button>
          <button class="btn primary" disabled={saving} onclick={save}>{saving ? "Saving…" : "Save"}</button>
        </div>
      </div>
    </div>
  {/if}
</div>
