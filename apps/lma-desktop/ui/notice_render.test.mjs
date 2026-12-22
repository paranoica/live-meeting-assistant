import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const m = js.match(/ {2}function renderNotice\(text\) \{[\s\S]*?\n {2}\}\n/);
if (!m) throw new Error("renderNotice not found in overlay.js");

const en = JSON.parse(readFileSync(join(here, "i18n", "en.json"), "utf8"));
const waiting = "Хоткеи ждут подтверждения: найдите окно GNOME «Добавить сочетания клавиш» через Super";

function overlay(lang) {
  const dom = new JSDOM('<!DOCTYPE html><body><div id="notice" hidden></div></body>');
  const doc = dom.window.document;
  const make = new Function(
    "document",
    "lang",
    "dict",
    `var reduceMotion = true;
     function capAnswers() {}
     function $(id) { return document.getElementById(id); }
     function t(k) { var d = lang === "en" ? dict : {}; return d[k] != null ? d[k] : k; }
     ${m[0]}
     return renderNotice;`,
  );
  return { render: make(doc, lang, en), box: doc.getElementById("notice") };
}

{
  const { render, box } = overlay("ru");
  render(null);
  assert.equal(box.hidden, true, "no notice keeps the banner hidden");
  render(waiting);
  assert.equal(box.hidden, false, "a notice shows the banner");
  assert.equal(box.textContent, waiting);
  render(null);
  assert.equal(box.hidden, true, "a cleared notice hides it again");
}

{
  const { render, box } = overlay("en");
  render(waiting);
  assert.equal(box.textContent, en[waiting], "the English overlay shows the translation");
  assert.ok(box.textContent.startsWith("Hotkeys are waiting"));
  render("audio capture stopped");
  assert.equal(box.textContent, "audio capture stopped", "an untranslated notice shows as sent");
  assert.equal(box.hidden, false);
}

{
  const pick = js.match(/ {2}function noticeOf\(s\) \{[\s\S]*?\n {2}\}\n/);
  assert.ok(pick, "noticeOf not found in overlay.js");
  const noticeOf = new Function(`${pick[0]} return noticeOf;`)();
  const all = { hotkeys_note: "keys", capture_note: "leak", notice: "audio" };
  assert.equal(noticeOf(all), "leak", "a leak into screen sharing outranks every other note");
  assert.equal(noticeOf({ ...all, capture_note: null }), "keys", "a hotkeys note beats ordinary notices");
  assert.equal(noticeOf({ hotkeys_note: null, capture_note: null, notice: "audio" }), "audio");
  assert.equal(noticeOf({ hotkeys_note: null, capture_note: null, notice: null }), null);
  assert.equal(noticeOf({ notice: "audio", access_note: "screen" }), "audio", "a failure outranks a missing permission");
  assert.equal(noticeOf({ notice: null, access_note: "screen" }), "screen");
  assert.equal(noticeOf({ notice: "audio" }), "audio", "an older core without the field still shows its notice");
}

console.log("notice render: ok");
