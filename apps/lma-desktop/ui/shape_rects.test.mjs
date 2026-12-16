import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const m = js.match(/ {2}function shapeRects\(\) \{\n[\s\S]*?\n {2}\}\n/);
if (!m) throw new Error("shapeRects not found in overlay.js");

function node(rect, display = "block", kids = {}) {
  return { rect, display, getBoundingClientRect: () => rect, querySelector: (s) => kids[s] || null };
}

function run(nodes, vw = 1920, vh = 1080) {
  const fn = new Function(
    "$",
    "getComputedStyle",
    "innerWidth",
    "innerHeight",
    `${m[0]}\n return shapeRects();`,
  );
  return fn((id) => nodes[id] || null, (e) => ({ display: e.display }), vw, vh);
}

const box = (left, top, width, height) => ({ left, top, width, height });

assert.deepEqual(run({}), [], "nothing on screen gives an empty shape");

assert.deepEqual(
  run({ app: node(box(610, 14, 700, 300.4)) }),
  [[592, -4, 736, 336]],
  "the panel gets a margin for its shadow",
);

assert.deepEqual(run({ app: node(box(610, 14, 700, 300), "none") }), [], "a hidden panel adds nothing");
assert.deepEqual(run({ app: node(box(610, 14, 0, 300)) }), [], "a collapsed panel adds nothing");

const card = node(box(800, 400, 320, 120));
assert.deepEqual(
  run({ app: node(box(610, 14, 700, 300), "none"), splash: node(box(0, 0, 1920, 1080), "flex", { ".bcard": card }) }),
  [[760, 360, 400, 200]],
  "during warm-up only the splash card shows, not the whole screen",
);
assert.deepEqual(
  run({ splash: node(box(0, 0, 1920, 1080), "none", { ".bcard": card }) }),
  [],
  "a closed splash adds nothing",
);

assert.deepEqual(
  run({ app: node(box(610, 14, 700, 300)), "stealth-probe": node(box(0, 0, 1920, 1080)) }, 1920, 1080),
  [[592, -4, 736, 336], [0, 0, 1920, 1080]],
  "the stealth probe must cover the whole window",
);
assert.deepEqual(
  run({ "stealth-probe": node(box(0, 0, 1920, 1080), "none"), "stealth-result": node(box(10, 1000, 1900, 40)) }),
  [[6, 996, 1908, 48]],
  "the stealth result shows after the probe is gone",
);

console.log("shape rects: ok");
