<script>
  import { modal } from "./modal.js";
  import DlgTitle from "./DlgTitle.svelte";
  import { untrack } from "svelte";
  // promise-driven modal: App sets `dialog` and awaits, ondone(result) resolves.
  // dialog: { title, message?, input?, value?, placeholder?, ok?, danger?, noSlash?,
  //           check? } — check adds a checkbox; when set, the result is
  //           { value, checked } and a checked box makes the input optional
  let { dialog, ondone } = $props();

  // svelte-ignore state_referenced_locally -- the component is remounted per dialog
  let value = $state(dialog.value ?? "");
  let checked = $state(false);
  let inputEl = $state();

  let invalid = $derived(
    dialog.input && !checked && (!value.trim() || (dialog.noSlash && value.includes("/")))
  );

  $effect(() => {
    if (!inputEl) return;
    // read `value` untracked: this focus/select must run once when the input
    // mounts, NOT on every keystroke — otherwise each character typed re-selects
    // the basename and gets replaced, making the field impossible to edit.
    untrack(() => {
      inputEl.focus();
      // for rename-style prompts, only pre-select the basename so typing
      // immediately replaces it without nuking the extension. for everything
      // else, keep the default "select all" behaviour.
      if (dialog.selectMode === "basename" && typeof value === "string" && value.length) {
        const dot = value.lastIndexOf(".");
        const end = dot > 0 ? dot : value.length;
        inputEl.setSelectionRange(0, end);
      } else {
        inputEl.select();
      }
    });
  });

  function submit(e) {
    e?.preventDefault();
    if (invalid) return;
    ondone(dialog.input ? (dialog.check ? { value: value.trim(), checked } : value.trim()) : true);
  }

  function onKey(e) {
    if (e.key === "Escape") {
      e.stopPropagation();
      ondone(null);
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => e.target === e.currentTarget && ondone(null)}>
  <div class="dlg" use:modal role="dialog" aria-modal="true" aria-label={dialog.title}>
  <form onsubmit={submit} style="display:contents">
    <DlgTitle icon={dialog.icon ?? (dialog.danger ? "trash" : dialog.input ? "pencil" : "info")} danger={dialog.danger} onclose={() => ondone(null)}>{dialog.title}</DlgTitle>
    {#if dialog.message}<div class="dlg-msg">{dialog.message}</div>{/if}
    {#if dialog.input}
      <!-- svelte-ignore a11y_autofocus -->
      <input
        class="dlg-input"
        bind:this={inputEl}
        bind:value
        placeholder={dialog.placeholder || ""}
        disabled={!!dialog.check && checked}
        spellcheck="false"
        autocomplete="off"
      />
      {#if dialog.noSlash && !checked && value.includes("/")}
        <div class="dlg-err">name cannot contain “/”</div>
      {/if}
      {#if dialog.check}
        <label class="dlg-check">
          <input type="checkbox" bind:checked />
          <span>{dialog.check}</span>
        </label>
      {/if}
    {/if}
    <div class="dlg-btns">
      <button type="button" class="btn" onclick={() => ondone(null)}>Cancel</button>
      <button type="submit" class="btn primary" class:danger={dialog.danger} disabled={invalid}>
        {dialog.ok ? dialog.ok[0].toUpperCase() + dialog.ok.slice(1) : "OK"}
      </button>
    </div>
  </form>
  </div>
</div>
