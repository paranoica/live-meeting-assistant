import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");

function grab(re, what) {
  const m = js.match(re);
  if (!m) throw new Error("not found in overlay.js: " + what);
  return m[0];
}

const consts = grab(/var GW_MIN = \d+, GW_MAX = \d+, gX = -?\d+, gY = \d+, gW = \d+, dragging = false;/, "geometry vars");
const fns = ["clampGeom", "applyGeom", "geom", "view", "anchorX", "persistGeom", "sendRects", "startGeomDrag"].map((n) =>
  grab(new RegExp(`function ${n}\\([^)]*\\) \\{\\n[\\s\\S]*?\\n {2}\\}`), n),
);

function make(vw, vh) {
  const style = {};
  const classes = new Set(["animating", "focus"]);
  const app = {
    style,
    classList: { remove: (c) => classes.delete(c), add: (c) => classes.add(c), contains: (c) => classes.has(c) },
    getBoundingClientRect: () => visualRect(style, vw),
  };
  const listeners = {};
  const frames = [];
  const document = {
    addEventListener: (t, f) => { listeners[t] = f; },
    removeEventListener: (t) => { delete listeners[t]; },
  };
  const api = new Function(
    "window",
    "$",
    "document",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    `var curZoom = 1;
     function scheduleRects() {}
     function capAnswers() {}
     function send() {}
     function post() {}
     ${consts}
     ${fns.join("\n")}
     return { geom: geom, view: view, drag: startGeomDrag };`,
  )({ innerWidth: vw, innerHeight: vh }, () => app, document, (f) => frames.push(f), () => {});
  const flush = () => { while (frames.length) frames.shift()(); };
  return { api, style, classes, listeners, flush };
}

function visualRect(style, vw) {
  const z = Number(style.zoom || 1);
  const w = px(style.width) * z;
  let left = style.left === "50%" ? vw / 2 : px(style.left) * z;
  const t = String(style.transform || "");
  if (t.includes("translateX(-50%)")) left -= w / 2;
  const m = t.match(/translate\((-?[\d.]+)px,\s*(-?[\d.]+)px\)/);
  const top = px(style.top) * z + (m ? Number(m[2]) * z : 0);
  if (m) left += Number(m[1]) * z;
  return { left, top, width: w };
}

function px(v) {
  assert.match(String(v), /^-?[\d.]+px$/, `expected a px length, got ${v}`);
  return parseFloat(v);
}

function visual(style) {
  const z = Number(style.zoom);
  return { left: px(style.left) * z, top: px(style.top) * z, width: px(style.width) * z };
}

{
  const { api, style } = make(1920, 1080);
  api.geom({ x: 300, y: 40, w: 700 });
  api.view(1, 2);
  assert.equal(Number(style.zoom), 2, "the panel is enlarged with CSS zoom");
  assert.doesNotMatch(style.transform || "", /scale/, "no transform scale, it blurs text on the GPU path");
  const v = visual(style);
  assert.equal(v.left, 300, "a placed panel keeps its on-screen x at zoom 2");
  assert.equal(v.top, 40, "a placed panel keeps its on-screen y at zoom 2");
  assert.equal(v.width, 1400, "the content width is enlarged with the zoom");
}

{
  const { api, style } = make(1920, 1080);
  api.geom({ x: 120, y: 14, w: 700 });
  api.view(1, 0.5);
  const v = visual(style);
  assert.equal(v.left, 120, "a placed panel keeps its on-screen x at zoom 0.5");
  assert.equal(v.top, 14, "a placed panel keeps its on-screen y at zoom 0.5");
}

{
  const { api, style } = make(1920, 1080);
  api.view(1, 1.5);
  assert.equal(style.left, "50%", "a centred panel stays anchored at the middle");
  assert.equal(style.transform, "translateX(-50%)", "a centred panel is shifted by half its own width");
}

{
  const { api, style } = make(1920, 1080);
  api.geom({ x: 300, y: 40, w: 700 });
  api.view(1, 1);
  assert.equal(Number(style.zoom), 1);
  assert.equal(style.left, "300px", "zoom 1 leaves the position as it was");
  assert.equal(style.transform, "none");
}

{
  const { api, classes } = make(1920, 1080);
  api.view(1, 2);
  assert.ok(!classes.has("animating"), "a zoom change does not glide the panel through the move transition");
}

{
  const { api, classes } = make(1920, 1080);
  api.view(0.8, 1);
  assert.ok(classes.has("animating"), "an opacity-only change leaves the move transition alone");
}

for (const zoom of [1, 2]) {
  const { api, style, listeners, flush } = make(1920, 1080);
  api.view(1, zoom);
  const start = visualRect(style, 1920);
  const ev = (x, y) => ({ clientX: x, clientY: y, preventDefault() {} });
  api.drag(ev(500, 30), "move");
  assert.deepEqual(visualRect(style, 1920), start, `grabbing a centred panel does not move it (zoom ${zoom})`);
  listeners.pointermove(ev(600, 80));
  flush();
  const during = visualRect(style, 1920);
  assert.equal(during.left, start.left + 100, `the panel follows the cursor while dragged (zoom ${zoom})`);
  assert.equal(during.top, start.top + 50, `the panel follows the cursor down (zoom ${zoom})`);
  listeners.pointerup(ev(600, 80));
  const after = visualRect(style, 1920);
  assert.equal(after.left, start.left + 100, `the panel stays where it was dropped (zoom ${zoom})`);
  assert.equal(after.top, start.top + 50);
}

{
  const { api, style, listeners, flush } = make(1920, 1080);
  api.geom({ x: 200, y: 40, w: 700 });
  api.view(1, 2);
  const ev = (x, y) => ({ clientX: x, clientY: y, preventDefault() {} });
  api.drag(ev(1600, 60), "width");
  listeners.pointermove(ev(1700, 60));
  flush();
  listeners.pointerup(ev(1700, 60));
  assert.equal(visualRect(style, 1920).width, 1500, "the right edge follows the cursor when widening at zoom 2");
}

{
  const { api, style } = make(1920, 1080);
  api.geom({ x: 1000, y: 40, w: 700 });
  api.view(1, 0.5);
  api.geom({ w: 1700 });
  const v = visualRect(style, 1920);
  assert.equal(v.left, 1000, "widening at zoom 0.5 does not push a panel that still fits");
  assert.equal(v.width, 850);
}

{
  const { api, style } = make(1920, 1080);
  api.geom({ w: 1800 });
  api.view(1, 0.5);
  const start = visualRect(style, 1920);
  api.drag({ clientX: 960, clientY: 30, preventDefault() {} }, "move");
  assert.deepEqual(visualRect(style, 1920), start, "grabbing a wide centred panel at zoom 0.5 does not move it");
}

{
  const { api, style, listeners, flush } = make(1920, 1080);
  api.geom({ x: 1000, y: 40, w: 700 });
  api.view(1, 2);
  const ev = (x, y) => ({ clientX: x, clientY: y, preventDefault() {} });
  api.drag(ev(1100, 60), "move");
  listeners.pointermove(ev(2000, 60));
  flush();
  listeners.pointerup(ev(2000, 60));
  const v = visualRect(style, 1920);
  assert.equal(v.left + v.width, 1920, "a panel dragged right at zoom 2 stops with its right edge on screen");
}

console.log("all zoom geometry assertions passed");
