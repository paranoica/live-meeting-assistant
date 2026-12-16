import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const m = js.match(/ {2}var warmup = !!window\.__warmup[\s\S]*?45000\);\n {2}\}\n/);
if (!m) throw new Error("warm-up block not found in overlay.js");

function el() {
  return {
    style: {},
    textContent: "",
    attrs: {},
    setAttribute(k, v) { this.attrs[k] = v; },
    querySelector() { return el(); },
    remove() {},
  };
}

function make() {
  const classes = new Set();
  const nodes = { splash: el(), app: el() };
  nodes.app.style.display = "none";
  const frames = [];
  const document = {
    documentElement: { classList: { add: (c) => classes.add(c), remove: (c) => classes.delete(c), contains: (c) => classes.has(c) } },
    body: { appendChild() {} },
    createElement: () => el(),
  };
  const api = new Function(
    "window",
    "document",
    "$",
    "requestAnimationFrame",
    "setTimeout",
    `var reduceMotion = false, gX = -1;
     function t(k) { return k; }
     function updateEmpty() {}
     function scheduleRects() {}
     function applyGeom() {}
     ${m[0]}
     return { applyBoot: applyBoot };`,
  )({ __warmup: true }, document, (id) => nodes[id], (f) => frames.push(f), () => 0);
  const flush = () => { for (let i = 0; i < 8 && frames.length; i++) frames.splice(0).forEach((f) => f(0)); };
  return { api, classes, nodes, flush };
}

{
  const { api, classes, nodes, flush } = make();
  assert.ok(classes.has("lma-warmup"), "warm-up starts covered");
  api.applyBoot({ stage: "x", pct: 40 });
  api.applyBoot(null);
  flush();
  assert.ok(!classes.has("lma-warmup"), "a backend that finished before the first frames must not leave the splash up");
  assert.equal(nodes.splash.style.display, "none");
  assert.equal(nodes.app.style.display, "");
}

{
  const { api, classes, nodes, flush } = make();
  flush();
  assert.equal(nodes.splash.style.display, "flex", "the splash shows once the first frames ran");
  assert.ok(classes.has("lma-warmup"));
  api.applyBoot({ stage: "x", pct: 60 });
  api.applyBoot(null);
  flush();
  assert.ok(!classes.has("lma-warmup"));
  assert.equal(nodes.splash.style.display, "none");
  assert.equal(nodes.app.style.display, "");
}

console.log("boot race: ok");
