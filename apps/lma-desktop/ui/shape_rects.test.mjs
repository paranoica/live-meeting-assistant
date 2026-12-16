import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const m = js.match(/ {2}function shapeRects\(\) \{\n[\s\S]*?\n {2}\}\n/);
if (!m) throw new Error("shapeRects not found in overlay.js");
const p = js.match(/ {2}function physicalRects\(list, dpr\) \{\n[\s\S]*?\n {2}\}\n/);
if (!p) throw new Error("physicalRects not found in overlay.js");
const physicalRects = new Function(`${p[0]}\n return physicalRects;`)();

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
  [[584, -12, 752, 352]],
  "the panel gets a margin for its shadow",
);

assert.deepEqual(run({ app: node(box(610, 14, 700, 300), "none") }), [], "a hidden panel adds nothing");
assert.deepEqual(run({ app: node(box(610, 14, 0, 300)) }), [], "a collapsed panel adds nothing");

const card = node(box(800, 400, 320, 120));
assert.deepEqual(
  run({ app: node(box(610, 14, 700, 300), "none"), splash: node(box(0, 0, 1920, 1080), "flex", { ".bcard": card }) }),
  [[704, 304, 512, 312]],
  "during warm-up only the splash card shows, not the whole screen",
);
assert.deepEqual(
  run({ splash: node(box(0, 0, 1920, 1080), "none", { ".bcard": card }) }),
  [],
  "a closed splash adds nothing",
);

assert.deepEqual(
  run({ app: node(box(610, 14, 700, 300)), "stealth-probe": node(box(0, 0, 1920, 1080)) }, 1920, 1080),
  [[584, -12, 752, 352], [0, 0, 1920, 1080]],
  "the stealth probe must cover the whole window",
);
assert.deepEqual(
  run({ "stealth-probe": node(box(0, 0, 1920, 1080), "none"), "stealth-result": node(box(10, 1000, 1900, 40)) }),
  [[6, 996, 1908, 48]],
  "the stealth result shows after the probe is gone",
);

const app = node(box(320, 14, 640, 49));
assert.deepEqual(
  run({ app, toolbar: node(box(245, 14, 789, 49), "inline-flex") }),
  [[294, -12, 692, 101], [203, -28, 873, 133]],
  "a toolbar wider than the panel is covered on both ends, with room for its shadow",
);
assert.deepEqual(
  run({ app, qwin: node(box(425, 80, 430, 120), "flex") }),
  [[294, -12, 692, 101], [363, 18, 554, 244]],
  "the open question window keeps its deep shadow",
);
assert.deepEqual(run({ app, qwin: node(box(425, 80, 430, 120), "none") }), [[294, -12, 692, 101]]);
assert.deepEqual(
  run({ splash: node(box(0, 0, 1280, 800), "flex", { ".bcard": card }) }),
  [[704, 304, 512, 312]],
  "the splash card glow is not cut",
);

assert.deepEqual(physicalRects([[10, 20, 30, 40]], 1), [[10, 20, 30, 40]]);
assert.deepEqual(physicalRects([[10, 20, 30, 40]], 2), [[20, 40, 60, 80]]);
assert.deepEqual(physicalRects([[1, 1, 1, 1]], 1.5), [[1, 1, 2, 2]], "a partly covered device pixel is in");
assert.deepEqual(physicalRects([[-18, -3, 5, 5]], 1.25), [[-23, -4, 7, 7]]);
assert.deepEqual(physicalRects([], 2), []);
for (const bad of [0, -1, NaN, undefined, Infinity]) {
  assert.deepEqual(physicalRects([[0, 0, 10, 10]], bad), [[0, 0, 10, 10]], `scale ${bad} falls back to 1`);
}

console.log("shape rects: ok");
