// Copy a text. The clipboard API exists only on https and localhost: on a plain http address (a
// server on the home network) every copy button did nothing, some without a word. There the old
// way still works, from inside a click.
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {}
  const at = document.activeElement;
  const box = document.createElement("textarea");
  box.value = text;
  box.readOnly = true; // no on-screen keyboard
  box.style.cssText = "position:fixed;top:0;left:0;opacity:0";
  // inside an open dialog or a full screen viewer: outside it the box cannot be focused or seen
  (document.fullscreenElement || document.body).append(box);
  box.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {}
  box.remove();
  at?.focus?.({ preventScroll: true });
  return ok;
}

/** The same with a word about it: `what` was copied, or the text itself to copy by hand. */
export async function copySay(text, what, flash) {
  if (await copyText(text)) flash?.(`${what} copied`);
  else flash?.(text);
}
