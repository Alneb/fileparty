<script>
  import { renderMarkdown } from "./md.js";

  // Embedded folder documents from `?ls` (server: crates/fp-http/src/embeds.rs). Both are
  // written by whoever may upload into the folder, so neither is trusted:
  //  - readme (PREADME.md / README.md): markdown, rendered inline by md.js with raw HTML
  //    escaped and unsafe link schemes dropped — looks native, cannot run code;
  //  - logue (.prologue.html / .epilogue.html): raw HTML, so it goes into an iframe with
  //    upstream's sandbox flags (`cfg.sb_lg`) and NO `allow-same-origin`: its scripts run in an
  //    opaque origin and cannot read the app, its cookies or the API.
  let { html = "", md = "", sandbox = "", top = false } = $props();

  let rendered = $derived(md ? renderMarkdown(md) : "");

  // the sandbox tokens upstream uses, minus anything that would re-open the app's origin
  let sbx = $derived(
    String(sandbox || "")
      .split(/\s+/)
      .filter((t) => t && t !== "same-origin" && t !== "allow-same-origin")
      .map((t) => (t.startsWith("allow-") ? t : "allow-" + t))
      .join(" ")
  );

  // size the iframe to its content: the document posts its height (it cannot be read across
  // the opaque origin), and we accept only numbers from this frame
  let frame = $state();
  let height = $state(40);
  const sizer =
    "<script>(function(){function s(){parent.postMessage({fpLogueHeight:document.documentElement.scrollHeight},'*')}" +
    "addEventListener('load',s);new ResizeObserver(s).observe(document.documentElement)})()<\/script>";
  let srcdoc = $derived(html ? `<!doctype html><meta charset="utf-8"><base target="_blank">${html}${sizer}` : "");

  $effect(() => {
    const on = (e) => {
      if (!frame || e.source !== frame.contentWindow) return;
      const h = Number(e.data?.fpLogueHeight);
      if (Number.isFinite(h) && h > 0) height = Math.min(Math.ceil(h), 4000);
    };
    addEventListener("message", on);
    return () => removeEventListener("message", on);
  });
</script>

{#if html}
  <iframe
    bind:this={frame}
    class="logue"
    class:top
    title={top ? "prologue" : "epilogue"}
    sandbox={sbx}
    {srcdoc}
    style:height="{height}px"
  ></iframe>
{:else if rendered}
  <div class="readme" class:top>{@html rendered}</div>
{/if}

<style>
  .logue {
    display: block;
    width: 100%;
    border: 0;
    background: transparent;
  }
</style>
