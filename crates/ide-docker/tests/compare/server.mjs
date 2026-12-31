// Records what dockerfile-language-server says about the shared Dockerfiles, for tests/dockerfile.rs.
//   npm i dockerfile-utils@0.16.3 vscode-languageserver-textdocument   (in any folder)
//   NODE_PATH=<that folder>/node_modules node server.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const { validate } = require("dockerfile-utils");
const here = new URL("../fixtures/dockerfile/", import.meta.url);
const cases = readFileSync(new URL("cases.txt", here), "utf8").split(/^=== /m).slice(1);
const lines = cases.map((text) => {
  const end = text.indexOf("\n");
  const found = validate(text.slice(end + 1), {}).map((d) => ({
    line: d.range.start.line,
    end: d.range.end.line,
    code: d.code,
    severity: d.severity,
    message: d.message,
  }));
  return `${JSON.stringify(text.slice(0, end))}: ${JSON.stringify(found)}`;
});
writeFileSync(new URL("server.json", here), `{\n${lines.join(",\n")}\n}\n`);
