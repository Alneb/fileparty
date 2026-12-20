<script>
  import { createShare, sharesUrl } from "./api.js";
  import Icon from "./Icon.svelte";
  import { renderSVG } from "uqr";

  // entries: what to share (1 folder, or N files from the same folder)
  let { entries, onclose, flash, onmanage = null } = $props();

  // The key is the only secret of a public link. Empty (the default) = the server picks a
  // random 16-character one; a key someone types must have 12+ characters and not be plain
  // (the server's shr-kmin rule; checked there too, and its message is shown as is).
  const KEY_MIN = 12;
  const ALPHABET = "abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
  const randKey = () =>
    Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => ALPHABET[b % ALPHABET.length]).join("");

  let key = $state("");
  let pw = $state("");
  let expNever = $state(true);
  let expN = $state(1); // amount, in expUnit
  let expUnit = $state("1440"); // minutes per unit
  let pRead = $state(true);
  let pWrite = $state(false);
  let pGet = $state(false);
  let pDot = $state(false);
  let pMove = $state(false);
  let pDelete = $state(false);
  let busy = $state(false);
  let err = $state("");
  let result = $state(""); // created share URL

  const UNITS = [
    ["1", "minutes"],
    ["60", "hours"],
    ["1440", "days"],
    ["10080", "weeks"],
    ["43200", "months"],
    ["525600", "years"],
  ];

  let what = $derived(
    entries.length === 1
      ? `“${entries[0].name}”`
      : `${entries.length} files`);

  async function create() {
    if (busy) return;
    err = "";
    key = key.trim();
    if (key && !/^[0-9a-zA-Z_-]+$/.test(key)) {
      err = "the key can only contain letters, digits, - and _";
      return;
    }
    if (key && key.length < KEY_MIN) {
      err = `a key you choose needs at least ${KEY_MIN} characters, or leave it empty for a random one`;
      return;
    }
    const perms = [];
    if (pRead) perms.push("read");
    if (pWrite) perms.push("write");
    if (pGet) perms.push("get");
    if (pDot) perms.push("dot");
    if (pMove) perms.push("move");
    if (pDelete) perms.push("delete");
    if (!perms.length || (pDot && !pRead && !pWrite && !pGet)) {
      err = "pick at least one of read / write / get";
      return;
    }
    const exp = expNever ? 0 : Math.max(1, Math.round(+expN || 0)) * +expUnit;
    if (!expNever && !(+expN > 0)) {
      err = "expiration must be a positive number";
      return;
    }
    busy = true;
    try {
      const vps = entries.map((e) => (e.isDir ? e.vpath + "/" : e.vpath));
      result = await createShare(vps, { key, perms, pw, exp });
    } catch (e) {
      err = e.message || String(e);
    } finally {
      busy = false;
    }
  }

  // the server's link, verbatim: it opens this app in a browser and the files elsewhere
  let displayUrl = $derived(result || "");

  async function copyResult() {
    try {
      await navigator.clipboard.writeText(displayUrl);
      flash?.("share link copied");
    } catch {}
  }

  function onKey(e) {
    if (e.key === "Escape" && !e.target.closest("input,select")) {
      e.stopPropagation();
      onclose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="dlg-wrap" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }}>
  <div class="dlg sh" role="dialog" aria-modal="true">
    <div class="dlg-title"><Icon name="share" size={16} /> Share {what}</div>

    {#if result}
      <div class="dlg-msg">share created — anyone with this link can open it:</div>
      <div class="sh-url">
        <a href={displayUrl} target="_blank" rel="noopener">{displayUrl}</a>
        <button class="btn" onclick={copyResult}><Icon name="copy" size={13} /> copy</button>
      </div>
      <div class="sh-qr" role="img" aria-label="QR code for the share link">{@html renderSVG(displayUrl, { border: 2 })}</div>
      <div class="dlg-btns">
        {#if onmanage}
          <button class="btn ghost" onclick={() => { onclose(); onmanage(); }}>manage shares</button>
        {:else}
          <a class="btn ghost" href={sharesUrl()} target="_blank" rel="noopener">manage shares</a>
        {/if}
        <button class="btn primary" onclick={onclose}>done</button>
      </div>
    {:else}
      <label class="sh-field">
        <span>share key (becomes the URL)</span>
        <span class="sh-keyrow">
          <input type="text" bind:value={key} spellcheck="false" placeholder="random (recommended)" maxlength="64" />
          <button class="btn" type="button" title="a random 16-character key" onclick={() => (key = randKey())}><Icon name="refresh" size={13} /></button>
        </span>
        <span class="sh-hint">anyone who has the link can open the share: leave it empty for a random key, or choose one of {KEY_MIN}+ letters, digits, - and _ that is hard to guess</span>
      </label>

      <div class="sh-perms">
        <label title="visitors can browse the folder and download files"><input type="checkbox" bind:checked={pRead} /> read (browse + download)</label>
        <label title="visitors can upload; without read this is a write-only dropbox"><input type="checkbox" bind:checked={pWrite} /> write (upload)</label>
        <label title="visitors can download files by direct link but not browse"><input type="checkbox" bind:checked={pGet} /> get (direct links only)</label>
        <label title="include dotfiles (hidden files)"><input type="checkbox" bind:checked={pDot} /> dotfiles</label>
        <label title="visitors can rename and move files and folders inside the share"><input type="checkbox" bind:checked={pMove} /> move</label>
        <label title="visitors can delete files and folders inside the share"><input type="checkbox" bind:checked={pDelete} /> delete</label>
      </div>

      <label class="sh-field">
        <span>password (optional)</span>
        <input type="text" bind:value={pw} placeholder="none" autocomplete="off" />
        <span class="sh-hint">visitors type it once; their browser then remembers it for this share (7 days)</span>
      </label>

      <div class="sh-field">
        <span>expires</span>
        <div class="sh-exp">
          <label class="sh-expnever"><input type="checkbox" bind:checked={expNever} /> never</label>
          {#if !expNever}
            <input class="sh-expn" type="number" min="1" step="1" bind:value={expN} aria-label="expiration amount" />
            <select bind:value={expUnit} aria-label="expiration unit">
              {#each UNITS as [v, label]}
                <option value={v}>{label}</option>
              {/each}
            </select>
          {/if}
        </div>
      </div>

      {#if err}<div class="dlg-err">{err}</div>{/if}

      <div class="dlg-btns">
        <button class="btn ghost" onclick={onclose}>cancel</button>
        <button class="btn primary" disabled={busy} onclick={create}>{busy ? "creating…" : "create share"}</button>
      </div>
    {/if}
  </div>
</div>
