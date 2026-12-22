// Whether the phone layout is on: a header, a sheet instead of a pop-up, and tabs along the
// bottom. The same width as app.css's phone rules (`@media (max-width: 720px)`): change both.
const q = matchMedia("(max-width: 720px)");

export const phone = $state({ on: q.matches });

q.addEventListener("change", () => (phone.on = q.matches));
