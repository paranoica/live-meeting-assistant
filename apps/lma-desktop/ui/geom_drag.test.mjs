import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";

const here = dirname(fileURLToPath(import.meta.url));
const js = readFileSync(join(here, "overlay.js"), "utf8");
const html = readFileSync(join(here, "overlay.html"), "utf8").replace("@@LMA_CSS@@\n", "").replace("@@LMA_JS@@\n", "");

const dom = new JSDOM(html, { runScripts: "outside-only", pretendToBeVisual: true, url: "http://localhost/" });
const w = dom.window, d = w.document, sent = [];
w.ipc = { postMessage(m) { sent.push(JSON.parse(m)); } };
w.eval(js);
const app = d.getElementById("app");
const place = () => [parseFloat(app.style.left), parseFloat(app.style.top)];
const fire = (el, type, x, y, button = 0) =>
  el.dispatchEvent(new w.MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y, button }));
const drag = (el, button = 0) => {
  w.__lma.geom({ x: 100, y: 100, w: 700 });
  fire(el, "pointerdown", 200, 110, button);
  fire(d, "pointermove", 240, 170);
  fire(d, "pointerup", 240, 170);
  return place();
};
const row = d.querySelector(".chat-top"), mark = d.querySelector(".mark"), clear = d.querySelector('.chat-top [data-cmd="clear"]');

w.__lma.focus(true);
assert.deepEqual(drag(row), [140, 160], "the row with the LMA label moves the panel");
assert.deepEqual(drag(mark), [140, 160], "so does the label itself");
assert.deepEqual(drag(clear), [100, 100], "a button in the row does not");
assert.deepEqual(drag(clear.querySelector("span")), [100, 100], "nor does the icon in the button");
assert.deepEqual(drag(row, 2), [100, 100], "nor does the right mouse button");
assert.deepEqual(drag(d.getElementById("subs")), [100, 100], "nor do the subtitles, their text can be selected");
assert.deepEqual(drag(d.querySelector(".toolbar")), [140, 160], "the toolbar still does");
sent.length = 0;
fire(clear, "click", 200, 110);
assert.ok(sent.some((m) => m.op === "command" && m.line === "clear"), "the button in the row still works");

w.__lma.focus(false);
assert.deepEqual(drag(row), [100, 100], "without focus the panel stays");
w.close();
