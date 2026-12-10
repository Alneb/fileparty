<script>
  // The account sign-in view (docs/REFACTOR-login-sessions.md). Shown in place of the folder
  // when the server answers "sign in first", and from the header's "log in"; signing in keeps
  // the user on the page they were on (the caller re-lists it).
  //
  // - `auth` is the server's `?h&j` `auth` block: {accounts, idp}. With accounts a password
  //   form; with an IdP (Authelia) in front, a link to its portal — both when both exist, the
  //   portal only when there are no accounts (a password form there could never succeed).
  // - The username is optional: the server takes `user` + password, or upstream's password-only
  //   accounts. Nothing is stored by this page; the browser's password manager may (autocomplete).
  // - Errors are told apart: wrong password, too many attempts (with the wait, counted down),
  //   server unreachable.
  import { signIn } from "./api.js";

  let { auth = null, portalUrl = null, onsignedin, oncancel = null } = $props();

  let user = $state("");
  let pw = $state("");
  let show = $state(false);
  let busy = $state(false);
  let error = $state("");
  let waitUntil = $state(0); // ms timestamp: banned until then
  let now = $state(Date.now());
  let pwInput = $state(null);

  const accounts = $derived(auth ? auth.accounts !== false : true);
  const left = $derived(Math.max(0, Math.ceil((waitUntil - now) / 1000)));
  const banned = $derived(left > 0);

  // the countdown ticks only while banned
  $effect(() => {
    if (!waitUntil) return;
    const t = setInterval(() => {
      now = Date.now();
      if (now >= waitUntil) { waitUntil = 0; error = ""; clearInterval(t); }
    }, 1000);
    return () => clearInterval(t);
  });

  function fmtWait(s) {
    if (s < 60) return `${s} s`;
    const m = Math.floor(s / 60), r = s % 60;
    return r ? `${m} min ${r} s` : `${m} min`;
  }

  async function submit(e) {
    e.preventDefault();
    if (busy || banned || !pw) return;
    busy = true;
    error = "";
    const r = await signIn({ user: user.trim(), password: pw });
    busy = false;
    if (r.ok) {
      pw = "";
      onsignedin?.(r.acct);
      return;
    }
    if (r.reason === "banned") {
      waitUntil = Date.now() + (r.retryAfter || 60) * 1000;
      now = Date.now();
    } else if (r.reason === "wrong-password") {
      error = user.trim() ? "wrong username or password" : "wrong password";
      pw = "";
      pwInput?.focus();
    } else if (r.reason === "unreachable") {
      error = "can't reach the server — check your connection and try again";
    } else {
      error = r.msg || "sign-in failed";
    }
  }
</script>

<div class="pw-wrap">
  <form class="pw-card signin" onsubmit={submit} aria-labelledby="signin-title" novalidate>
    <div class="pw-lock" aria-hidden="true">🔐</div>
    <h2 id="signin-title">sign in</h2>
    {#if accounts}
      <p class="pw-sub">this folder needs an account</p>
      <label class="fld">
        <span>username <em>(optional)</em></span>
        <input
          name="username"
          type="text"
          bind:value={user}
          autocomplete="username"
          autocapitalize="none"
          autocorrect="off"
          spellcheck="false"
          disabled={busy} />
      </label>
      <label class="fld">
        <span>password</span>
        <span class="pwrow">
          <!-- svelte-ignore a11y_autofocus -->
          <input
            name="password"
            type={show ? "text" : "password"}
            bind:value={pw}
            bind:this={pwInput}
            autocomplete="current-password"
            autocapitalize="none"
            autocorrect="off"
            spellcheck="false"
            autofocus
            required
            disabled={busy}
            aria-invalid={error ? "true" : undefined}
            aria-describedby={error || banned ? "signin-msg" : undefined} />
          <button
            type="button"
            class="reveal"
            aria-pressed={show}
            aria-label={show ? "hide password" : "show password"}
            onclick={() => { show = !show; pwInput?.focus(); }}>{show ? "hide" : "show"}</button>
        </span>
      </label>
      <div id="signin-msg" class="msg" role="alert" aria-live="assertive">
        {#if banned}
          <span class="pw-error">too many attempts — wait {fmtWait(left)}</span>
        {:else if error}
          <span class="pw-error">{error}</span>
        {/if}
      </div>
      <button class="btn primary" type="submit" disabled={busy || banned || !pw}>
        {busy ? "signing in…" : "sign in"}
      </button>
    {:else}
      <p class="pw-sub">this server signs people in through its login portal</p>
    {/if}
    {#if auth?.idp && portalUrl}
      <a class={accounts ? "link portal" : "btn primary"} href={portalUrl}>
        {accounts ? "or sign in through the login portal" : "go to the login portal"}
      </a>
    {/if}
    {#if oncancel}
      <button class="link" type="button" onclick={oncancel}>cancel</button>
    {/if}
  </form>
</div>

<style>
  .signin { text-align: left; }
  .signin h2, .signin .pw-lock, .signin .pw-sub { text-align: center; }
  .fld { display: flex; flex-direction: column; gap: 0.25rem; font-size: 0.8rem; color: var(--txt-dim); }
  .fld em { font-style: normal; color: var(--txt-faint); }
  /* the shared .pw-card input rule adds a top margin meant for a lone field */
  .signin .fld input { margin-top: 0; width: 100%; box-sizing: border-box; min-height: 2.6rem; }
  .pwrow { position: relative; display: block; }
  .pwrow input { padding-right: 3.6rem; }
  .reveal {
    position: absolute; right: 0.35rem; top: 50%; transform: translateY(-50%);
    background: none; border: none; color: var(--accent); font-size: 0.78rem;
    padding: 0.35rem 0.45rem; border-radius: var(--radius-sm); cursor: pointer;
  }
  .reveal:focus-visible, .signin input:focus-visible, .signin .btn:focus-visible, .signin a:focus-visible {
    outline: 2px solid var(--accent); outline-offset: 2px;
  }
  .msg { min-height: 1.1rem; text-align: center; }
  .signin .btn.primary { min-height: 2.6rem; justify-content: center; }
  .portal { text-align: center; font-size: 0.8rem; }
  .signin > .link { align-self: center; }
</style>
