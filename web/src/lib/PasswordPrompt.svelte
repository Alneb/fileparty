<script>
  import Icon from "./Icon.svelte";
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
    <div class="pw-lock"><Icon name="lock" size={26} /></div>
    <h2>Protected share</h2>
    <p class="pw-sub">Enter the password for this share</p>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="password"
      placeholder="Password"
      bind:value={pw}
      autofocus
      autocomplete="current-password" />
    {#if error}<div class="pw-error">{error}</div>{/if}
    <button class="btn primary" type="submit" disabled={busy || !pw}>
      {busy ? "Checking…" : "Unlock"}
    </button>
    {#if oncancel}
      <button class="link" type="button" onclick={oncancel}>Cancel</button>
    {/if}
  </form>
</div>
