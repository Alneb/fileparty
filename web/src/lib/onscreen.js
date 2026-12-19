// `use:keepOnScreen` for a pop-up anchored to a button (the toolbar's upload and "more" menus,
// `.more-pop`: absolute, right-aligned under its button). On a phone in landscape the button
// can sit near the left edge, and a right-aligned menu then opened partly off the screen; on a
// short screen its last items fell below it. This shifts the menu sideways back inside the
// window (8 px margin) and, when it is taller than the room below its top, caps its height and
// lets it scroll. Re-fitted when the window changes size.
const MARGIN = 8;
const MIN_H = 120; // never squeeze a menu below this: better a scroll than a sliver

export function keepOnScreen(node) {
  const fit = () => {
    node.style.translate = "";
    node.style.maxHeight = "";
    node.style.overflowY = "";
    const r = node.getBoundingClientRect();
    let dx = 0;
    if (r.left < MARGIN) dx = MARGIN - r.left;
    else if (r.right > innerWidth - MARGIN) dx = Math.max(MARGIN - r.left, innerWidth - MARGIN - r.right);
    if (dx) node.style.translate = `${Math.round(dx)}px 0`;
    const room = innerHeight - Math.max(r.top, 0) - MARGIN;
    if (r.height > room) {
      node.style.maxHeight = `${Math.max(room, MIN_H)}px`;
      node.style.overflowY = "auto";
    }
  };
  fit();
  addEventListener("resize", fit);
  return {
    destroy() {
      removeEventListener("resize", fit);
    },
  };
}
