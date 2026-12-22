import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, "settings.html"), "utf8");
const cyr = /[а-яё]/i;

function page(openPane) {
  const posted = [];
  const dom = new JSDOM(html, {
    runScripts: "dangerously",
    pretendToBeVisual: true,
    beforeParse(w) {
      w.ipc = { postMessage: (m) => posted.push(JSON.parse(m)) };
      if (openPane) w.__lmaOpenPane = openPane;
      const realTimeout = w.setTimeout.bind(w);
      w.__late = [];
      w.setTimeout = (fn, ms, ...a) => {
        if (ms >= 5000) {
          w.__late.push({ fn, ms });
          return -1;
        }
        return realTimeout(fn, ms, ...a);
      };
      w.Element.prototype.animate = function () {
        return { finished: Promise.resolve(), cancel() {}, onfinish: null };
      };
      w.matchMedia = () => ({ matches: false, addEventListener() {} });
      w.__scrolled = 0;
      w.Element.prototype.scrollIntoView = function () { w.__scrolled += this.hasAttribute("data-phone") ? 1 : 0; };
      w.CSS = { escape: (s) => String(s).replace(/["\\]/g, "\\$&") };
      w.ResizeObserver = class { observe() {} disconnect() {} };
    },
  });
  const w = dom.window;
  const prov = (name, extra) => ({
    name, model: "x", env: name.toUpperCase() + "_API_KEY", images: true, enabled: true,
    local: false, custom: false, base_url: null, has_key: true, think_on_solve: false,
    deepseek: false, ...extra,
  });
  const load = (language) => w.__lmaSettings.load({
    language,
    providers: [
      prov("claude", { model: "claude-opus-5-5", think_models: ["claude-haiku-5-5", "claude-sonnet-5-5"] }),
      prov("deepseek", { deepseek: true, model: "deepseek-flash", has_key: false }),
      prov("ollama", { local: true, model: "gemma3:4b" }),
    ],
    hotkeys: { ask: "<Control><Alt>space", zoom_in: "<Control><Alt>equal" },
  });
  const tick = async () => {
    const due = w.__late.splice(0);
    due.forEach((t) => t.fn());
    await new Promise((r) => setTimeout(r, 0));
  };
  return { w, doc: w.document, posted, load, tick };
}

function russianLeft(doc, root) {
  const out = [];
  root.querySelectorAll("[title]").forEach((el) => {
    if (cyr.test(el.getAttribute("title"))) out.push("title: " + el.getAttribute("title"));
  });
  root.querySelectorAll("[data-tip]").forEach((el) => {
    if (cyr.test(el.getAttribute("data-tip"))) out.push("tip: " + el.getAttribute("data-tip"));
  });
  return out;
}

{
  const { w, doc, load } = page();
  load("en");
  w.__lmaSettings.local({ up: true, models: [{ name: "gemma3:4b", installed: true, current: true, vision: true }] });
  w.__lmaSettings.benchResult({
    name: "deepseek",
    report: { provider: "deepseek", model: "deepseek-flash", cases: 7, answered: 7, first_ms: 400, total_ms: 1300, passed: 27, checks: 27, failed: [] },
  });
  assert.deepEqual(russianLeft(doc, doc.body), [], "an English page has no Russian tooltip left");
  const line = doc.querySelector('[data-bres="deepseek"]');
  assert.match(line.textContent, /^0\.4 s to first text/);

  load("ru");
  const plug = doc.querySelector('.prov[data-provider="claude"] [data-test]');
  assert.equal(plug.title, "Проверить подключение", "switching back restores Russian titles");
  assert.match(doc.querySelector('[data-bres="deepseek"]').textContent, /^0,4 с до текста/);
}

{
  const { w, doc, posted, load } = page();
  load("ru");
  const row = (ids) => doc.querySelector(`[data-keyids="${ids}"]`);
  const slots = (ids) => [...row(ids).querySelectorAll(".keygrp")];

  const clear = slots("clear_shots");
  assert.equal(clear.length, 1);
  assert.ok(clear[0].classList.contains("empty"), "an unbound action shows an empty slot");
  assert.match(clear[0].textContent, /Назначить/);
  clear[0].dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  assert.ok(clear[0].classList.contains("capturing"), "clicking the empty slot starts capture");
  doc.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));

  const width = slots("wider|narrower");
  assert.equal(width.length, 2, "both width directions get a slot");
  assert.deepEqual(width.map((g) => g.getAttribute("data-dir")), ["шире", "уже"]);
  const move = slots("move_left|move_right|move_up|move_down");
  assert.deepEqual(move.map((g) => g.getAttribute("data-dir")), ["←", "→", "↑", "↓"]);
  assert.equal(slots("ask")[0].getAttribute("data-dir"), null, "a single action has no direction label");

  const zoom = slots("zoom_in|zoom_out");
  assert.ok(!zoom[0].classList.contains("empty"), "a bound slot is not empty");
  zoom[0].dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  doc.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Backspace", code: "Backspace", bubbles: true }));
  assert.ok(posted.some((m) => m.op === "rebind" && m.id === "zoom_in" && m.accel === ""), "Backspace clears the binding: " + JSON.stringify(posted));
  assert.ok(slots("zoom_in|zoom_out")[0].classList.contains("empty"));

  posted.length = 0;
  slots("ask")[0].dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  doc.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Backspace", code: "Backspace", ctrlKey: true, bubbles: true }));
  assert.ok(posted.some((m) => m.op === "rebind" && m.id === "ask" && m.accel === "<Control>BackSpace"), "Ctrl+Backspace is a binding, not a clear: " + JSON.stringify(posted));
}

{
  const { w, doc, posted, load, tick } = page();
  load("ru");
  const row = doc.querySelector('.prov[data-provider="deepseek"]');
  const kinds = [...row.querySelector(".ct").children]
    .filter((el) => !el.hidden && el.style.display !== "none")
    .map((el) => el.classList.contains("ddwrap") ? "model"
      : el.hasAttribute("data-keybtn") ? "key"
      : el.hasAttribute("data-test") ? "test"
      : el.hasAttribute("data-bench") ? "bench"
      : el.hasAttribute("data-think") ? "think"
      : el.hasAttribute("data-img") ? "img" : el.className);
  assert.deepEqual(kinds, ["model", "key", "test", "bench", "img", "think"]);

  const dsThink = row.querySelector("[data-think]");
  assert.ok(!dsThink.classList.contains("na"), "DeepSeek's thinking toggle works");
  const claudeThink = doc.querySelector('.prov[data-provider="claude"] [data-think]');
  assert.ok(claudeThink.classList.contains("na"), "other providers show the toggle, unavailable");
  assert.equal(claudeThink.getAttribute("aria-disabled"), "true");
  assert.match(claudeThink.title, /нельзя переключить/, "the tooltip says why it is off");
  posted.length = 0;
  claudeThink.click();
  await new Promise((r) => setTimeout(r, 300));
  assert.ok(!posted.some((m) => m.op === "save"), "clicking an unavailable toggle saves nothing");
  assert.ok(!claudeThink.classList.contains("on"), "an unavailable toggle does not switch on");
  dsThink.click();
  await new Promise((r) => setTimeout(r, 300));
  const sent = posted.filter((m) => m.op === "save").map((m) => m.settings.think_on_solve);
  assert.deepEqual(sent.at(-1), { deepseek: true }, "only providers with the mode are sent");

  const keyBtn = row.querySelector("[data-keybtn]");
  const keyBox = row.querySelector("[data-keybox]");
  assert.ok(keyBox.hidden, "the key field starts folded");
  assert.ok(!keyBtn.classList.contains("ok"), "no key saved: the key button is not green");
  keyBtn.click();
  assert.ok(!keyBox.hidden, "clicking the key button opens the field");
  assert.ok(keyBox.querySelector("input.key") && keyBox.querySelector("[data-save]"));

  const input = keyBox.querySelector("input.key");
  posted.length = 0;
  input.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  assert.ok(!posted.some((m) => m.op === "save-key"), "Enter on an empty field does not wipe the key");
  input.value = "sk-test";
  input.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  assert.ok(posted.some((m) => m.op === "save-key" && m.var === "DEEPSEEK_API_KEY" && m.key === "sk-test"));
  assert.ok(keyBox.hidden && keyBtn.classList.contains("ok"), "saving folds the field and greens the button");
  assert.match(keyBtn.title, /сохран/, "the tooltip says the key is saved");

  const claudeKey = doc.querySelector('.prov[data-provider="claude"] [data-keybtn]');
  assert.ok(claudeKey.classList.contains("ok"), "a saved key shows a green key button");

  const line = row.querySelector('[data-bres="deepseek"]');
  assert.equal(line.parentElement, row, "the benchmark line sits under the whole row, not in the name column");
}

{
  const { w, doc, load, tick } = page();
  load("ru");
  const report = { provider: "deepseek", model: "deepseek-flash", cases: 7, answered: 7, first_ms: 400, total_ms: 1300, passed: 26, checks: 27, failed: ["java: x"] };
  w.__lmaSettings.benchResult({ name: "deepseek", done: 3, total: 7 });
  const line = doc.querySelector('[data-bres="deepseek"]');
  assert.equal(w.__late.length, 0, "progress does not start the hide timer");
  w.__lmaSettings.benchResult({ name: "deepseek", report });
  assert.match(line.textContent, /качество 26\/27/);
  const hide = w.__late.find((t) => t.ms >= 10000 && t.ms <= 30000);
  assert.ok(hide, "a finished result schedules hiding in 10-30 s: " + JSON.stringify(w.__late.map((t) => t.ms)));
  await tick();
  assert.equal(line.textContent, "", "the result line goes away");
  const btn = doc.querySelector('.prov[data-provider="deepseek"] [data-bench]');
  assert.match(btn.title, /качество 26\/27/, "the last result stays in the bench button tooltip");

  w.__lmaSettings.benchResult({ name: "deepseek", error: "no key" });
  assert.match(line.textContent, /no key/, "a new result shows again");
  w.__lmaSettings.benchResult({ name: "deepseek", done: 1, total: 7 });
  await tick();
  assert.match(line.textContent, /Замер: 1 из 7/, "an old timer does not hide a running measurement");
}

{
  const { doc, posted, load } = page();
  load("ru");
  const wait = () => new Promise((r) => setTimeout(r, 300));
  const pick = (model) => [...doc.querySelectorAll('.prov[data-provider="claude"] .dd-opt')]
    .find((o) => o.textContent === model).click();
  const think = doc.querySelector('.prov[data-provider="claude"] [data-think]');
  assert.ok(think.classList.contains("na"), "Opus cannot switch thinking");
  pick("claude-haiku-5-5");
  await wait();
  assert.ok(!think.classList.contains("na"), "Haiku can: the toggle follows the chosen model");
  assert.equal(think.getAttribute("aria-disabled"), "false");
  posted.length = 0;
  think.click();
  await wait();
  const last = () => posted.filter((m) => m.op === "save").at(-1).settings;
  assert.equal(last().think_on_solve.claude, true);
  assert.equal(last().models.claude, "claude-haiku-5-5");
  pick("claude-opus-5-5");
  await wait();
  assert.ok(think.classList.contains("na") && !think.classList.contains("on"), "back on Opus it is off again");
  think.click();
  await wait();
  assert.equal(last().think_on_solve.claude, undefined, "an unavailable toggle is not saved");
}

{
  const { doc, w } = page();
  w.__lmaSettings.load({
    language: "ru",
    providers: [{ name: "claude", model: "claude-sonnet-5-5", env: "ANTHROPIC_API_KEY", images: true, enabled: true,
      local: false, custom: false, base_url: null, has_key: true, think_on_solve: true, deepseek: false, think_models: [] }],
    hotkeys: {},
  });
  const think = doc.querySelector('.prov[data-provider="claude"] [data-think]');
  assert.ok(think.classList.contains("na") && !think.classList.contains("on"),
    "a provider whose settings rule the model out keeps the toggle off, even with Sonnet chosen");
}

{
  const { doc, posted, load, w } = page();
  load("en");
  const wait = () => new Promise((r) => setTimeout(r, 300));
  const status = (model, extra) => w.__lmaSettings.local({
    up: true, provider: "ollama", images: true, think_on_solve: false, ...extra,
    models: [{ name: model.name, installed: true, current: true, vision: model.vision, thinking: model.thinking }],
  });
  const qwen = { name: "qwen3:4b", vision: false, thinking: true };
  status(qwen);
  const row = () => doc.querySelector('[data-locallist] .srow');
  const eye = () => row().querySelector("[data-limg]");
  const brain = () => row().querySelector("[data-lthink]");
  assert.ok(row().querySelector("[data-bench]"), "the benchmark stays");
  assert.ok(eye().classList.contains("na") && !eye().classList.contains("on"), "a blind model: no eye");
  assert.match(eye().title, /cannot see/);
  assert.ok(!brain().classList.contains("na") && !brain().classList.contains("on"), "a thinking model, off");
  posted.length = 0;
  brain().click();
  await wait();
  const last = () => posted.filter((m) => m.op === "save").at(-1).settings;
  assert.equal(last().think_on_solve.ollama, true, "the local provider's toggle is saved");
  status(qwen);
  assert.ok(brain().classList.contains("on"), "a status update before the save lands keeps the click");
  status(qwen, { think_on_solve: true });
  status(qwen, { think_on_solve: false });
  assert.ok(!brain().classList.contains("on"), "once saved, the stored value rules again");

  const gemma = { name: "gemma3:4b", vision: true, thinking: false };
  status(gemma);
  assert.ok(eye().classList.contains("on") && !eye().classList.contains("na"), "a seeing model gets the screenshot");
  assert.ok(brain().classList.contains("na"), "gemma3 cannot think");
  assert.match(brain().title, /cannot think/);
  posted.length = 0;
  eye().click();
  await wait();
  assert.equal(last().images.ollama, false, "turning the eye off is saved for the local provider");
}

{
  const shown = (doc) => [...doc.querySelectorAll(".pane")].filter((p) => !p.hidden).map((p) => p.dataset.pane);
  const plain = page();
  assert.deepEqual(shown(plain.doc), ["general"], "settings open on the general pane by default");
  assert.ok(!plain.posted.some((m) => m.op === "setup-status"));

  const fresh = page("setup");
  assert.deepEqual(shown(fresh.doc), ["setup"], "a first run opens straight on the setup pane");
  assert.ok(fresh.posted.some((m) => m.op === "setup-status"), "and asks for the setup status");
  assert.equal(fresh.doc.querySelector('.nav button[data-s="setup"]').getAttribute("aria-selected"), "true");

  plain.w.__lmaSettings.pane("setup");
  assert.deepEqual(shown(plain.doc), ["setup"], "an open window switches to the setup pane when asked");
  plain.w.__lmaSettings.pane("no-such-pane");
  assert.deepEqual(shown(plain.doc), ["setup"], "an unknown pane leaves the window as it was");

  assert.deepEqual(shown(page("no-such-pane").doc), ["general"]);
}

{
  const early = page("setup");
  early.w.__lmaSettings.setup({
    models: [{ name: "parakeet", ru: "Распознавание речи", en: "Speech recognition", installed: false, bytes: 1e9 }],
    checks: [{ ru: "Видеокарта", en: "Graphics card", ok: true }],
  });
  const names = () => [...early.doc.querySelectorAll("[data-setup-models] .nm, [data-setup-checks] .nm")].map((n) => n.textContent);
  assert.deepEqual(names(), ["Распознавание речи", "Видеокарта", "Разрешение на скриншоты"], "rows drawn before the config are in the default language");
  early.load("en");
  assert.deepEqual(names(), ["Speech recognition", "Graphics card", "Screenshot permission"], "an English config redraws setup rows that came first");
  early.doc.querySelector("[data-setup-models] .dl").replaceWith(early.doc.createElement("i"));
  early.load("en");
  assert.equal(early.doc.querySelectorAll("[data-setup-models] i").length, 1, "loading the same language again leaves the rows alone");
}

{
  const win = page("setup");
  win.w.__lmaSettings.setup({
    models: [],
    checks: [{ ru: "Ollama", en: "Ollama", ok: false }],
    grant: false,
  });
  assert.equal(win.doc.querySelector("[data-setup-checks] [data-perm]"), null, "no screenshot permission row where the system grants nothing");
  assert.equal(win.doc.querySelectorAll("[data-setup-checks] .srow").length, 1, "the checks themselves are still listed");
  const linux = page("setup");
  linux.w.__lmaSettings.setup({ models: [], checks: [{ ru: "Портал", en: "Portal", ok: true }], grant: true });
  assert.ok(linux.doc.querySelector("[data-setup-checks] [data-perm] [data-grant]"), "Linux keeps the Grant button");
}

{
  const s = page("setup");
  const models = [{ name: "parakeet", ru: "Черновик", en: "Draft", installed: false, bytes: 1e9 }];
  const fails = () => [...s.doc.querySelectorAll("[data-setup-fail]")].map((n) => n.textContent);
  s.w.__lmaSettings.setup({ models, checks: [] });
  assert.deepEqual(fails(), [], "nothing failed yet");
  s.w.__lmaSettings.setupProgress({ running: false, now: null, failed: ["parakeet: more than 5 bytes came"] });
  s.w.__lmaSettings.setup({ models, checks: [] });
  assert.equal(fails().length, 1, "a failed download stays on the page after the rows are redrawn");
  assert.ok(fails()[0].includes("parakeet: more than 5 bytes came"), "and says why");
  s.w.__lmaSettings.setupProgress({ running: true, now: { name: "parakeet", done: 1, total: 5 }, failed: [] });
  assert.deepEqual(fails(), [], "a new try clears the old failure");
  s.w.__lmaSettings.setupProgress({ running: false, now: null, failed: [] });
  s.w.__lmaSettings.setup({ models, checks: [] });
  assert.deepEqual(fails(), [], "a download that worked leaves no message");
}

{
  const row = (granted) => {
    const s = page("setup");
    s.w.__lmaSettings.setup({ models: [], checks: [{ ru: "Ollama", en: "Ollama", ok: true }], grant: true, granted });
    return s.doc.querySelector("[data-perm]");
  };
  assert.ok(row(true).querySelector(".dot.ok"), "a permission already given is green");
  assert.equal(row(true).querySelector("[data-grant]"), null, "and has nothing to press");
  for (const g of [false, undefined]) {
    assert.ok(row(g).querySelector(".dot.no"), "a missing or unknown permission is red");
    assert.ok(row(g).querySelector("[data-grant]"), "and can be asked for");
  }
}

{
  const { w, doc } = page();
  const menu = (el) => el.dispatchEvent(new w.MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
  assert.equal(menu(doc.querySelector(".nav button")), false, "no browser menu with Reload over the page");
  assert.equal(menu(doc.querySelector("textarea, input[type=text]")), true, "text fields keep the menu with Paste");
}

{
  const { w, doc, posted } = page();
  const sw = () => doc.querySelector("[data-set=fewer_effects]");
  assert.ok(sw(), "the general pane has a fewer effects switch");
  w.__lmaSettings.load({ fewer_effects: true });
  assert.equal(sw().checked, true, "a stored choice is shown");
  w.__lmaSettings.load({ fewer_effects: false });
  assert.equal(sw().checked, false);
  posted.length = 0;
  sw().click();
  await new Promise((r) => setTimeout(r, 300));
  const saves = posted.filter((m) => m.op === "save");
  assert.ok(saves.length, "flipping it saves");
  assert.equal(saves.at(-1).settings.fewer_effects, true);
}

{
  const { w, doc } = page();
  const tabs = [...doc.querySelectorAll("header .nav button")];
  assert.equal(tabs.length, doc.querySelectorAll(".pane").length, "every pane has its tab in the header");
  assert.ok(doc.querySelector("header [data-close]"), "the close button sits in the header with the tabs");
  assert.deepEqual(tabs.map((b) => b.title), tabs.map((b) => b.textContent.trim()), "a tab shown as an icon still says its name");
  w.__lmaSettings.load({ language: "en" });
  assert.equal(tabs[0].title, "General");
  assert.deepEqual(tabs.map((b) => b.title), tabs.map((b) => b.textContent.trim()));
  assert.equal(doc.querySelectorAll("link[rel=stylesheet], script[src]").length, 0, "the page loads nothing from the network");
}

{
  const { w, doc } = page();
  const row = doc.querySelector("[data-monitor-row]");
  w.__lmaSettings.load({});
  assert.equal(w.getComputedStyle(row).display, "none", "one monitor leaves nothing to choose");
  w.__lmaMonitors = 2;
  w.__lmaSettings.load({ overlay_monitor: 1 });
  assert.equal(w.getComputedStyle(row).display, "flex", "two monitors show the choice");
}

{
  const { w, doc } = page();
  const select = (el) => w.getComputedStyle(el).getPropertyValue("user-select");
  assert.equal(select(doc.body), "none", "quick clicks do not select the page");
  for (const el of doc.querySelectorAll("input:not([type=checkbox]), textarea, .preview:not(.empty), [data-info]"))
    assert.equal(select(el), "text", "typed text and system details can be selected");
}

{
  const { w, doc, posted } = page();
  const $ = (s) => doc.querySelector(s);
  const A = w.__lmaSettings, sw = $("[data-set=phone_page]"), card = $("[data-phone]");
  const shown = () => ["on", "wait", "offline", "failed"].filter((k) => !$(`[data-phone-${k}]`).hidden);
  const url = "https://192.168.0.7:47615/?t=abc";
  A.load({ language: "en", phone_page: false });
  A.page({ state: "off" });
  assert.equal(card.classList.contains("open"), false, "off shows no link");
  assert.equal(card.inert, true);
  sw.click();
  await new Promise((r) => setTimeout(r, 700));
  assert.equal(JSON.parse(JSON.stringify(posted)).filter((m) => m.settings?.phone_page === true).length, 1, "the switch is saved once");
  assert.deepEqual(shown(), ["wait"]);
  A.page({ state: "on", url, fingerprint: "AB:CD", qr: { size: 25, path: "M0 0h1v1h-1z" } });
  assert.deepEqual(shown(), ["on"]);
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(w.__scrolled, 1, "the code comes into view after switching on");
  assert.equal($("[data-url]").textContent, url);
  assert.equal($("[data-port]").textContent, "47615");
  assert.equal($("[data-sha]").textContent, "AB:CD");
  assert.equal($("[data-plain]").hidden, true);
  assert.equal($("[data-qr]").getAttribute("viewBox"), "-4 -4 33 33", "a quiet border of four modules");
  assert.equal($("[data-qr] path").getAttribute("d"), "M0 0h1v1h-1z");
  assert.equal(cyr.test(card.textContent), false, card.textContent);
  A.page({ state: "on", url: "http://192.168.0.7:47615/?t=abc", fingerprint: null, qr: null });
  assert.deepEqual(["sha-row", "cert", "plain"].map((k) => $(`[data-${k}]`).hidden), [true, true, false], "plain HTTP warns instead of naming a certificate");
  A.page({ state: "offline" });
  assert.deepEqual(shown(), ["offline"]);
  A.page({ state: "failed", error: "<b>busy</b>" });
  assert.deepEqual(shown(), ["failed"]);
  assert.equal($("[data-err]").textContent, "<b>busy</b>");
  await new Promise((r) => setTimeout(r, 350));
  assert.equal(w.__scrolled, 1, "a later change does not move the page");
  sw.click();
  assert.equal(card.classList.contains("open"), false, "switching off hides the link at once");
}

console.log("settings ui: ok");
