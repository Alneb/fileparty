// The search form → the server's query language (upstream browser.js's form builder;
// grammar: crates/fp-db/src/query.rs). Every field is optional; filled ones are and-ed.
//
//   size min/max (MiB), modified after/before, uploaded after/before (YYYY-MM-DD[ hh:mm]):
//     size >= 5, date <= "2024-01-31", up_at >= "2024-01-01"
//   path / name / tags: space-separated words, each "contains" (`*word*`); `-word` negates,
//     `^word` anchors at the start, `word$` at the end; "quoted words" keep their spaces.
//   adv: raw `key op value` terms, e.g. `.dur>300 artist=nhato` (spaces become "and").

const q = (v) => '"' + String(v).replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"';

/// Words of a field: whitespace-separated, "double quotes" keep spaces together.
export function words(s) {
  const out = [];
  const re = /"((?:[^"\\]|\\.)*)"|(\S+)/g;
  let m;
  while ((m = re.exec(s || ""))) out.push(m[1] != null ? m[1].replace(/\\"/g, '"') : m[2]);
  return out;
}

function likeTerm(key, w) {
  let not = "";
  if (w.startsWith("-") && w.length > 1) {
    not = "not ";
    w = w.slice(1);
  }
  const start = w.startsWith("^");
  const end = w.endsWith("$") && w.length > 1;
  w = w.slice(start ? 1 : 0, end ? -1 : undefined);
  return `${not}${key} like ${q((start ? "" : "*") + w + (end ? "" : "*"))}`;
}

/// The query for a filled form, or "" when every field is empty.
export function formQuery(f) {
  const t = [];
  const num = (v) => String(v ?? "").trim();
  if (num(f.szl)) t.push(`size >= ${Number(num(f.szl))}`);
  if (num(f.szu)) t.push(`size <= ${Number(num(f.szu))}`);
  for (const [k, col, op] of [["dtl", "date", ">="], ["dtu", "date", "<="], ["utl", "up_at", ">="], ["utu", "up_at", "<="]])
    if (num(f[k])) t.push(`${col} ${op} ${q(num(f[k]).replace("T", " "))}`);
  for (const key of ["path", "name", "tags"]) for (const w of words(f[key])) t.push(likeTerm(key, w));
  if (num(f.adv))
    t.push(
      words(f.adv)
        .map((w) => w.replace(/^([^=!<>]+)(==|!=|>=|<=|=|>|<)(.*)$/, (_, k, op, v) => `${k} ${op} ${q(v)}`))
        .join(" and ")
    );
  return t.join(" and ");
}
