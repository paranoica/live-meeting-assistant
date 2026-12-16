import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const html = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@\n", "").replace("@@LMA_JS@@\n", "");

const ANSWER =
  "On the billing service the slow part was the nightly export. **CloudWatch** showed the queue backing up, " +
  "so I split the export into hourly batches and added an index on account ID and created date.\n\n" +
  "- After that the job went from forty minutes to six.\n- The lesson is to measure before changing anything.";

function boot(stored) {
  const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true, url: "http://localhost/" });
  const w = dom.window;
  if (stored) w.localStorage.setItem("lma-read-mode", stored);
  w.ipc = { postMessage() {} };
  w.__lmaI18n = { ru: JSON.parse(readFileSync(join(here, "i18n/ru.json"), "utf8")), en: JSON.parse(readFileSync(join(here, "i18n/en.json"), "utf8")) };
  w.eval(js);
  const L = w.__lma;
  const doc = w.document;
  let id = 0;
  const base = { subtitles: [], turns: [], recording: true, voices: 1, answer: "", answering: false, kind: null, ask_seq: 1 };
  L.apply({ type: "snapshot", state: base });
  return {
    w, L, doc,
    ask(text) {
      L.apply({ type: "snapshot", state: Object.assign({}, base, { kind: "hint", question: "q", answering: true, ask_seq: 2 }) });
      L.apply({ type: "answer_start", provider: "x" });
      if (text) L.apply({ type: "answer_delta", text });
    },
    say(text, who) { L.apply({ type: "subtitle", id: ++id, who: who || "me", text, draft: false, voice: 0 }); },
    cur: () => doc.querySelector("#prompter .cur").textContent,
    prev: () => doc.querySelector("#prompter .prev").textContent,
    next: () => doc.querySelector("#prompter .next").textContent,
    close: () => w.close(),
  };
}

let pass = 0;
function check(name, fn, stored) {
  const o = boot(stored);
  try { fn(o); pass++; } catch (e) { e.message = name + ": " + e.message; throw e; } finally { o.close(); }
}

check("the toolbar mode item cycles normal, column, prompter, shows the mode and remembers it", ({ doc, w, L }) => {
  const app = doc.getElementById("app"), seg = doc.querySelector('#toolbar .seg[data-cmd="read-mode"]');
  assert.ok(seg, "the toolbar has a mode item");
  const label = () => seg.querySelector(".lab .t").textContent;
  const sent = [];
  w.ipc = { postMessage: (m) => sent.push(JSON.parse(m)) };
  seg.click();
  assert.deepEqual(sent, [{ op: "command", line: "read-mode" }], "a click goes through the same command as the hotkey");
  assert.equal(label(), "Обычный");
  assert.ok(doc.getElementById("prompter").hidden);
  L.readNext();
  assert.ok(app.classList.contains("read-col"));
  assert.equal(label(), "Колонка");
  assert.equal(w.localStorage.getItem("lma-read-mode"), "column");
  L.readNext();
  assert.ok(app.classList.contains("read-prompt") && !app.classList.contains("read-col"));
  assert.equal(label(), "Суфлёр");
  assert.equal(doc.getElementById("prompter").hidden, false);
  L.readNext();
  assert.ok(!app.classList.contains("read-prompt") && !app.classList.contains("read-col"));
  assert.equal(label(), "Обычный");
  assert.equal(w.localStorage.getItem("lma-read-mode"), "normal");
});

check("the mode item shows the key GNOME bound", ({ doc, L }) => {
  L.apply({ type: "snapshot", state: { subtitles: [], turns: [], hotkeys: { read_mode: "Ctrl+Alt+Y", focus: "Ctrl+Alt+G" }, ask_seq: 1 } });
  assert.equal(doc.querySelector('#toolbar .seg[data-cmd="read-mode"] .lab .k').textContent, "Ctrl+Alt+Y");
  assert.equal(doc.querySelector('#toolbar .seg[data-cmd="focus"] .lab .k').textContent, "Ctrl+Alt+G");
});

check("a saved mode is restored on start", ({ doc }) => {
  assert.ok(doc.getElementById("app").classList.contains("read-prompt"));
  assert.equal(doc.querySelector('#toolbar .seg[data-cmd="read-mode"] .lab .t').textContent, "Суфлёр");
}, "prompter");

