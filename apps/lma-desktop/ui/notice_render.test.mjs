import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const m = js.match(/ {2}function noticeText\(s\) \{[\s\S]*?\n {2}function renderNotice\(text\) \{[\s\S]*?\n {2}\}\n/);
if (!m) throw new Error("renderNotice not found in overlay.js");

const en = JSON.parse(readFileSync(join(here, "i18n", "en.json"), "utf8"));
const ru = JSON.parse(readFileSync(join(here, "i18n", "ru.json"), "utf8"));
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
     function t(k) { var d = dict; return d[k] != null ? d[k] : k; }
     ${m[0]}
     return renderNotice;`,
  );
  return { render: make(doc, lang, lang === "en" ? en : ru), box: doc.getElementById("notice") };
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

{
  const { render, box } = overlay("ru");
  const latin = /[a-z]{4,}/;
  const say = (text) => { render(text); return box.textContent; };
  assert.match(say("audio capture failed: macOS blocks microphone access: System Settings > Privacy & Security > Microphone"), /^Звук не записывается: macOS не даёт доступ к микрофону/);
  assert.match(say("audio capture failed: Windows blocks microphone access for desktop apps: Settings > Privacy & security > Microphone"), /Windows не даёт доступ к микрофону/);
  assert.doesNotMatch(say("cannot resume capture: no microphone found"), latin);
  const path = "C:\\Users\\a: b\\models\\ggml.bin";
  assert.equal(say(`speech recognition is off: speech model not found at ${path}; Settings, Setup downloads it`), `Распознавание речи не работает: нет модели речи ${path}. Скачать её можно в настройках, вкладка «Установка»`);
  assert.equal(say("audio capture failed: Mic audio error 0x88890001"), "Звук не записывается: Mic audio error 0x88890001", "an unknown detail stays as sent");
  assert.equal(say("something new"), "something new");
}

{
  const { render, box } = overlay("en");
  const text = "audio capture failed: macOS blocks microphone access: System Settings > Privacy & Security > Microphone";
  render(text);
  assert.equal(box.textContent, text, "the English overlay shows it as sent");
}

{
  const phone = readFileSync(join(here, "../../../crates/lma-core/src/web_page.html"), "utf8");
  const part = phone.match(/ {2}const NOTES = \{[\s\S]*?\n {2}\};\n {2}const note = [\s\S]*?\n {2}\};\n/);
  assert.ok(part, "the phone page translates notices");
  const make = (lang) => new Function("lang", `${part[0]} return { NOTES, note };`)(lang);
  const { NOTES, note } = make("ru");
  for (const [k, v] of Object.entries(NOTES)) assert.equal(v, ru[k], `the phone and the overlay say the same: ${k}`);
  const { render, box } = overlay("ru");
  for (const text of [
    "audio capture failed: macOS blocks microphone access: System Settings > Privacy & Security > Microphone",
    "speech recognition is off: speech model not found at /home/a: b/x.bin; Settings, Setup downloads it",
    "cannot resume capture: 0x1",
    "something new",
    "",
  ]) {
    render(text);
    assert.equal(note(text), box.hidden ? "" : box.textContent);
    assert.equal(make("en").note(text), text);
  }
}

console.log("notice render: ok");
