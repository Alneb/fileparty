// Minimal ANSI SGR -> HTML renderer for the text reader (logs etc).
// Handles colors (16), bold/italic/underline; other escapes are stripped.

const COLORS = {
  30: "#3f4451", 31: "#e06c75", 32: "#98c379", 33: "#e5c07b",
  34: "#61afef", 35: "#c678dd", 36: "#56b6c2", 37: "#d7dae0",
  90: "#6f7686", 91: "#ff7b86", 92: "#a9d47f", 93: "#f0cf8a",
  94: "#74bdf2", 95: "#d58ae8", 96: "#6cc8d5", 97: "#ffffff",
};

const escHtml = (t) =>
  t.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

export function hasAnsi(s) {
  return /\x1b\[[0-9;]*m/.test(s);
}

export function ansiToHtml(s) {
  const parts = s.split(/\x1b\[([0-9;]*)m/);
  const st = { fg: null, bg: null, b: false, i: false, u: false };
  let out = "";
  for (let i = 0; i < parts.length; i++) {
    if (i % 2 === 0) {
      // strip any remaining non-SGR escape sequences
      const t = escHtml(parts[i].replace(/\x1b\[[0-9;?]*[A-Za-z]/g, ""));
      if (!t) continue;
      let css = "";
      if (st.fg) css += `color:${st.fg};`;
      if (st.bg) css += `background:${st.bg};`;
      if (st.b) css += "font-weight:bold;";
      if (st.i) css += "font-style:italic;";
      if (st.u) css += "text-decoration:underline;";
      out += css ? `<span style="${css}">${t}</span>` : t;
    } else {
      const codes = parts[i] === "" ? [0] : parts[i].split(";").map(Number);
      for (const c of codes) {
        if (c === 0) Object.assign(st, { fg: null, bg: null, b: false, i: false, u: false });
        else if (c === 1) st.b = true;
        else if (c === 3) st.i = true;
        else if (c === 4) st.u = true;
        else if (c === 22) st.b = false;
        else if (c === 23) st.i = false;
        else if (c === 24) st.u = false;
        else if (c === 39) st.fg = null;
        else if (c === 49) st.bg = null;
        else if (COLORS[c]) st.fg = COLORS[c];
        else if (COLORS[c - 10]) st.bg = COLORS[c - 10];
      }
    }
  }
  return out;
}
