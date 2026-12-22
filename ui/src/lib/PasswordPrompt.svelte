<script>
  let { onsubmit, error, oncancel = null } = $props();
  let pw = $state("");
  let busy = $state(false);

  async function submit(e) {
    e.preventDefault();
    busy = true;
    await onsubmit(pw);
    busy = false;
  }
</script>

<div class="pw-wrap">
  <form class="pw-card" onsubmit={submit}>
    <div class="pw-lock">🔒</div>
    <h2>protected share</h2>
    <p class="pw-sub">enter the password for this share</p>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="password"
      placeholder="password"
      bind:value={pw}
      autofocus
      autocomplete="current-password" />
    {#if error}<div class="pw-error">{error}</div>{/if}
    <button class="btn primary" type="submit" disabled={busy || !pw}>
      {busy ? "checking…" : "unlock"}
    </button>
    {#if oncancel}
      <button class="link" type="button" onclick={oncancel}>cancel</button>
    {/if}
  </form>
</div>
