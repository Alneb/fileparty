<script>
  // The upload button: files or a whole folder. A tab on a phone, where the same sheet also
  // makes a new folder or file.
  import Icon from "./Icon.svelte";
  import Menu from "./Menu.svelte";

  let { onUpload, onMkdir = null, onNewFile = null, tab = false } = $props();
  let fileInput = $state();
  let dirInput = $state();

  function pick(e) {
    onUpload?.(e.currentTarget.files);
    e.currentTarget.value = "";
  }
</script>

<input type="file" multiple bind:this={fileInput} hidden onchange={pick} />
<input type="file" webkitdirectory bind:this={dirInput} hidden onchange={pick} />
<Menu wrap="upsplit" cls={tab ? "tab" : "btn primary"} title="upload">
  {#snippet button()}
    <Icon name="arrow-up" size={tab ? 20 : 16} /> <span class="btxt">Upload</span>
  {/snippet}
  {#snippet items()}
    <button class="ctx-item" role="menuitem" onclick={() => fileInput.click()}><span class="ctx-ico"><Icon name="arrow-up" /></span>Upload files</button>
    <button class="ctx-item" role="menuitem" onclick={() => dirInput.click()}><span class="ctx-ico"><Icon name="folder" /></span>Upload a folder</button>
    {#if onMkdir}
      <div class="ctx-sep"></div>
      <button class="ctx-item" role="menuitem" onclick={() => onMkdir()}><span class="ctx-ico"><Icon name="folder-plus" /></span>New folder</button>
      <button class="ctx-item" role="menuitem" onclick={() => onNewFile?.()}><span class="ctx-ico"><Icon name="file-plus" /></span>New file</button>
    {/if}
  {/snippet}
</Menu>
