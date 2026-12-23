<script>
  // The buttons of a viewer's bar. On a wide window all of them, in order; on a phone only the ones
  // marked `keep`, and the rest with their names in a sheet behind ⋮ (as icons they wrapped onto
  // two more rows and nobody knew which was which).
  //
  // items: { icon, title, label, run | href, blank, on, danger, text, keep } or null, a line
  import Icon from "./Icon.svelte";
  import Menu from "./Menu.svelte";
  import { phone } from "./phone.svelte.js";

  let { items, head = "" } = $props();
  let rest = $derived(items.filter((x, i) => !x?.keep && (x || (i && items[i - 1]))));
</script>

{#snippet bar(a)}
  {#if !a}
    <span class="lb-sep"></span>
  {:else if a.href}
    <a class="lb-btn" href={a.href} target={a.blank ? "_blank" : undefined} rel={a.blank ? "noopener" : undefined} title={a.title}><Icon name={a.icon} /></a>
  {:else}
    <button class="lb-btn" class:on={a.on} class:danger={a.danger} class:lb-txtbtn={a.text} title={a.title} onclick={a.run}>
      {#if a.icon}<Icon name={a.icon} size={a.text ? 14 : undefined} />{/if}{#if a.text}&nbsp;{a.text}{/if}
    </button>
  {/if}
{/snippet}

{#if phone.compact}
  {#each items.filter((x) => x?.keep) as a (a.title)}{@render bar(a)}{/each}
  <Menu cls="lb-btn" title="more" label="more" {head}>
    {#snippet button()}<Icon name="more" size={20} />{/snippet}
    {#snippet items()}
      {#each rest as a, i (i)}
        {#if !a}
          <div class="ctx-sep"></div>
        {:else if a.href}
          <a class="ctx-item" role="menuitem" href={a.href} target={a.blank ? "_blank" : undefined} rel={a.blank ? "noopener" : undefined}><span class="ctx-ico"><Icon name={a.icon} /></span>{a.label}</a>
        {:else}
          <button class="ctx-item" class:danger={a.danger} role="menuitem" onclick={a.run}><span class="ctx-ico"><Icon name={a.on ? "check" : a.icon || "eye"} /></span>{a.label}</button>
        {/if}
      {/each}
    {/snippet}
  </Menu>
{:else}
  {#each items as a, i (i)}{@render bar(a)}{/each}
{/if}
