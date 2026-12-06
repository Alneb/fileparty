<script>
  // The control panel's "tokens" tab (phase 9, docs/TOKENS.md): make API tokens for scripts and
  // apps, see them, revoke them. A token acts as the user who made it, narrowed to the access
  // and folders chosen here. Its text is shown once, right after it is made.
  import { listTokens, createToken, revokeToken } from "./api.js";
  import { fmtTs } from "./settings.svelte.js";
  import Icon from "./Icon.svelte";

  let { flash = null } = $props();

  // what each access choice grants (permission letters; the server narrows them to the owner's)
  const ACCESS = [
    ["r", "read"],
    ["rw", "read + upload"],
    ["rwmd", "read, upload, move, delete"],
    ["w", "upload only"],
  ];
  const EXPIRY = [
    [30, "30 days"],
    [90, "90 days"],
    [365, "1 year"],
    [null, "never"],
  ];

  let data = $state(null); // { tokens, admin }
  let err = $state("");
  let all = $state(false);
  let name = $state("");
  let perms = $state("r");
  let folders = $state("");
  let days = $state(90);
  let busy = $state(false);
  let made = $state(null); // { token, info } until dismissed

  async function load() {
    err = "";
    try {
      data = (await listTokens(all)) || { tokens: [], admin: false, none: true };
    } catch (e) {
      data = { tokens: [], admin: false };
      err = e.message || String(e);
    }
  }
  load();

  async function make(e) {
    e.preventDefault();
    if (!name.trim() || busy) return;
    busy = true;
    err = "";
    try {
      const paths = folders
        .split(",")
        .map((p) => p.trim())
        .filter(Boolean)
        .map((p) => (p.startsWith("/") ? p : "/" + p));
      made = await createToken({ name: name.trim(), perms, paths, days });
      name = "";
      folders = "";
      await load();
    } catch (e) {
      err = e.message || String(e);
    } finally {
      busy = false;
    }
  }

  async function copy(text) {
    try {
      await navigator.clipboard.writeText(text);
      flash?.("token copied");
    } catch {
      flash?.("select the token and copy it by hand");
    }
  }

  async function revoke(t) {
    if (!confirm(`Revoke the token "${t.name}"? Anything using it stops working at once.`)) return;
    try {
      await revokeToken(t.id);
      await load();
    } catch (e) {
      err = e.message || String(e);
    }
  }

  const accessName = (p) => ACCESS.find(([v]) => v === p.replace("g", ""))?.[1] || p;
  const when = (ts) => (ts ? fmtTs(ts) : "—");
</script>

<div class="tok">
  {#if data?.none}
    <p class="cp-note">This server has no API tokens (they come with fileparty).</p>
  {:else}
    <p class="cp-note">
      A token lets a script or app act as you, with the access and folders you choose here, without your password.
      Send it as <code>Authorization: Bearer …</code> (or as the password). Revoke it here when it is no longer needed.
    </p>

    {#if made}
      <div class="tok-made" role="status">
        <div class="tok-made-h"><Icon name="check" size={15} /> token "{made.info.name}" made — <b>copy it now, it is not shown again</b></div>
        <div class="tok-secret">
          <input readonly value={made.token} aria-label="the new token" onfocus={(e) => e.currentTarget.select()} />
          <button class="btn primary" onclick={() => copy(made.token)}><Icon name="copy" size={14} /> copy</button>
        </div>
        <code class="tok-eg">curl -H "Authorization: Bearer {made.token.slice(0, 12)}…" {location.origin}/</code>
        <button class="btn ghost" onclick={() => (made = null)}>done</button>
      </div>
    {/if}

    <form class="tok-form" onsubmit={make}>
      <label class="tok-row"><span>name</span>
        <input bind:value={name} maxlength="64" placeholder="e.g. backup script, phone sync" required /></label>
      <div class="tok-row"><span>access</span>
        <div class="st-opts" role="radiogroup" aria-label="access">
          {#each ACCESS as [v, txt]}
            <button type="button" class="chip" class:active={perms === v} role="radio" aria-checked={perms === v} onclick={() => (perms = v)}>{txt}</button>
          {/each}
        </div>
      </div>
      <label class="tok-row"><span>folders</span>
        <input bind:value={folders} placeholder="/music, /photos — empty: everywhere you have access" /></label>
      <div class="tok-row"><span>expires</span>
        <div class="st-opts" role="radiogroup" aria-label="expires">
          {#each EXPIRY as [v, txt]}
            <button type="button" class="chip" class:active={days === v} role="radio" aria-checked={days === v} onclick={() => (days = v)}>{txt}</button>
          {/each}
        </div>
      </div>
      <div class="tok-row"><span></span><button class="btn primary" disabled={busy || !name.trim()}>make token</button></div>
    </form>

    {#if err}<p class="cp-err">{err}</p>{/if}

    {#if data?.admin}
      <label class="tok-all"><input type="checkbox" bind:checked={all} onchange={load} /> everyone's tokens (admin)</label>
    {/if}
    {#if data && data.tokens.length}
      <table class="cp-tbl tok-tbl">
        <thead><tr><th>name</th>{#if all}<th>owner</th>{/if}<th>access</th><th>folders</th><th>last used</th><th>expires</th><th></th></tr></thead>
        <tbody>
          {#each data.tokens as t (t.id)}
            <tr>
              <td title={t.from_config ? "from the server's config" : `made ${when(t.created)} · id ${t.id}`}>{t.name}</td>
              {#if all}<td>{t.owner}</td>{/if}
              <td>{accessName(t.perms)}</td>
              <td>{t.paths.length ? t.paths.join(", ") : "everywhere"}</td>
              <td>{when(t.last_used)}</td>
              <td>{t.expires ? when(t.expires) : "never"}</td>
              <td>
                {#if t.from_config}<span class="tok-cfg" title="declared in the server's config ([tokens]); change it there">from config</span>
                {:else}<button class="btn ghost danger" title="revoke" onclick={() => revoke(t)}><Icon name="trash" size={14} /> revoke</button>{/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else if data}
      <p class="cp-note">No tokens yet.</p>
    {/if}
  {/if}
</div>
