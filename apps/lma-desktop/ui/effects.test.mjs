import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const html = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@\n", "").replace("@@LMA_JS@@\n", "");

function boot(fewer, media, frameMs) {
  const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true, url: "http://localhost/" });
  const w = dom.window;
  w.ipc = { postMessage() {} };
  w.__lmaI18n = { ru: JSON.parse(readFileSync(join(here, "i18n/ru.json"), "utf8")), en: JSON.parse(readFileSync(join(here, "i18n/en.json"), "utf8")) };
  if (fewer !== undefined) w.__lmaFewerEffects = fewer;
  if (media) w.matchMedia = () => media;
  if (frameMs) {
    let t = 0;
    w.requestAnimationFrame = (fn) => setTimeout(() => fn((t += frameMs)), 0);
  }
  const played = [];
  w.Element.prototype.animate = function () {
    played.push(this);
    const a = { cancel() {}, finish() {}, onfinish: null, oncancel: null, finished: Promise.resolve() };
    setTimeout(() => a.onfinish && a.onfinish(), 0);
    return a;
  };
  w.eval(js);
  const L = w.__lma;
  const base = { subtitles: [], turns: [], recording: true, voices: 1, answer: "", answering: false, kind: null, ask_seq: 1 };
  L.apply({ type: "snapshot", state: base });
  let id = 0;
  return {
    w, L, played,
    calm: () => w.document.documentElement.classList.contains("calm"),
    perf: () => w.document.documentElement.dataset.perf,
    say() { L.apply({ type: "subtitle", id: ++id, who: "them", text: "how do you deploy", draft: false }); },
    wipe() { L.apply({ type: "snapshot", state: base }); },
  };
}

{
  const o = boot();
  assert.equal(o.calm(), false, "effects are on by default");
  o.say();
  assert.ok(o.played.length > 0, "the panel animates in when effects are on");
  o.w.close();
}

{
  const o = boot(true);
  assert.equal(o.calm(), true, "the start flag turns effects down before anything is drawn");
  o.say();
  o.wipe();
  o.say();
  assert.equal(o.played.length, 0, "nothing animates with fewer effects");
  o.w.close();
}

{
  const o = boot(false);
  o.L.effects(false);
  assert.equal(o.calm(), true, "switching effects off at run time");
  o.say();
  assert.equal(o.played.length, 0, "and the panel then shows without animation");
  o.w.close();
}

{
  const o = boot(true);
  o.L.effects(true);
  assert.equal(o.calm(), false, "switching them back on at run time");
  o.say();
  assert.ok(o.played.length > 0, "animations return");
  o.w.close();
}

{
  const o = boot(true);
  assert.equal(o.perf(), "low", "fewer effects also drops the splash decorations");
  o.L.effects(true);
  assert.equal(o.perf(), undefined, "a fast machine gets them back");
  o.w.close();
}

{
  const o = boot(true, null, 40);
  await new Promise((r) => setTimeout(r, 300));
  o.L.effects(true);
  assert.equal(o.perf(), "low", "a slow machine keeps the light splash after effects come back");
  o.w.close();
}

{
  const listeners = [];
  const media = { matches: false, addEventListener: (ev, fn) => listeners.push(fn), addListener: (fn) => listeners.push(fn) };
  const o = boot(false, media);
  assert.equal(o.calm(), false);
  media.matches = true;
  listeners.forEach((fn) => fn({ matches: true }));
  assert.equal(o.calm(), true, "turning on reduced motion in the system applies at once");
  o.say();
  assert.equal(o.played.length, 0);
  media.matches = false;
  listeners.forEach((fn) => fn({ matches: false }));
  assert.equal(o.calm(), false, "and turning it off brings effects back, since the user did not ask for fewer");
  o.L.effects(false);
  listeners.forEach((fn) => fn({ matches: false }));
  assert.equal(o.calm(), true, "the user's own choice survives a system change");
  o.w.close();
}

{
  const css = readFileSync(join(here, "overlay.css"), "utf8").replace(/\s+/g, "");
  assert.ok(css.includes("html.calm*,html.calm*::before,html.calm*::after{animation:none!important;transition:none!important}"),
    "the shipped stylesheet stops every animation and transition in calm mode");
  assert.ok(!/prefers-reduced-motion/.test(css), "the system setting goes through the calm class, not a second rule");
}

console.log("effects: ok");
