<script>
  let { kind, ext = "", small = false } = $props();
  const glyphs = {
    image: "🖼",
    video: "🎞",
    audio: "♪",
    pdf: "📕",
    text: "📄",
    file: "📦",
  };
  let glyph = $derived(glyphs[kind] || glyphs.file);
</script>

<span class="fileicon" class:small data-kind={kind}>
  <span class="g">{glyph}</span>
  {#if ext && !small}<span class="ext">{ext}</span>{/if}
</span>
