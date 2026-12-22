<script>
  import Icon from "./Icon.svelte";

  let { kind, ext = "", small = false } = $props();
  const ICONS = { image: "image", video: "video", audio: "music", pdf: "file-text", text: "file-text", office: "file-text", comic: "book", archive: "archive" };
  const ARCHIVE = /^(zip|7z|rar|tar|gz|tgz|bz2|xz|zst|iso|img|dmg|deb|rpm|apk|cab)$/i;
  let k = $derived(kind === "file" && ARCHIVE.test(ext) ? "archive" : kind);
</script>

<span class="fileicon" class:small data-kind={k}>
  <Icon name={ICONS[k] || "file"} size={small ? 18 : 32} />
  {#if ext && !small}<span class="ext">{ext}</span>{/if}
</span>
