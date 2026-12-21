import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const html = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@\n", "").replace("@@LMA_JS@@\n", "");

const BAR = 42, LINE = 21, CHARS = 95, GAP = 7;

function boot() {
  const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  const answers = w.document.getElementById("answers");
  const cardH = (c) => {
    if (c.classList.contains("collapsed")) return BAR;
    const body = c.querySelector(".body");
    const n = body ? body.textContent.length : 0;
    return BAR + Math.ceil(n / CHARS) * LINE;
  };
  const kids = () => Array.from(answers.children);
  const contentH = () => {
    const k = kids();
    return k.reduce((h, c) => h + cardH(c), 0) + Math.max(0, k.length - 1) * GAP + (parseFloat(answers.style.paddingBottom) || 0);
  };
  const maxH = () => parseFloat(answers.style.maxHeight) || 384;
  Object.defineProperty(w.HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get() { return this.classList && this.classList.contains("ans") ? cardH(this) : 0; },
  });
  Object.defineProperty(w.HTMLElement.prototype, "offsetTop", {
    configurable: true,
    get() {
      if (this.parentNode !== answers) return 0;
      let y = 0;
      for (const c of kids()) { if (c === this) return y; y += cardH(c) + GAP; }
      return y;
    },
  });
  let top = 0;
  Object.defineProperty(answers, "scrollHeight", { get: contentH });
  Object.defineProperty(answers, "clientHeight", { get: () => Math.min(contentH(), maxH()) });
  Object.defineProperty(answers, "scrollTop", {
    get: () => Math.max(0, Math.min(top, contentH() - Math.min(contentH(), maxH()))),
    set: (v) => { top = v; },
  });
  w.ipc = { postMessage() {} };
  w.eval(js);
  return { w, L: w.__lma, answers, subs: w.document.getElementById("subs"), cardH, close: () => w.close() };
}

const words = (n, tag) => Array.from({ length: n }, (_, i) => tag + i).join(" ");
const sub = (id, text, draft) => ({ type: "subtitle", id, who: "them", text, draft: !!draft, voice: 1 });
function state(over) {
  return Object.assign({
    subtitles: [1, 2, 3].map((id) => ({ id, who: "them", text: "line " + id, draft: false, voice: 1 })),
    turns: [1, 2].map((id) => ({ id, kind: "hint", question: "old " + id, answer: words(60, "old"), error: null, provider: "x", first_token_ms: 1 })),
    recording: true, voices: 1, recorded_ms: 0, answer: "", answering: false, status: "", reading: false, staged: 0,
    error: null, kind: null, question: null, show_question: false, notice: null, asked_ms: 0, ask_seq: 3, boot: null, hotkeys_note: null,
  }, over);
}
function ask(L, n, seq) {
  L.apply({ type: "snapshot", state: state({ kind: "hint", question: "new " + n, answering: true, ask_seq: seq }) });
  L.apply({ type: "answer_start", provider: "x" });
}
const stream = (L, text) => { for (const w of text.split(/(\s+)/)) if (w) L.apply({ type: "answer_delta", text: w }); };

let pass = 0;
function check(name, fn) {
  const o = boot();
  try { fn(o); pass++; } catch (e) { e.message = name + ": " + e.message; throw e; } finally { o.close(); }
}

const many = () => Array.from({ length: 12 }, (_, i) => ({ id: i + 1, kind: "hint", question: "old " + i, answer: words(60, "old"), error: null, provider: "x", first_token_ms: 1 }));

check("a new hint below a few old headers starts where it lands and does not move while short", ({ L, answers }) => {
  L.apply({ type: "snapshot", state: state() });
  ask(L, 1, 4);
  assert.equal(answers.scrollTop, 0, "the old headers stay in view");
  stream(L, words(20, "s"));
  assert.equal(answers.scrollTop, 0, "a short answer moves nothing");
  assert.equal(answers.style.paddingBottom, "", "no room is reserved under the hint");
});

