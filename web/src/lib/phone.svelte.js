// What kind of screen this is. Both queries are repeated in app.css (search for PHONE and VIEWER
// there) and in the Downloads components: change them together.
//
// on: the phone layout (a header, sheets instead of pop-ups, tabs). A phone on its side is still a
// phone: it is wide but low, and got the desktop's three bars over a slit of files.
// compact: the viewers' short bar, also on a small tablet.
const PHONE = "(max-width: 720px), (max-width: 960px) and (max-height: 500px) and (pointer: coarse)";
const VIEWER = "(max-width: 720px), (max-width: 960px) and (pointer: coarse)";
const q = matchMedia(PHONE);
const v = matchMedia(VIEWER);

export const phone = $state({ on: q.matches, compact: v.matches });

q.addEventListener("change", () => (phone.on = q.matches));
v.addEventListener("change", () => (phone.compact = v.matches));

// The height the on-screen keyboard covers (app.css `--kb`): an iPhone does not make the page
// shorter for it, so a dialog at the bottom kept its buttons behind the keys. Android does
// (index.html, interactive-widget) and this stays 0. Not while the page is pinched larger.
const vv = window.visualViewport;
function keyboard() {
  const h = vv.scale > 1.01 ? 0 : Math.round(innerHeight - vv.height - vv.offsetTop);
  document.documentElement.style.setProperty("--kb", `${h > 80 ? h : 0}px`);
}
vv?.addEventListener("resize", keyboard);
vv?.addEventListener("scroll", keyboard);

// Which side the notch is on when the phone lies on its side (app.css `data-notch`): iOS keeps
// both sides equally clear of it. Turned to the left (90) the phone's top is at the left. With
// room taken on one side only (Android) that is the side; no room taken, or a turn nobody
// tells, and nothing is set: the insets then count as they are.
function notch() {
  const css = getComputedStyle(document.documentElement);
  const [l, r] = ["--env-l", "--env-r"].map((v) => parseFloat(css.getPropertyValue(v)) || 0);
  const turn = ((window.orientation ?? screen.orientation?.angle ?? 0) + 360) % 360;
  const side = innerWidth < innerHeight || !(l || r) ? "" : !r ? "left" : !l ? "right" : { 90: "left", 270: "right" }[turn];
  if (side) document.documentElement.dataset.notch = side;
  else delete document.documentElement.dataset.notch;
}
notch();
// turned from one side to the other the page keeps its size: no resize event; and the insets
// may follow the event
const turned = () => (notch(), setTimeout(notch, 300));
addEventListener("resize", turned);
addEventListener("orientationchange", turned);
screen.orientation?.addEventListener?.("change", turned);
