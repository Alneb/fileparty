<script>
  // The phone's tabs along the bottom: the places and the one action used most.
  import Icon from "./Icon.svelte";
  import UploadMenu from "./UploadMenu.svelte";
  import AccountMenu from "./AccountMenu.svelte";

  let { page = "files", canUpload = false, hasDownloads = false, active = 0, onFiles, onDownloads, onUpload, onMkdir, onNewFile, ...account } = $props();
</script>

<nav class="tabs" aria-label="places">
  <button class="tab" class:on={page === "files"} aria-current={page === "files" ? "page" : undefined} onclick={onFiles}>
    <Icon name="folder" size={20} /><span>Files</span>
  </button>
  {#if canUpload}<UploadMenu tab {onUpload} {onMkdir} {onNewFile} />{/if}
  {#if hasDownloads}
    <button class="tab" class:on={page === "downloads"} aria-current={page === "downloads" ? "page" : undefined} title="downloads" onclick={onDownloads}>
      <b class="tab-i"><Icon name="download" size={20} />{#if active}<i class="tab-n">{active}</i>{/if}</b><span>Downloads</span>
    </button>
  {/if}
  <div class="account"><AccountMenu tab {...account} /></div>
</nav>
