// The one markdown renderer for every place the app shows markdown it did not write: folder
// READMEs, the Lightbox .md view, the Editor preview.
//
// Markdown files are written by whoever may upload, and the result goes into the app's own
// page with {@html}, so a README must not be able to run anything as the viewer:
//  - raw HTML inside the markdown (`<img onerror=…>`, `<script>`, `<iframe>`) is shown as
//    text, not parsed (marked passes it through by default);
//  - link and image URLs are kept only for safe schemes (http(s), mailto, relative paths,
//    #anchors); `javascript:`, `data:`, `vbscript:` … become plain text.
// Raw HTML is what prologues/epilogues are for; those render in a sandboxed iframe instead
// (Readme.svelte).

import { Marked } from "marked";

const esc = (s) =>
  String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

/// A URL is safe when it has no scheme (relative, `/abs`, `#frag`, `?q`) or an allowed one.
/// Control characters and whitespace are stripped first: browsers ignore them inside a scheme
/// (`java\tscript:` runs).
export function safeUrl(href) {
  const u = String(href ?? "").replace(/[\u0000- \u007f]/g, "");
  const m = /^([a-z][a-z0-9+.-]*):/i.exec(u);
  if (!m) return true;
  return ["http", "https", "mailto"].includes(m[1].toLowerCase());
}

const md = new Marked({
  gfm: true,
  breaks: false,
  renderer: {
    html({ text }) {
      return esc(text);
    },
    link({ href, title, tokens }) {
      const inner = this.parser.parseInline(tokens);
      if (!safeUrl(href)) return inner;
      const t = title ? ` title="${esc(title)}"` : "";
      return `<a href="${esc(href)}"${t} rel="noopener noreferrer">${inner}</a>`;
    },
    image({ href, title, text }) {
      if (!safeUrl(href)) return esc(text);
      const t = title ? ` title="${esc(title)}"` : "";
      return `<img src="${esc(href)}" alt="${esc(text)}"${t}>`;
    },
  },
});

export function renderMarkdown(text) {
  return md.parse(String(text ?? ""));
}
