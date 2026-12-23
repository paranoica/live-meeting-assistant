import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const html = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@\n", "").replace("@@LMA_JS@@\n", "");
const wait = (ms) => new Promise((r) => setTimeout(r, ms));

const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true, url: "http://localhost/" });
const w = dom.window, d = w.document;
w.ipc = { postMessage() {} };
w.eval(js);
const box = d.getElementById("qwin"), input = d.getElementById("qinput");
const state = () => [box.classList.contains("show"), box.classList.contains("in")];
const escape = () => d.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));

w.__lma.ask();
assert.deepEqual(state(), [true, true], "the box opens");
input.value = "half a question";
w.__lma.ask();
assert.equal(input.value, "half a question", "the shortcut on an open box keeps the text");

escape();
w.__lma.ask();
assert.deepEqual(state(), [true, true], "reopened while it was closing, the box is visible");
assert.equal(input.value, "", "and empty");
await wait(400);
assert.deepEqual(state(), [true, true], "and the old close does not take it away");

escape();
await wait(400);
assert.deepEqual(state(), [false, false], "Escape closes it");
w.close();
