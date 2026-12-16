import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const pick = (name, args) => {
  const m = js.match(new RegExp(` {2}function ${name}\\(${args}\\) \\{\\n[\\s\\S]*?\\n {2}\\}\\n`));
  if (!m) throw new Error(`${name} not found in overlay.js`);
  return m[0];
};
const sendRects = pick("sendRects", "");
const physicalRects = pick("physicalRects", "list, dpr");

const box = (left, top, width, height) => ({ left, top, width, height });
const el = (rect, { display = "block", classes = [] } = {}) => ({
  display,
  getBoundingClientRect: () => rect,
  classList: { contains: (c) => classes.includes(c) },
});

function run({ focus = false, overlay, qwin, dragging = false, shape = true, dpr = 1, drawn = [] }) {
  const toolbar = el(box(600, 14, 720, 48));
  const posts = [];
  const doc = {
    querySelector: (s) =>
      s === ".toolbar.focus" ? (focus ? toolbar : null) : s === ".toolbar" ? toolbar : s === ".overlay" ? overlay || null : null,
  };
  const win = { ipc: {}, __lmaShape: shape, devicePixelRatio: dpr };
  new Function(
    "window",
    "document",
    "$",
    "getComputedStyle",
    "post",
    "dragging",
    "innerWidth",
    "innerHeight",
    "shapeRects",
    `${physicalRects}\n${sendRects}\n sendRects();`,
  )(
    win,
    doc,
    (id) => (id === "qwin" ? qwin || null : null),
    (e) => ({ display: e.display }),
    (m) => posts.push(m),
    dragging,
    1920,
    1080,
    () => drawn,
  );
  return posts;
}

const shapeOf = (posts) => posts.find((p) => p.op === "shape");
const panel = el(box(600, 70, 720, 300));
const drawn = [[574, -12, 772, 408]];

{
  const s = shapeOf(run({ overlay: panel, drawn }));
  assert.deepEqual(s.rects, drawn, "the drawn parts stay drawn");
  assert.deepEqual(s.click, [], "with focus off nothing on the panel takes a click");
}

{
  const s = shapeOf(run({ focus: true, overlay: panel, drawn }));
  assert.deepEqual(s.rects, drawn);
  assert.deepEqual(
    s.click,
    [
      [600, 14, 720, 48],
      [600, 70, 720, 300],
    ],
    "with focus on the toolbar and the panel take clicks",
  );
}

{
  const s = shapeOf(run({ focus: true, overlay: el(box(600, 70, 720, 300), { display: "none" }), drawn }));
  assert.deepEqual(s.click, [[600, 14, 720, 48]], "a hidden panel takes no clicks even with focus on");
}

{
  const s = shapeOf(run({ qwin: el(box(700, 400, 500, 60), { classes: ["show"] }), drawn }));
  assert.deepEqual(s.click, [[700, 400, 500, 60]], "an open question box takes clicks even with focus off");
}

{
  const s = shapeOf(run({ qwin: el(box(700, 400, 500, 60)), drawn }));
  assert.deepEqual(s.click, [], "a closed question box takes no clicks");
}

{
  const s = shapeOf(run({ focus: true, overlay: panel, dpr: 1.5, drawn: [[10, 10, 20, 20]] }));
  assert.deepEqual(s.rects, [[15, 15, 30, 30]], "drawn parts are in device pixels");
  assert.deepEqual(
    s.click,
    [
      [900, 21, 1080, 72],
      [900, 105, 1080, 450],
    ],
    "clickable parts are in device pixels",
  );
}

{
  const s = shapeOf(run({ dragging: true, overlay: panel, drawn }));
  assert.deepEqual(s.rects, [[0, 0, 1920, 1080]], "while dragging the whole window is drawn");
  assert.deepEqual(s.click, [[0, 0, 1920, 1080]], "while dragging the whole window takes the mouse");
}

{
  const posts = run({ shape: false, focus: true, overlay: panel, drawn });
  assert.equal(shapeOf(posts), undefined, "without window shapes no shape is sent");
  assert.equal(posts.length, 1, "the input rects are still sent");
}

console.log("click rects: ok");
