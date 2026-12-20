<script>
  // A volume with a `lifetime` deletes uploads after that long (the server's sweep). This bar
  // says so above the listing of a writable folder there, and lets the uploader pick a
  // shorter lifetime for the next uploads (upstream's "lifetime" box in the upload panel; the
  // server ignores anything longer than the volume's). `life` = seconds, 0 = the volume's.
  let { max, life = $bindable(0) } = $props();

  const PRESETS = [
    [600, "10 minutes"],
    [3600, "1 hour"],
    [86400, "1 day"],
    [7 * 86400, "1 week"],
    [30 * 86400, "30 days"],
  ];

  function human(s) {
    for (const [n, u] of [[86400, "day"], [3600, "hour"], [60, "minute"]])
      if (s >= n && s % n === 0) return `${s / n} ${u}${s / n === 1 ? "" : "s"}`;
    return `${s} seconds`;
  }

  // only the presets shorter than the volume's lifetime
  let opts = $derived(PRESETS.filter(([s]) => s < max));
  // a choice from another volume that is longer than this one's means "the volume's"
  $effect(() => {
    if (life >= max) life = 0;
  });
</script>

<div class="lifebar" role="note">
  uploads here are deleted after
  <select bind:value={life} aria-label="upload lifetime">
    <option value={0}>{human(max)} (the most)</option>
    {#each opts as [s, label]}
      <option value={s}>{label}</option>
    {/each}
  </select>
</div>

<style>
  .lifebar {
    padding: 4px 12px;
    font-size: 0.85em;
    color: var(--muted, #999);
    border-bottom: 1px solid var(--line, #333);
  }
  select {
    margin-left: 4px;
  }
</style>
