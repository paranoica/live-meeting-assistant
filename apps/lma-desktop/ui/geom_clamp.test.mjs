// Regression test for the overlay panel geometry clamp.
// It extracts the real clampGeom() out of overlay.html and runs it, so the
// single source of truth stays the shipped code: edit the formula and this
// test exercises the edited formula, not a copy.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(join(here, "overlay.html"), "utf8");

const consts = html.match(/var GW_MIN = (\d+), GW_MAX = (\d+)/);
if (!consts) throw new Error("GW_MIN/GW_MAX not found in overlay.html");
const GW_MIN = Number(consts[1]);
const GW_MAX = Number(consts[2]);

const body = html.match(/function clampGeom\(\) \{\n([\s\S]*?)\n {2}\}/);
if (!body) throw new Error("clampGeom body not found in overlay.html");

// gX, gY, gW and the window size are the only inputs the clamp reads or writes.
const run = new Function(
  "st",
  "win",
  `var GW_MIN = ${GW_MIN}, GW_MAX = ${GW_MAX};
   var gX = st.gX, gY = st.gY, gW = st.gW;
   var window = win;
${body[1]}
   return { gX: gX, gY: gY, gW: gW };`,
);

function clamp(st, vw, vh) {
  return run(st, { innerWidth: vw, innerHeight: vh });
}

let fails = 0;
function eq(name, got, want) {
  if (got !== want) {
    console.error(`FAIL ${name}: got ${got}, want ${want}`);
    fails++;
  } else {
    console.log(`ok   ${name}`);
  }
}

// width: min(vw - 8, max(GW_MIN, min(gW, GW_MAX)))
eq("width-normal", clamp({ gX: -1, gY: 14, gW: 700 }, 1920, 1080).gW, 700);
eq("width-caps-at-max", clamp({ gX: -1, gY: 14, gW: 5000 }, 2560, 1440).gW, 2000);
eq("width-floors-at-min", clamp({ gX: -1, gY: 14, gW: 100 }, 1920, 1080).gW, 600);
// window narrower than GW_MIN: fills it (vw - 8), never overflows.
eq("width-fills-narrow", clamp({ gX: -1, gY: 14, gW: 700 }, 500, 400).gW, 492);

// x: gX < 0 is the centered sentinel and is left untouched; else max(0, min(gX, vw - gW)).
eq("x-centered-sentinel", clamp({ gX: -1, gY: 14, gW: 700 }, 1920, 1080).gX, -1);
eq("x-clamped-to-right", clamp({ gX: 1800, gY: 14, gW: 700 }, 1920, 1080).gX, 1220);
eq("x-kept-in-range", clamp({ gX: 300, gY: 14, gW: 700 }, 1920, 1080).gX, 300);
eq("x-narrow-window", clamp({ gX: 5, gY: 14, gW: 700 }, 500, 400).gX, 5);

// y: max(0, min(gY, vh - 40))
eq("y-clamped-to-bottom", clamp({ gX: -1, gY: 2000, gW: 700 }, 1920, 1080).gY, 1040);
eq("y-floors-at-zero", clamp({ gX: -1, gY: -50, gW: 700 }, 1920, 1080).gY, 0);
eq("y-tiny-window", clamp({ gX: -1, gY: 14, gW: 700 }, 1920, 30).gY, 0);

if (fails) {
  console.error(`\n${fails} geometry assertion(s) failed`);
  process.exit(1);
}
console.log("\nall geometry assertions passed");
