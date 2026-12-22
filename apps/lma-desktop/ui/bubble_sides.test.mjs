import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const read = (...p) => readFileSync(join(here, ...p), "utf8");

const lines = [
  { id: 1, who: "them", text: "a question", draft: false, voice: 1 },
  { id: 2, who: "me", text: "my answer", draft: false, voice: null },
  { id: 3, who: null, text: "nobody known", draft: false, voice: null },
  { id: 4, who: "me", text: "still talking", draft: true, voice: null },
];
const state = (over) => ({
  recording: true, recorded_ms: 0, subtitles: lines, turns: [], voices: 1, hotkeys: {}, answer: "",
  answering: false, kind: null, question: null, error: null, staged: 0, status: "", ask_seq: 0,
  show_question: true, notice: null, ...over,
});

{
  const page = read("overlay.html").replace("@@LMA_CSS@@", () => read("overlay.css")).replace("@@LMA_JS@@\n", "");
  const w = new JSDOM(page, { runScripts: "outside-only", pretendToBeVisual: true }).window;
  w.ipc = { postMessage() {} };
  w.eval(read("overlay.js"));
  const side = (id) => w.getComputedStyle(w.document.querySelector(`.bubble[data-id="${id}"]`)).flexDirection;
  w.__lma.apply({ type: "snapshot", state: state() });
  assert.equal(side(2), "row-reverse", "my line stands on the right");
  assert.equal(side(4), "row-reverse", "my draft is already on the right");
  assert.notEqual(side(1), "row-reverse", "the other side stays on the left");
  assert.notEqual(side(3), "row-reverse", "a line with no speaker stays on the left");
  const select = (el) => w.getComputedStyle(el).getPropertyValue("user-select");
  assert.equal(select(w.document.body), "none", "quick clicks on the toolbar do not select its text");
  assert.equal(select(w.document.querySelector(".bubble .txt")), "text", "what was said can be selected");
  w.__lma.apply({ type: "snapshot", state: state({ subtitles: [{ ...lines[0], who: "me" }, { ...lines[1], who: "them", voice: 1 }] }) });
  assert.equal(side(1), "row-reverse", "a line given to me moves to the right");
  assert.notEqual(side(2), "row-reverse", "a line taken from me moves back");
  w.close();
}

{
  const html = read("..", "..", "..", "crates", "lma-core", "src", "web_page.html");
  let events;
  const dom = new JSDOM(html, {
    runScripts: "dangerously", pretendToBeVisual: true, url: "http://127.0.0.1/?t=x",
    beforeParse(w) {
      w.EventSource = class { constructor() { events = this; } close() {} };
      w.fetch = async () => ({ ok: true });
    },
  });
  const w = dom.window;
  events.onopen();
  events.onmessage({ data: JSON.stringify({ type: "snapshot", state: state() }) });
  const shown = [...w.document.querySelectorAll("#subs > div")];
  assert.equal(shown.length, 4);
  assert.deepEqual(shown.map((d) => w.getComputedStyle(d).getPropertyValue("justify-self")), ["start", "end", "start", "end"]);
  assert.deepEqual(shown.map((d) => d.classList.contains("draft")), [false, false, false, true]);
  events.onmessage({ data: JSON.stringify({ type: "snapshot", state: state({ turns: [{ id: 1, kind: "hint", question: "long ".repeat(60), answer: "x", error: null, provider: "p", first_token_ms: 1, at_ms: 1 }] }) }) });
  const past = w.document.querySelector("#turns details");
  assert.ok(past, "the past answer is listed");
  for (const box of [past, w.document.getElementById("turns"), w.document.querySelector(".stream")])
    assert.equal(parseFloat(w.getComputedStyle(box).minWidth), 0, "a long past question cannot widen the page");
  w.close();
}

console.log("bubble sides: ok");