check("an unknown saved mode falls back to normal", ({ doc }) => {
  const app = doc.getElementById("app");
  assert.ok(!app.classList.contains("read-prompt") && !app.classList.contains("read-col"));
}, "sideways");

check("with no hint the prompter says it is waiting", (o) => {
  o.L.read("prompter");
  assert.equal(o.cur(), "Ждём подсказку");
  assert.equal(o.prev(), "");
  assert.equal(o.next(), "");
});

check("the answer is cut into short lines without markdown, a line never crosses a paragraph", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  assert.equal(o.prev(), "");
  assert.equal(o.cur(), "On the billing service");
  assert.equal(o.next(), "the slow part was");
  const seen = [];
  for (let i = 0; i < 40; i++) {
    seen.push(o.cur());
    o.L.apply({ type: "noop" });
    o.doc.getElementById("prompter").dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: 40, cancelable: true }));
  }
  const lines = [...new Set(seen)];
  for (const l of lines) {
    assert.ok(l.split(" ").length <= 4, "too long: " + l);
    assert.ok(!/[*#`]/.test(l), "markdown left in: " + l);
    assert.ok(!/^- /.test(l), "list marker left in: " + l);
  }
  assert.ok(lines.includes("CloudWatch showed the queue"), lines.join(" / "));
  assert.ok(lines.includes("created date."), "a paragraph ends its own line: " + lines.join(" / "));
  assert.ok(lines.every((l) => !/date\. After/.test(l)), "no line runs into the next paragraph");
  assert.ok(lines.includes("After that the job"), lines.join(" / "));
});

check("speech moves the prompter line by line, even through recognition mistakes", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the");
  assert.equal(o.cur(), "the slow part was", "two words left on a line already show the next");
  o.say("the slow part was the nightly");
  assert.equal(o.cur(), "CloudWatch showed the queue");
  o.say("export so cloud watch showed the cue backing up");
  assert.equal(o.cur(), "so I split the");
  assert.equal(o.prev(), "backing up,");
});

check("the other side's speech does not move the prompter", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the billing service the slow part was", "them");
  assert.equal(o.cur(), "On the billing service");
});

check("a short common word does not throw the prompter ahead", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the billing service the slow");
  assert.equal(o.cur(), "the nightly export.");
  o.say("the");
  assert.equal(o.cur(), "the nightly export.", "'the' three words ahead is too far for a short word");
  o.say("and");
  assert.equal(o.cur(), "the nightly export.");
});

check("tracking survives the transcript dropping its early lines", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.L.subs(1);
  const lines = ["on the billing service", "the slow part was the nightly export", "cloudwatch showed the queue backing up",
    "so I split the export into hourly batches", "and added an index on account ID", "and created date",
    "after that the job", "went from forty minutes", "to six", "the lesson is to"];
  for (const l of lines) o.say(l);
  assert.equal(o.cur(), "measure before changing anything.");
});

check("speech from before the hint is ignored", (o) => {
  o.L.read("prompter");
  o.say("on the billing service the slow part was the nightly export");
  o.ask(ANSWER);
  assert.equal(o.cur(), "On the billing service");
});

check("a new hint starts the prompter from its first line", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the billing service the slow part was the nightly export");
  assert.notEqual(o.cur(), "On the billing service");
  o.L.apply({ type: "snapshot", state: { subtitles: [], turns: [{ id: 1, kind: "hint", question: "q", answer: ANSWER, error: null, provider: "x", first_token_ms: 1 }], recording: true, voices: 1, answer: "", answering: true, kind: "hint", question: "q2", ask_seq: 3 } });
  o.L.apply({ type: "answer_delta", text: "Second answer starts here and goes on." });
  assert.equal(o.cur(), "Second answer starts here");
});

check("the wheel steps the prompter by hand both ways", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  const pr = o.doc.getElementById("prompter");
  pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: 40, cancelable: true }));
  assert.equal(o.cur(), "the slow part was");
  pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: -40, cancelable: true }));
  pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: -40, cancelable: true }));
  assert.equal(o.cur(), "On the billing service", "it stops at the first line");
});

