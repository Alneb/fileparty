// Big folders render progressively: the grid and the list draw the first STEP entries, then STEP
// more each time the end comes near (a sentinel after the last one). A folder of 5000 photos took
// 2.6 s to render in full on a desktop (several times that on a phone) before anything showed;
// the first screen now costs the same whatever the folder's size (120 fill any screen; 300 took
// three times as long to appear). Everything that works on the
// listing's data (select all, sort, search, keyboard navigation, shift-ranges) is unaffected;
// only what is drawn waits. FileGrid / FileList keep their own `limit`.
export const STEP = 120;

/// `use:nearEnd={more}`: calls `more()` while the node is within ~2 screens of its scroll
/// container's view, re-checking after each call (an observer fires only on a change, and the
/// node may still be near after STEP more rows are drawn).
export function nearEnd(node, more) {
  let fn = more;
  const root = node.closest(".content") || null;
  const io = new IntersectionObserver(
    ([e]) => {
      if (!e.isIntersecting) return;
      fn();
      requestAnimationFrame(() => {
        io.unobserve(node);
        io.observe(node);
      });
    },
    { root, rootMargin: "200% 0px" }
  );
  io.observe(node);
  return {
    update(next) {
      fn = next;
    },
    destroy() {
      io.disconnect();
    },
  };
}

/// The folder an entry list belongs to (its first entry's parent): a new folder starts again
/// from STEP rows.
export function folderOf(entries) {
  const v = entries[0]?.vpath || "";
  return v.replace(/\/?[^/]*\/?$/, "");
}
