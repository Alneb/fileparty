<script>
  // Rename several items at once (rename.js computes the names; this previews and applies
  // them; settings can be kept as named presets). Opened with several items selected. Only the
  // rows whose name changes are sent, one rename each, in order; a failure stops nothing else
  // and is shown on its row.
  import { plan, loadPresets, savePreset, deletePreset } from "./rename.js";

  let { entries, onrename, ondone } = $props();

  let mode = $state("regex");
  let find = $state("");
  let replace = $state("");
  let pattern = $state("[(tn). ](title)");
  let matchCase = $state(false);
  let winSafe = $state(false);
  let busy = $state(false);
  let failed = $state({}); // name → error from the server

  // presets: named settings kept in this browser (rename.js)
  let presets = $state(loadPresets());
  let presetName = $state(""); // the one applied (or being saved)
  let saving = $state(false);
  function applyPreset(name) {
    const p = presets.find((x) => x.name === name);
    presetName = name;
    if (!p) return;
    mode = p.mode === "pattern" ? "pattern" : "regex";
    find = p.find ?? "";
    replace = p.replace ?? "";
    pattern = p.pattern ?? pattern;
    matchCase = !!p.matchCase;
    winSafe = !!p.winSafe;
  }
  function doSave() {
    const n = presetName.trim();
    if (!n) return;
    presets = savePreset(n, { mode, find, replace, pattern, matchCase, winSafe });
    presetName = n;
    saving = false;
  }

  let rows = $derived(plan(entries, { mode, find, replace, pattern, matchCase, winSafe }));
  let changes = $derived(rows.filter((r) => r.to !== r.entry.name));
  let blocked = $derived(rows.some((r) => r.error));
  // tag keys the selection has, as hints for the pattern
  let tagKeys = $derived([...new Set(entries.flatMap((e) => Object.keys(e.tags || {}).filter((k) => !k.startsWith("."))))].sort());

  async function apply() {
    busy = true;
    failed = {};
    let done = 0;
    for (const r of changes) {
      try {
        await onrename(r.entry, r.to);
        done++;
      } catch (e) {
        failed = { ...failed, [r.entry.name]: e.message || String(e) };
      }
    }
    busy = false;
    if (!Object.keys(failed).length) ondone(done);
  }

  function onKey(e) {
    if (e.key === "Escape" && !busy) {
      e.stopPropagation();
      ondone(null);
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && ondone(null)}>
  <div class="dlg br-panel" role="dialog" aria-modal="true" aria-label="rename {entries.length} items">
    <div class="dlg-title">rename {entries.length} items</div>
    <div class="br-presets">
      {#if saving}
        <input class="dlg-input" placeholder="preset name" bind:value={presetName}
          onkeydown={(e) => { if (e.key === "Enter") { e.preventDefault(); doSave(); } else if (e.key === "Escape") { e.stopPropagation(); saving = false; } }} />
        <button class="btn primary" disabled={!presetName.trim()} onclick={doSave}>save</button>
        <button class="btn ghost" onclick={() => (saving = false)}>cancel</button>
      {:else}
        <select class="dlg-input" aria-label="presets" value={presets.some((p) => p.name === presetName) ? presetName : ""} onchange={(e) => applyPreset(e.currentTarget.value)}>
          <option value="">{presets.length ? "presets…" : "no presets yet"}</option>
          {#each presets as p}<option value={p.name}>{p.name}</option>{/each}
        </select>
        <button class="btn ghost" title="keep these settings under a name (in this browser)" onclick={() => (saving = true)}>save…</button>
        {#if presets.some((p) => p.name === presetName)}
          <button class="btn ghost" title="delete the preset “{presetName}”" onclick={() => { presets = deletePreset(presetName); presetName = ""; }}>delete</button>
        {/if}
      {/if}
    </div>
    <div class="br-modes">
      <button class="chip" class:active={mode === "regex"} onclick={() => (mode = "regex")}>find and replace</button>
      <button class="chip" class:active={mode === "pattern"} onclick={() => (mode = "pattern")}>from a pattern</button>
    </div>
    {#if mode === "regex"}
      <div class="br-fields">
        <input class="dlg-input" placeholder="find (regex; (…) captures)" bind:value={find} />
        <input class="dlg-input" placeholder="replace with ($1 = first capture)" bind:value={replace} />
      </div>
      <label class="dlg-check"><input type="checkbox" bind:checked={matchCase} /> match case</label>
    {:else}
      <input class="dlg-input" placeholder="pattern" bind:value={pattern} />
      <div class="br-hint">
        <code>(name)</code> <code>(ext)</code> <code>(n)</code> = number{#each tagKeys as k} <code>({k})</code>{/each};
        <code>[…]</code> is left out when a tag in it is empty. The extension is kept unless the pattern has <code>(ext)</code>.
      </div>
    {/if}
    <label class="dlg-check"><input type="checkbox" bind:checked={winSafe} /> Windows-safe names</label>

    <div class="br-table">
      <table>
        <thead><tr><th>now</th><th>after</th></tr></thead>
        <tbody>
          {#each rows as r}
            <tr class:same={r.to === r.entry.name} class:bad={r.error || failed[r.entry.name]}>
              <td>{r.entry.name}</td>
              <td>{r.to}{#if r.error || failed[r.entry.name]}<div class="br-err">{r.error || failed[r.entry.name]}</div>{/if}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>

    <div class="dlg-btns">
      <button class="btn ghost" disabled={busy} onclick={() => ondone(null)}>cancel</button>
      <button class="btn primary" disabled={busy || blocked || !changes.length} onclick={apply}>
        {busy ? "renaming…" : `rename ${changes.length}`}
      </button>
    </div>
  </div>
</div>
