// What src/emmet.rs asks of the engine in emmet.js (`E`). Tab stops come out as LSP snippet fields.
const escaped = (text) => text.replace(/[\\$}]/g, "\\$&");
const field = (index, placeholder) => (placeholder ? `\${${index}:${escaped(placeholder)}}` : `\${${index}}`);

function config(type, syntax, fields) {
  return {
    type,
    syntax,
    options: {
      "output.field": fields ? field : () => "",
      "output.text": fields ? escaped : (text) => text,
      "output.indent": "\t",
      // JSX has no void elements: `<img />`.
      ...(syntax === "jsx" ? { "output.selfClosingStyle": "xhtml" } : {}),
    },
  };
}

// Elements an abbreviation may repeat, except one per line of the wrapped text.
const MAX_REPEAT = 10000;
const operators = (abbr) => abbr.replace(/\\[\s\S]|\{[^}]*\}|\[[^\]]*\]/g, "");
const repeats = (abbr, implicit) =>
  [...operators(abbr).matchAll(/\*(\d*)/g)].reduce((n, m) => n * (m[1] ? Number(m[1]) || 1 : implicit), 1);

let known = null;
/** The CSS properties the engine's snippets define. */
function knownProperties() {
  if (known) return known;
  const values = Object.values(E.resolveConfig({ type: "stylesheet", syntax: "css" }).snippets);
  known = new Set(values.map((value) => /^([a-z][a-z-]*)(?:\s*:|$)/.exec(value)?.[1]).filter(Boolean));
  return known;
}

/** The abbreviation that ends at `col` of `line`, expanded. */
function expand({ line, col, type, syntax, unknown }) {
  const found = E.extract(line, col, { type, lookAhead: true });
  const abbr = found?.abbreviation ?? "";
  // A bare number or a closing tag is never meant as an abbreviation.
  if (!abbr.trim() || /^\d/.test(abbr) || abbr.startsWith("/")) return null;
  if (type === "markup" && repeats(abbr, 1) > MAX_REPEAT) return null;
  const options = config(type, syntax, true);
  let snippet;
  if (type === "stylesheet" && !unknown) {
    const resolved = E.resolveConfig(options);
    const nodes = E.parseStylesheet(abbr, resolved);
    if (nodes.some((node) => node.name !== undefined && !knownProperties().has(node.name))) return null;
    snippet = E.stringifyStylesheet(nodes, resolved);
  } else {
    snippet = E.default(abbr, options);
  }
  if (!snippet || (type === "stylesheet" && !/[:;]/.test(snippet))) return null;
  return { from: found.start, to: found.end, snippet };
}

/** The HTML of `abbr` without tab stops. */
const html = ({ abbr }) => E.default(abbr, config("markup", "html", false));

const VOID = new Set("area base br col embed hr img input link meta param source track wbr".split(" "));
// What the engine turns into an `href` when it wraps it with `a`.
const LINK = /^(?:(?:(?:https?:|ftp:|file:)?\/\/|(?:www|ftp)\.)\S*|[a-z0-9._%+-]+@[a-z0-9.-]+\.[a-z]{2,5})$/;
// Stands for a `"` of the wrapped text, which has to be escaped only in an attribute.
const QUOTE = "\uE002";

/** `text` in the innermost element of `abbr`, or line by line in one with a `*` without a count (`ul>li*`). */
function wrap({ abbr, text, syntax }) {
  if (!abbr || /^\d/.test(abbr)) return null;
  const byLine = /\*(?!\d)/.test(operators(abbr));
  const lines = () => text.split("\n").map((line) => line.trim()).filter(Boolean);
  const parts = byLine ? lines() : [text];
  if (repeats(abbr, parts.length) > Math.max(MAX_REPEAT, parts.length)) return null;
  const base = config("markup", syntax, true);
  const around = (wrapped) =>
    // Without `markup.href`, `a` gets an empty `href` that has no tab stop.
    E.default(abbr, { ...base, text: wrapped, options: { ...base.options, "markup.href": LINK.test(text) } });
  // The engine drops the text (`lorem`), repeats it (`!`) or puts it into a void element (`br`).
  const probe = around(parts.map((_, i) => `\uE000${i}\uE001`));
  const found = [...probe.matchAll(/\uE000(\d+)\uE001(?:\s*<\/([^>]*)>)?/g)];
  const placed =
    new Set(found.map((m) => m[1])).size === parts.length &&
    // `$#` puts it anywhere, any number of times.
    (abbr.includes("$#") || (found.length === parts.length && found.every((m) => m[2] && !VOID.has(m[2]))));
  if (!placed) return null;
  return around(parts.map((part) => part.replaceAll('"', QUOTE)))
    .replace(/="[^"]*"/g, (value) => value.replaceAll(QUOTE, "&quot;"))
    .replaceAll(QUOTE, '"');
}

const calls = { expand, html, wrap };
return (name, argument) => {
  try {
    return JSON.stringify(calls[name](JSON.parse(argument)) ?? null);
  } catch {
    return "null";
  }
};
