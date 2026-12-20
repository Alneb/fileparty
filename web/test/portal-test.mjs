// The ?authportal / ?shr overrides come from links anyone can send and are persisted, so the
// app must keep only safe values (docs/SECURITY.md §65): a `javascript:` portal ran script in
// the app's origin at the next log in / log out, a foreign portal was a phishing page, and a
// `\host` share prefix made share links point to another site.
//   node test/portal-test.mjs
const store = (init = {}) => {
  const m = new Map(Object.entries(init));
  return {
    getItem: (k) => (m.has(k) ? m.get(k) : null),
    setItem: (k, v) => m.set(k, String(v)),
    removeItem: (k) => m.delete(k),
  };
};
// the page as a crafted link opens it: both overrides set to something hostile
globalThis.location = {
  search: "?authportal=" + encodeURIComponent("javascript:alert(document.domain)//") + "&shr=" + encodeURIComponent("\\evil.example") +
    "&server=" + encodeURIComponent("https://evil.example"),
  hash: "", pathname: "/files/", hostname: "files.example.org",
  origin: "https://files.example.org", href: "https://files.example.org/files/",
};
globalThis.history = { replaceState() {} };
globalThis.localStorage = store();
globalThis.sessionStorage = store();
globalThis.window = { crypto: globalThis.crypto };
globalThis.$state ??= (x) => x;
// the user is asked before a link switches servers; here they say no
let asked = "";
globalThis.confirm = (m) => { asked = m; return false; };
globalThis.$effect ??= Object.assign(() => {}, { root: () => () => {} });

const api = await import("../src/lib/api.js");

let pass = 0, fail = 0;
function check(name, ok, detail = "") {
  if (ok) { pass++; console.log(`  ok   ${name}`); }
  else { fail++; console.log(`  FAIL ${name}${detail ? " — " + detail : ""}`); }
}

check("a link's ?server= asks first", asked.includes("https://evil.example"), asked);
check("…and, declined, the app stays on its own server", api.API_BASE === "" && localStorage.getItem("cpp-server") === null,
  `${api.API_BASE} / ${localStorage.getItem("cpp-server")}`);
for (const bad of ["javascript:alert(1)", "data:text/html,x", "https://u:p@host.example", "nope"]) {
  check(`?server=${bad} is not a server`, api.cleanServer(bad) === "", api.cleanServer(bad));
}
check("a server address is cleaned to origin + path", api.cleanServer("https://Host.example:3923/cp/") === "https://host.example:3923/cp");

check("a javascript: portal from the link is not stored", localStorage.getItem("cpp-auth-portal") === null,
  String(localStorage.getItem("cpp-auth-portal")));
check("a \\host share prefix from the link is not stored", localStorage.getItem("cpp-shr") === null,
  String(localStorage.getItem("cpp-shr")));
check("the portal falls back to auth.<parent>", api.authPortalUrl().startsWith("https://auth.example.org/?rd="),
  api.authPortalUrl());

// what an older build may already have stored is checked again when used
for (const bad of [
  "javascript:alert(1)//", "JaVaScRiPt:alert(1)", "data:text/html,<script>1</script>",
  "https://evil.example", "https://example.org.evil.example", "https://user:pw@auth.example.org",
  "//evil.example", "not a url",
]) {
  localStorage.setItem("cpp-auth-portal", bad);
  check(`stored portal ${JSON.stringify(bad)} is ignored`, api.authLogoutUrl().startsWith("https://auth.example.org/logout?rd="),
    api.authLogoutUrl());
}
for (const [good, want] of [
  ["https://auth.example.org", "https://auth.example.org/?rd="],
  ["https://sso.example.org/portal/", "https://sso.example.org/portal/?rd="],
  ["https://example.org", "https://example.org/?rd="],
  ["http://files.example.org:9091", "http://files.example.org:9091/?rd="],
]) {
  localStorage.setItem("cpp-auth-portal", good);
  check(`portal on this site ${good} is used`, api.authPortalUrl().startsWith(want), api.authPortalUrl());
}

for (const bad of ["\\evil.example", "/\\evil", "a//b", "..", "a/../b", "x y", "%2f"]) {
  check(`share prefix ${JSON.stringify(bad)} is refused`, api.cleanShr(bad) === "", api.cleanShr(bad));
}
for (const [good, want] of [["share", "share"], ["/s/", "s"], ["my-shares/v2", "my-shares/v2"]]) {
  check(`share prefix ${good} is kept`, api.cleanShr(good) === want, api.cleanShr(good));
}
localStorage.setItem("cpp-shr", "\\evil.example");
check("a stored bad share prefix falls back to 'share'", api.shrPrefix() === "share", api.shrPrefix());

console.log(`\n${pass} passed, ${fail} failed`);
process.exit(fail ? 1 : 0);
