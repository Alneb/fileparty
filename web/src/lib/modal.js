// `use:modal` on a dialog's box: the keyboard goes with it. Focus moves in when it opens (Tab
// went on through the page behind), stays in while it is open, and returns when it closes.
const FIELDS = 'a[href], button, input, select, textarea, [tabindex]:not([tabindex="-1"])';

export function modal(node) {
  const from = document.activeElement;
  node.tabIndex = -1;
  node.style.outline = "none";
  // a dialog with a field of its own to start in focuses that itself
  queueMicrotask(() => node.isConnected && !node.contains(document.activeElement) && node.focus({ preventScroll: true }));

  function onTab(e) {
    if (e.key !== "Tab" || e.defaultPrevented) return;
    const all = [...node.querySelectorAll(FIELDS)].filter((x) => !x.disabled && x.getClientRects().length);
    if (!all.length) return e.preventDefault();
    const [first, last] = [all[0], all.at(-1)];
    const at = document.activeElement;
    if (e.shiftKey ? at === first || at === node : at === last) {
      e.preventDefault();
      (e.shiftKey ? last : first).focus();
    }
  }
  node.addEventListener("keydown", onTab);
  return {
    destroy() {
      node.removeEventListener("keydown", onTab);
      // not into a text field: on a phone that opens the keyboard
      if (from?.isConnected && !from.matches("input, textarea") && (document.activeElement === document.body || node.contains(document.activeElement))) from.focus({ preventScroll: true });
    },
  };
}
