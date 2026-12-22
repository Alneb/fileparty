// Server refusals in plain words, for the messages after a move, copy or delete. The server's
// text is short and technical ("HTTP 400: mv2: target file exists"); the common cases are
// recognised by shape (a word in the text or the status), and anything else keeps the server's
// own words without the "HTTP 400:" and "mv2:" prefixes, so nothing is hidden.
const KNOWN = [
  // first: "does not exist" would otherwise read as "exists"
  [/\bHTTP 404\b|not found|no such file|does ?n[o']t exist/i, "it is no longer there (moved or deleted elsewhere?)"],
  [/\bexists?\b|already there/i, "a file or folder with that name is already there"],
  [/parent into (a )?sub ?folder|into itself/i, "a folder cannot go inside itself"],
  [/no space|ENOSPC|disk (is )?full/i, "the disk is full"],
  [/\bHTTP 413\b|too (big|large)/i, "it is too big for the server"],
];

/// The reason an operation failed, for a person (`err`: an Error or a string).
export function plainError(err) {
  const msg = String(err?.message ?? err ?? "").trim();
  for (const [re, text] of KNOWN) if (re.test(msg)) return text;
  return msg.replace(/^HTTP \d{3}:\s*/, "").replace(/^[a-z]+\d?:\s*/, "") || "unknown error";
}
