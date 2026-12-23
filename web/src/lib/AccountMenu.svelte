<script>
  // Who is signed in, and what belongs to the person rather than the folder. In the top bar's
  // corner; on a phone the last tab, which then also holds the control panel.
  import Menu from "./Menu.svelte";
  import Icon from "./Icon.svelte";

  let { who = "", tab = false, onSettings, onPanel, onLogin, onLogout } = $props();
</script>

<Menu wrap="acct-menu" cls={tab ? "tab user-btn" : "link user-btn"} title="account" label={tab ? `account: ${who || "Guest"}` : undefined} head={who ? `Signed in as ${who}` : "Not signed in"}>
  {#snippet button()}
    {#if tab}<Icon name="user" size={20} />{/if}<span class="user">{who || "Guest"}</span>{#if !tab}<Icon name="chevron-down" size={14} />{/if}
  {/snippet}
  {#snippet items()}
    <button class="ctx-item" role="menuitem" title="settings (this browser)" onclick={onSettings}>
      <span class="ctx-ico"><Icon name="sliders" /></span>Settings
    </button>
    {#if tab}
      <button class="ctx-item" role="menuitem" title="control panel (volumes, shares, sessions)" onclick={onPanel}>
        <span class="ctx-ico"><Icon name="settings" /></span>Control panel
      </button>
    {/if}
    <div class="ctx-sep"></div>
    {#if who}
      <button class="ctx-item" role="menuitem" onclick={onLogout}><span class="ctx-ico"><Icon name="log-out" /></span>Log out</button>
    {:else}
      <button class="ctx-item" role="menuitem" onclick={onLogin}><span class="ctx-ico"><Icon name="user" /></span>Log in</button>
    {/if}
  {/snippet}
</Menu>