check("streaming lifts the new hint only until its header reaches the top, then nothing moves", ({ L, answers }) => {
  L.apply({ type: "snapshot", state: state() });
  ask(L, 1, 4);
  const live = answers.lastElementChild;
  let last = answers.scrollTop;
  for (let i = 0; i < 10; i++) {
    stream(L, " " + words(40, "w" + i));
    assert.ok(answers.scrollTop >= last, "chunk " + i + " scrolled back");
    assert.ok(answers.scrollTop <= live.offsetTop, "chunk " + i + " pushed the header past the top");
    last = answers.scrollTop;
  }
  assert.equal(answers.scrollTop, live.offsetTop, "the header ends at the top of the box");
  stream(L, " " + words(300, "z"));
  L.apply({ type: "answer_end" });
  assert.equal(answers.scrollTop, live.offsetTop, "more text after that moves nothing");
  assert.equal(answers.style.paddingBottom, "");
});

check("after many hints the new one is visible at once and rises to the top as it prints", ({ L, answers }) => {
  L.apply({ type: "snapshot", state: state({ turns: many() }) });
  L.apply({ type: "snapshot", state: state({ turns: many(), kind: "hint", question: "new", answering: true, ask_seq: 20 }) });
  L.apply({ type: "answer_start", provider: "x" });
  const live = answers.lastElementChild;
  assert.equal(answers.scrollTop, answers.scrollHeight - answers.clientHeight, "its header shows at the bottom edge");
  stream(L, words(900, "w"));
  assert.equal(answers.scrollTop, live.offsetTop);
});

check("a reader who scrolled with the wheel keeps the spot through streaming, its end and transcript lines", ({ L, answers, w }) => {
  L.apply({ type: "snapshot", state: state() });
  ask(L, 1, 4);
  stream(L, words(120, "a"));
  answers.dispatchEvent(new w.WheelEvent("wheel", { deltaY: -40 }));
  answers.scrollTop = 30;
  stream(L, " " + words(400, "b"));
  assert.equal(answers.scrollTop, 30, "streaming moved the reader");
  L.apply({ type: "answer_end" });
  assert.equal(answers.scrollTop, 30, "the end of the answer moved the reader");
  for (let id = 4; id < 12; id++) {
    L.apply(sub(id, words(8, "d"), true));
    L.apply(sub(id, words(30, "f")));
    assert.equal(answers.scrollTop, 30, "transcript line " + id + " moved the reader");
  }
});

check("the next hint takes over, the previous one is not followed any more", ({ L, answers }) => {
  L.apply({ type: "snapshot", state: state() });
  ask(L, 1, 4);
  stream(L, words(120, "x"));
  L.apply({ type: "answer_end" });
  const st = state({ kind: "hint", question: "new 2", answering: true, ask_seq: 5 });
  st.turns = st.turns.concat([{ id: 3, kind: "hint", question: "new 1", answer: words(120, "x"), error: null, provider: "x", first_token_ms: 1 }]);
  L.apply({ type: "snapshot", state: st });
  const live = answers.lastElementChild;
  assert.match(live.querySelector(".qt").textContent, /new 2/);
  stream(L, words(900, "y"));
  assert.equal(answers.scrollTop, live.offsetTop);
});

check("opening with saved turns scrolls to the newest", ({ L, answers }) => {
  L.apply({ type: "snapshot", state: state({ turns: many() }) });
  assert.equal(answers.style.paddingBottom, "");
  assert.ok(answers.scrollHeight > answers.clientHeight, "the saved turns overflow the box");
  assert.equal(answers.scrollTop, answers.scrollHeight - answers.clientHeight);
});

check("the transcript zone is sized for the configured line count", ({ L, subs }) => {
  L.apply({ type: "snapshot", state: state() });
  assert.equal(subs.style.getPropertyValue("--keep"), "4");
  L.subs(2);
  assert.equal(subs.style.getPropertyValue("--keep"), "2");
  L.subs(7);
  assert.equal(subs.style.getPropertyValue("--keep"), "7");
});

