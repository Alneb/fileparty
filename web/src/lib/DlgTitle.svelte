<script>
  // A dialog's head: an icon on a tile, the title, and the way out.
  import Icon from "./Icon.svelte";
  let { icon = "info", danger = false, onclose, children } = $props();
</script>

<div class="dlg-title">
  <span class="dlg-ico" class:danger><Icon name={icon} size={18} /></span>
  <span class="dlg-t">{@render children()}</span>
  <button type="button" class="dlg-x" title="close (Esc)" aria-label="close" onclick={onclose}><Icon name="x" size={17} /></button>
</div>
