// Back closes the open viewer instead of leaving the folder.
//
// On a phone the back gesture is how people close a photo. Without this, Back went to the
// previous folder (the photo viewer closed as a side effect, the folder was gone) or, with a
// document open, changed the folder under it while the document stayed open on top.
//
// While a viewer (photo / video / PDF, text viewer or editor, comic, office document) is open,
// it owns one history entry with the same address: `openLayer(onBack)` pushes it. Back then
// lands on the folder's own entry and calls `onBack` instead of navigating. A viewer that
// closes by itself (Esc, ×) calls the `release` that openLayer returned, which takes its entry
// out of the history again (a `history.back()` whose popstate is ours, so it is ignored).
//
// Navigation while a layer is open (a link inside a viewer, the player's "show in folder"):
// the router asks `dropLayers()`, and when it returns true it REPLACES the layer's entry with
// the new folder instead of pushing after it, so the history reads [old folder, new folder]
// and no stale same-address entry is left for Back to stumble on.
//
// Shared by web/ (path routing, route.js) and ui/ (hash routing): neither router sees the
// layers' popstates, because this listener runs first (capture, registered at import) and
// stops them.

const layers = []; // { onBack }, innermost last
let ownPops = 0; // history.back() calls of ours still to land
let waiting = []; // navigations held until they have (see whenSettled)

addEventListener(
  "popstate",
  (e) => {
    if (ownPops > 0) {
      ownPops--;
      e.stopImmediatePropagation();
      if (ownPops === 0) {
        const run = waiting;
        waiting = [];
        run.forEach((fn) => fn());
      }
      return;
    }
    const l = layers.pop();
    if (l) {
      e.stopImmediatePropagation();
      l.onBack();
    }
  },
  { capture: true }
);

/// Gives an open viewer its history entry; `onBack()` is called when Back is pressed. Returns
/// `release()`, for when the viewer closes by itself.
export function openLayer(onBack) {
  history.pushState(history.state, "", location.href);
  const l = { onBack };
  layers.push(l);
  return function release() {
    const i = layers.indexOf(l);
    if (i < 0) return; // Back took it already, or a navigation replaced it
    layers.splice(i, 1);
    ownPops++;
    history.back();
  };
}

/// For the router, before it navigates: forgets the open layers (their viewers are closing
/// anyway) and says whether there were any, in which case the navigation must replace the
/// current history entry rather than push a new one.
export function dropLayers() {
  const had = layers.length > 0;
  layers.length = 0;
  return had;
}

/// Runs `fn` (a navigation) once our own `history.back()` calls have landed: pushed before
/// that, the new entry would be the one the pending back() leaves, and the address bar would
/// show the old folder under the new one.
export function whenSettled(fn) {
  if (ownPops === 0) fn();
  else waiting.push(fn);
}