check("the wheel never runs past the last line, so one notch back steps back at once", (o) => {
  o.L.read("prompter");
  o.ask("One two three four.\n\nFive six seven eight.\n\nNine ten eleven twelve.");
  const pr = o.doc.getElementById("prompter");
  for (let i = 0; i < 10; i++) pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: 40, cancelable: true }));
  assert.equal(o.cur(), "Nine ten eleven twelve.");
  pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: -40, cancelable: true }));
  assert.equal(o.cur(), "Five six seven eight.");
  for (let i = 0; i < 10; i++) pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: -40, cancelable: true }));
  pr.dispatchEvent(new o.w.WheelEvent("wheel", { deltaY: 40, cancelable: true }));
  assert.equal(o.cur(), "Five six seven eight.");
});

check("a new hint waits for its own text instead of showing the old answer, and reading the old one does not carry over", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  const old = { id: 1, kind: "hint", question: "q", answer: ANSWER, error: null, provider: "x", first_token_ms: 1 };
  o.L.apply({ type: "snapshot", state: { subtitles: [], turns: [old], recording: true, voices: 1, answer: "", answering: true, kind: "hint", question: "q2", ask_seq: 3 } });
  assert.equal(o.cur(), "Ждём подсказку");
  o.say("on the billing service the slow part was the nightly export");
  o.L.apply({ type: "answer_start", provider: "x" });
  o.L.apply({ type: "answer_delta", text: "Second answer starts here.\n\nThen a second line follows.\n\nAnd a third one ends it." });
  assert.equal(o.cur(), "Second answer starts here.");
});

check("an answer generated again starts the prompter from its first line", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the billing service the slow part was the nightly export cloudwatch showed");
  assert.notEqual(o.cur(), "On the billing service");
  o.L.apply({ type: "answer_start", provider: "y" });
  o.L.apply({ type: "answer_delta", text: "Regenerated answer begins here.\n\nThen a second line follows." });
  assert.equal(o.cur(), "Regenerated answer begins here.");
  assert.equal(o.doc.querySelectorAll("#prompter .cur .said").length, 0);
});

check("ё and е are the same letter for the prompter", (o) => {
  o.L.read("prompter");
  o.ask("Мы ещё раз проверили всё это.");
  o.say("мы еще");
  assert.equal(o.cur(), "всё это.", "two words left on the first line, so the second shows");
});

check("a long word that only looks like a later one does not jump ahead, the same word does", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("batching");
  assert.equal(o.cur(), "On the billing service");
  o.say("hourly");
  assert.equal(o.cur(), "and added an index");
});

check("the waiting line follows the language", (o) => {
  o.L.read("prompter");
  o.L.lang("en");
  assert.equal(o.cur(), "Waiting for a hint");
});

check("a failed hint shows its error in the prompter instead of waiting forever", (o) => {
  o.L.read("prompter");
  o.ask("");
  o.L.apply({ type: "snapshot", state: { subtitles: [], turns: [], recording: true, voices: 1, answer: "", answering: false, error: "provider failed: HTTP 500", kind: "hint", question: "q", ask_seq: 2 } });
  assert.match(o.cur(), /HTTP 500/);
});

check("a finished answer with nothing to read aloud says so instead of waiting", (o) => {
  o.L.read("prompter");
  o.ask("```js\nfix();\n```");
  o.L.apply({ type: "snapshot", state: { subtitles: [], turns: [], recording: true, voices: 1, answer: "```js\nfix();\n```", answering: false, kind: "solve", question: "q", ask_seq: 2 } });
  assert.equal(o.cur(), "В ответе нет текста для чтения");
});

check("a snapshot carrying a shorter copy of the same answer keeps the place", (o) => {
  o.L.read("prompter");
  o.ask(ANSWER);
  o.say("on the billing service the slow part was the nightly export");
  const here = o.cur();
  assert.notEqual(here, "On the billing service");
  o.L.apply({ type: "snapshot", state: { subtitles: [], turns: [], recording: true, voices: 1, answer: ANSWER.slice(0, 150), answering: true, kind: "hint", question: "q", ask_seq: 2 } });
  assert.equal(o.cur(), here);
});

const css = readFileSync(join(here, "overlay.css"), "utf8");
assert.match(css, /#app\.read-col \.overlay\{width:300px\}/);
assert.match(css, /#app\.read-prompt #subs,#app\.read-prompt #answers\{display:none\}/);
assert.ok(!/#app\.read-col #subs/.test(css), "the column keeps the conversation");
assert.ok(!/#app\.read-col #answers>\.ans:not/.test(css), "the column keeps earlier answers");
pass++;

console.log("read modes: ok (" + pass + " checks)");
