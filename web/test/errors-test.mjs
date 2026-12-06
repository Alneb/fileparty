// Unit tests for src/lib/errors.js (server refusals in plain words), plain node.
import { plainError } from "../src/lib/errors.js";
let fails = 0;
const eq = (name, got, want) => {
  const ok = got === want;
  if (!ok) fails++;
  console.log(`  ${ok ? "ok  " : "FAIL"} ${name}${ok ? "" : `\n       got  ${got}\n       want ${want}`}`);
};
eq("target exists (fileparty and upstream)", plainError(new Error("HTTP 400: mv2: target file exists")), "a file or folder with that name is already there");
eq("folder into itself", plainError(new Error("HTTP 400: mv: cannot move parent into subfolder")), "a folder cannot go inside itself");
eq("gone", plainError(new Error("HTTP 404: ")), "it is no longer there (moved or deleted elsewhere?)");
eq("does not exist is not 'already there'", plainError(new Error("HTTP 400: source does not exist")), "it is no longer there (moved or deleted elsewhere?)");
eq("disk full", plainError("HTTP 500: OSError: [Errno 28] No space left on device"), "the disk is full");
eq("unknown: the server's words without prefixes", plainError(new Error("HTTP 400: mv: source folder contains other volumes")), "source folder contains other volumes");
eq("empty", plainError(new Error("")), "unknown error");
console.log(fails ? `${fails} FAILED` : "all passed");
process.exit(fails ? 1 : 0);
