(function () {
  "use strict";
  var marks = [], recording = false;
  function tick(t) {
    if (recording) marks.push(t);
    requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);

  function sleep(ms) { return new Promise(function (r) { setTimeout(r, ms); }); }
  function pct(sorted, p) {
    if (!sorted.length) return 0;
    return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))];
  }
  function summary(name, frames) {
    var gaps = [];
    for (var i = 1; i < frames.length; i++) gaps.push(frames[i] - frames[i - 1]);
    var sorted = gaps.slice().sort(function (a, b) { return a - b; });
    var r = function (x) { return Math.round(x * 10) / 10; };
    return {
      step: name,
      frames: gaps.length,
      p50: r(pct(sorted, 0.5)),
      p95: r(pct(sorted, 0.95)),
      max: r(sorted.length ? sorted[sorted.length - 1] : 0),
      over33: gaps.filter(function (g) { return g > 33.4; }).length,
    };
  }
  async function step(name, ms, body) {
    marks = [];
    recording = true;
    var run = body ? body() : null;
    await sleep(ms);
    recording = false;
    if (run && run.stop) run.stop();
    if (run && run.done) await run.done;
    return summary(name, marks);
  }
  function every(ms, fn) {
    var n = 0, id = setInterval(function () { fn(n++); }, ms);
    return { stop: function () { clearInterval(id); } };
  }
  var WORDS = ("we deploy with blue green releases behind a load balancer so a bad build is drained " +
    "before traffic moves and the database migrations run in two phases expand then contract " +
    "which keeps old and new code working while both versions serve requests").split(" ");
  function sentence(n, from) {
    var out = [];
    for (var i = 0; i < n; i++) out.push(WORDS[(from + i) % WORDS.length]);
    return out.join(" ");
  }
  function apply(u) { window.__lma.apply(JSON.stringify(u)); }

  async function run() {
    var lma = window.__lma;
    var results = [];
    apply({ type: "snapshot", state: { subtitles: [], turns: [], answer: "", answering: false, status: "", voices: 1 } });
    await sleep(800);
    results.push(await step("idle", 2000));

    var sid = 1;
    results.push(await step("subtitles", 4000, function () {
      return every(110, function (n) {
        var final = n % 9 === 8;
        apply({ type: "subtitle", id: sid, who: n % 18 < 9 ? "them" : "me", text: sentence(3 + (n % 9), n), draft: !final });
        if (final) sid++;
      });
    }));

    results.push(await step("answer stream", 5000, function () {
      apply({ type: "answer_start", provider: "bench" });
      var t = every(20, function (n) { apply({ type: "answer_delta", text: (n % 14 === 13 ? "\n\n" : " ") + sentence(3, n * 3) }); });
      return { stop: function () { t.stop(); apply({ type: "answer_end" }); } };
    }));

    results.push(await step("answer scroll", 3000, function () {
      var box = document.getElementById("answers");
      return every(16, function (n) { if (box) box.scrollTop = (n % 120) * 6; });
    }));

    results.push(await step("zoom", 3000, function () {
      var zs = [1, 1.25, 1.5, 1.25, 1, 0.9];
      return every(400, function (n) { lma.view(null, zs[n % zs.length]); });
    }));
    lma.view(null, 1);

    results.push(await step("read modes", 3000, function () {
      return every(500, function () { lma.readNext(); });
    }));
    lma.read("normal");

    results.push(await step("panel collapse and show", 4000, function () {
      return every(700, function (n) {
        if (n % 2 === 0) apply({ type: "snapshot", state: { subtitles: [], turns: [], answer: "", answering: false, status: "", voices: 1 } });
        else apply({ type: "subtitle", id: sid++, who: "them", text: sentence(6, n), draft: false });
      });
    }));

    apply({ type: "snapshot", state: { subtitles: [], turns: [], answer: "", answering: false, status: "", voices: 1 } });
    await sleep(400);
    for (var k = 0; k < 3; k++) apply({ type: "subtitle", id: sid++, who: k % 2 ? "me" : "them", text: sentence(10, k * 7), draft: false });
    apply({ type: "answer_start", provider: "bench" });
    apply({ type: "answer_delta", text: sentence(60, 5) });
    apply({ type: "answer_end" });
    await sleep(600);
    results.push(await step("zoom, short answer", 3000, function () {
      var zs = [1, 1.25, 1.5, 1.25, 1, 0.9];
      return every(400, function (n) { lma.view(null, zs[n % zs.length]); });
    }));
    lma.view(null, 1);

    window.ipc.postMessage(JSON.stringify({ op: "bench", results: results }));
  }

  function start() {
    if (window.__lma && window.ipc) { setTimeout(run, 1500); return; }
    setTimeout(start, 200);
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
