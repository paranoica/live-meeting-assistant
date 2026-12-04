import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, "overlay.js"), "utf8");

function grab(re, what) {
  const m = html.match(re);
  if (!m) throw new Error("not found in overlay.js: " + what);
  return m[0];
}

const elFn = grab(/function el\(tag, cls\) \{[\s\S]*?\}/, "el");
const renderChunk = grab(
  /var common = [\s\S]*?card\._blockKeys = keys;\n {2}\}/,
  "render block (common..streamBlocks)",
);

const dom = new JSDOM("<!DOCTYPE html><body></body>");

function buildApi() {
  const make = new Function(
    "document",
    "NodeFilter",
    `${elFn}\n${renderChunk}\n` +
      "return { el, inline, highlight, splitBlocks, renderBlock, blockKey, markdown, streamBlocks };",
  );
  return make(dom.window.document, dom.window.NodeFilter);
}

const api = buildApi();

function fullHtml(answer) {
  const box = api.el("div");
  box.append(api.markdown(answer));
  return box.innerHTML;
}

function streamedHtml(answer, chunker) {
  const card = api.el("div");
  const body = api.el("div", "body");
  card.append(body);
  let acc = "";
  for (const piece of chunker(answer)) {
    acc += piece;
    api.streamBlocks(card, acc);
  }
  if (acc !== answer) api.streamBlocks(card, answer);
  return body.innerHTML;
}

const byChar = (s) => Array.from(s);
const byN = (n) => (s) => {
  const out = [];
  for (let i = 0; i < s.length; i += n) out.push(s.slice(i, i + n));
  return out;
};
const byWord = (s) => s.split(/(\s+)/).filter((x) => x.length);
const whole = (s) => [s];

let pass = 0;
function check(name, fn) {
  fn();
  pass++;
}

check("empty answer renders nothing", () => {
  assert.equal(fullHtml(""), "");
});

check("paragraph", () => {
  assert.equal(fullHtml("hello world"), "<p>hello world</p>");
});

check("soft-wrapped lines join into one paragraph with a space", () => {
  assert.equal(fullHtml("line one\nline two"), "<p>line one line two</p>");
});

check("blank line splits paragraphs", () => {
  assert.equal(fullHtml("a\n\nb"), "<p>a</p><p>b</p>");
});

check("bold, italic, inline code", () => {
  assert.equal(fullHtml("**b**"), "<p><strong>b</strong></p>");
  assert.equal(fullHtml("*i*"), "<p><em>i</em></p>");
  assert.equal(fullHtml("`c`"), "<p><code>c</code></p>");
});

check("headings, capped at h3", () => {
  assert.equal(fullHtml("# T"), "<h1>T</h1>");
  assert.equal(fullHtml("## T"), "<h2>T</h2>");
  assert.equal(fullHtml("###### T"), "<h3>T</h3>");
});

check("unordered list", () => {
  assert.equal(fullHtml("- a\n- b"), "<ul><li>a</li><li>b</li></ul>");
});

check("ordered list keeps its start", () => {
  assert.equal(fullHtml("2. a\n3. b"), '<ol start="2"><li>a</li><li>b</li></ol>');
});

check("horizontal rule", () => {
  assert.equal(fullHtml("---"), "<hr>");
});

check("fenced code block", () => {
  const out = fullHtml("```\nplain\n```");
  assert.equal(out, "<pre><code>plain</code></pre>");
});

check("splitBlocks: closed vs unclosed fence", () => {
  const closed = api.splitBlocks("```\nx\n```");
  assert.equal(closed.length, 1);
  assert.equal(closed[0].type, "code");
  assert.equal(closed[0].closed, true);
  assert.deepEqual(closed[0].inner, ["x"]);

  const open = api.splitBlocks("```\nx");
  assert.equal(open.length, 1);
  assert.equal(open[0].type, "code");
  assert.equal(open[0].closed, false);
  assert.deepEqual(open[0].inner, ["x"]);
});

check("blockKey distinguishes different content and the closed flag", () => {
  const [p1] = api.splitBlocks("alpha");
  const [p2] = api.splitBlocks("beta");
  assert.notEqual(api.blockKey(p1), api.blockKey(p2));

  const [cOpen] = api.splitBlocks("```\nx");
  const [cClosed] = api.splitBlocks("```\nx\n```");
  assert.notEqual(api.blockKey(cOpen), api.blockKey(cClosed));

  const [pA] = api.splitBlocks("same");
  const [pB] = api.splitBlocks("same");
  assert.equal(api.blockKey(pA), api.blockKey(pB));
});

const answers = [
  "just a short sentence",
  "first paragraph\n\nsecond paragraph here",
  "a mix of **bold** and *italic* and `code` inline",
  "# Heading\n\nbody text under it\n\n- one\n- two\n- three",
  "intro line\n\n```\ndef f(x):\n    return x + 1\n```\n\nafter the code",
  "1. first\n2. second\n3. third",
  "text then a rule\n\n---\n\nmore text",
  "line\n\n```\nunterminated code block still open",
  "trailing spaces at end   ",
  "",
];
const chunkers = [byChar, byN(3), byN(7), byWord, whole];

check("fast path: streaming any chunking converges to the one-shot render", () => {
  for (const answer of answers) {
    const want = fullHtml(answer);
    for (const chunker of chunkers) {
      const got = streamedHtml(answer, chunker);
      assert.equal(
        got,
        want,
        `fast mismatch for answer=${JSON.stringify(answer)} chunker=${chunker.name || "anon"}`,
      );
    }
  }
});

console.log(`ok: ${pass} checks passed`);
