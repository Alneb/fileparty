// Batch rename (upstream's `fr_*` "batch / metadata / pattern renaming"): compute new names for
// several entries, without touching the server. BatchRename.svelte previews the result and
// renames through api.js `rename`.
//
// Two ways to name, applied to each entry in its on-screen order:
//  - "regex": `find` (a JavaScript regex, case-insensitive unless `matchCase`) replaced by
//    `replace`, where `$1`… are the capture groups (String.replace rules);
//  - "pattern": a template. `(key)` is the entry's tag `key` (from the index: `title`,
//    `artist`, `album`, `tn`, …) or one of `(name)` (the name without its extension),
//    `(ext)`, `(n)` (1, 2, … zero-padded to the count's width). Text in `[…]` is dropped
//    when a tag inside it is empty, so `[(tn). ](title)` gives "03. Song" or just "Song".
// Then optionally made Windows-safe (`<>:"\|?*` → `_`, no trailing dot or space).

const WIN_BAD = /[<>:"\\|?*]/g;

export function splitExt(name) {
  const i = name.lastIndexOf(".");
  return i > 0 ? [name.slice(0, i), name.slice(i + 1)] : [name, ""];
}

function tagValue(entry, key, n, width) {
  const [base, ext] = splitExt(entry.name);
  if (key === "name") return base;
  if (key === "ext") return ext;
  if (key === "n") return String(n).padStart(width, "0");
  const v = entry.tags?.[key] ?? entry.tags?.["." + key];
  return v == null ? "" : String(v);
}

/// One entry's name from a pattern (see the header). `n` is 1-based.
export function fromPattern(pattern, entry, n, width) {
  const fill = (s) => s.replace(/\(([a-z0-9_.]+)\)/gi, (_, k) => tagValue(entry, k.toLowerCase(), n, width));
  // optional blocks first: kept only when every tag in them has a value
  const withBlocks = pattern.replace(/\[([^\]]*)\]/g, (_, inner) => {
    const keys = [...inner.matchAll(/\(([a-z0-9_.]+)\)/gi)].map((m) => m[1].toLowerCase());
    return keys.every((k) => tagValue(entry, k, n, width) !== "") ? inner : "";
  });
  return fill(withBlocks);
}

export function windowsSafe(name) {
  return name.replace(WIN_BAD, "_").replace(/[. ]+$/, "");
}

/// New names for `entries`: [{ entry, to, error }]; `to === entry.name` means unchanged.
/// `error` is set when the new name cannot be used (empty, a slash, a clash in the batch).
export function plan(entries, opts) {
  const width = String(entries.length).length;
  let re = null;
  if (opts.mode === "regex") {
    try {
      re = new RegExp(opts.find, opts.matchCase ? "g" : "gi");
    } catch (e) {
      return entries.map((entry) => ({ entry, to: entry.name, error: "bad regex: " + e.message }));
    }
  }
  const out = entries.map((entry, i) => {
    let to;
    if (opts.mode === "regex") to = opts.find ? entry.name.replace(re, opts.replace) : entry.name;
    else {
      to = fromPattern(opts.pattern, entry, i + 1, width);
      // a pattern names the base; the extension stays unless the pattern has (ext)
      const ext = splitExt(entry.name)[1];
      if (!entry.isDir && ext && !/\(ext\)/i.test(opts.pattern)) to += "." + ext;
    }
    to = to.trim();
    if (opts.winSafe) to = windowsSafe(to);
    let error = "";
    if (!to) error = "empty name";
    else if (to.includes("/")) error = "contains /";
    else if (to === "." || to === "..") error = "not a name";
    return { entry, to, error };
  });
  // two entries ending with one name, or a new name equal to an untouched entry's
  const count = new Map();
  for (const r of out) count.set(r.to, (count.get(r.to) || 0) + 1);
  for (const r of out) if (!r.error && count.get(r.to) > 1) r.error = "same name as another";
  return out;
}

/// The order in which a batch can be renamed: `items` are { key, at, to } (the name now, the name
/// wanted). A name that another item still has is taken only after that one has moved on; items
/// that swap names go through a free name first. One { key, to } per rename.
export function steps(items) {
  const left = items.filter((x) => x.at !== x.to).map((x) => ({ ...x }));
  const used = new Set(items.flatMap((x) => [x.at, x.to]));
  const out = [];
  while (left.length) {
    const taken = new Set(left.map((x) => x.at));
    let i = left.findIndex((x) => !taken.has(x.to));
    if (i >= 0) out.push({ key: left[i].key, to: left[i].to }), left.splice(i, 1);
    else {
      // a ring: the first steps aside, which frees its name for another
      let tmp = left[0].at + ".renaming";
      while (used.has(tmp)) tmp += "_";
      used.add(tmp);
      out.push({ key: left[0].key, to: tmp });
      left[0].at = tmp;
    }
  }
  return out;
}

// ---- presets (upstream's saved `fr_` presets): named settings kept in this browser ----------
// A preset is { name, mode, find, replace, pattern, matchCase, winSafe }; the list is kept sorted
// by name, one per name (saving a name again replaces it). `store` is localStorage or a stand-in.
const PRESETS_KEY = "cpp-rename-presets";
const FIELDS = ["mode", "find", "replace", "pattern", "matchCase", "winSafe"];

export function loadPresets(store = localStorage) {
  try {
    const list = JSON.parse(store.getItem(PRESETS_KEY) || "[]");
    return Array.isArray(list) ? list.filter((p) => p && typeof p.name === "string" && p.name.trim()) : [];
  } catch {
    return []; // unreadable storage: no presets, never an error
  }
}

function writePresets(list, store) {
  try {
    store.setItem(PRESETS_KEY, JSON.stringify(list));
  } catch {
    // full or blocked storage: the preset lasts for this page only
  }
  return list;
}

/// Saves `opts` under `name` (trimmed), replacing a preset of that name; returns the new list.
export function savePreset(name, opts, store = localStorage) {
  name = String(name || "").trim();
  if (!name) return loadPresets(store);
  const p = { name };
  for (const k of FIELDS) p[k] = opts[k];
  const list = loadPresets(store).filter((x) => x.name !== name);
  list.push(p);
  list.sort((a, b) => a.name.localeCompare(b.name));
  return writePresets(list, store);
}

export function deletePreset(name, store = localStorage) {
  return writePresets(loadPresets(store).filter((x) => x.name !== name), store);
}
