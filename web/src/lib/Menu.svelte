<script>
  // A button with a pop-up menu under it (a sheet from the bottom on a phone, app.css). The menu
  // closes on Esc, on a click outside and when an item is picked.
  import { keepOnScreen } from "./onscreen.js";

  // button(open): the button's content; items: the menu's; cls: classes for the button
  let { title = undefined, label = undefined, cls = "btn", wrap = "", head = "", left = false, button, items } = $props();
  let open = $state(false);

  function onKey(e) {
    if (!open || e.key !== "Escape") return;
    e.stopPropagation();
    open = false;
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="menu {wrap}">
  <button class={cls} class:active={open} {title} aria-label={label} aria-haspopup="menu" aria-expanded={open} onclick={() => (open = !open)}>
    {@render button(open)}
  </button>
  {#if open}
    <div class="ctx-backdrop" role="presentation" onclick={() => (open = false)}></div>
    <!-- a pick closes the menu; `data-stay` keeps it open (a switch) -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div class="ctx more-pop" class:left role="menu" tabindex="-1" use:keepOnScreen
      onclick={(e) => { const it = e.target.closest(".ctx-item"); if (it && !it.hasAttribute("data-stay")) open = false; }}>
      {#if head}<div class="ctx-head">{head}</div>{/if}
      {@render items()}
    </div>
  {/if}
</div>