const css = readFileSync(join(here, "overlay.css"), "utf8");
{
  const rule = css.match(/#subs\{[^}]*\}/)[0];
  assert.match(rule, /--subs-h:calc\(var\(--keep\)/, "the zone height comes from the configured line count");
  assert.match(rule, /justify-content:flex-end/, "new lines sit at the bottom of the zone");
  assert.match(rule, /overflow:hidden/, "older lines leave through the top");
  assert.match(css, /#subs>\.bubble\{flex:none\}/, "lines never squeeze to fit");
  pass++;
}

{
  const page = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@", css).replace("@@LMA_JS@@\n", "");
  const dom = new JSDOM(page, { runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  w.ipc = { postMessage() {} };
  w.eval(js);
  const subs = w.document.getElementById("subs");
  const cs = () => w.getComputedStyle(subs);
  w.__lma.apply({ type: "snapshot", state: state({ subtitles: [{ id: 1, who: "them", text: "first line", draft: false, voice: 1 }], turns: [] }) });
  assert.equal(subs.childElementCount, 1);
  assert.ok(!/calc|var/.test(cs().height), "with no answer the zone is only as tall as its lines: " + cs().height);
  assert.equal(cs().maxHeight, "var(--subs-h)", "with no answer the zone still stops at the configured line count");
  w.__lma.apply({ type: "snapshot", state: state({ subtitles: [{ id: 1, who: "them", text: "first line", draft: false, voice: 1 }] }) });
  assert.ok(w.document.querySelector("#answers > .ans"), "the saved turns are on screen");
  assert.equal(cs().height, "var(--subs-h)", "with an answer on screen the zone keeps its full height so the answer does not move");
  w.__lma.apply({ type: "snapshot", state: state({ turns: [], kind: "hint", answering: true, ask_seq: 1 }) });
  assert.ok(w.document.querySelector("#answers > .ans"), "the answer being written is on screen");
  assert.equal(cs().height, "var(--subs-h)", "a hint still being written keeps the zone at full height too");
  w.__lma.apply({ type: "snapshot", state: state({ turns: [] }) });
  await new Promise((r) => setTimeout(r, 1500));
  assert.equal(w.document.querySelector("#answers > .ans"), null);
  assert.ok(!/calc|var/.test(cs().height), "once the answers are gone the zone shrinks back to its lines: " + cs().height);
  w.close();
  pass++;
}

{
  const page = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@", css).replace("@@LMA_JS@@\n", "");
  const dom = new JSDOM(page, { runScripts: "outside-only", pretendToBeVisual: true });
  const w = dom.window;
  w.ipc = { postMessage() {} };
  w.eval(js);
  const lines = (n) => Array.from({ length: n }, (_, i) => ({ id: i + 1, who: "them", text: "line " + (i + 1), draft: false, voice: 1 }));
  w.__lma.apply({ type: "snapshot", state: state({ subtitles: lines(2) }) });
  const bubbles = () => Array.from(w.document.querySelectorAll("#subs > .bubble"));
  const below = (b) => w.getComputedStyle(b).marginBottom;
  assert.equal(bubbles().length, 2);
  assert.equal(below(bubbles()[1]), "auto", "the room under short lines stays below them, so they do not drop when the zone grows");
  assert.notEqual(below(bubbles()[0]), "auto", "only the newest line takes the room");
  w.__lma.apply({ type: "snapshot", state: state({ subtitles: lines(5) }) });
  assert.equal(below(bubbles().at(-1)), "auto", "still the newest one once the zone is full");
  assert.equal(bubbles().filter((b) => below(b) === "auto").length, 1);
  w.close();
  pass++;
}

console.log("answer anchor: ok (" + pass + " checks)");
