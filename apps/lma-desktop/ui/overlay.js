(function () {
  "use strict";
  var ns = "http://www.w3.org/2000/svg";
  function mksvg(id) {
    var s = document.createElementNS(ns, "svg");
    s.setAttribute("viewBox", "0 0 24 24");
    var u = document.createElementNS(ns, "use");
    u.setAttribute("href", "#i-" + id);
    s.appendChild(u);
    return s;
  }
  function el(tag, cls) { var e = document.createElement(tag); if (cls) e.className = cls; return e; }
  function $(id) { return document.getElementById(id); }
  function post(m) { if (window.ipc) window.ipc.postMessage(JSON.stringify(m)); }
  function send(line) { post({ op: "command", line: line }); }

  var lang = window.__lmaLang === "en" ? "en" : "ru";
  function t(k) {
    if (k == null) return k;
    var d = (window.__lmaI18n || {})[lang] || {};
    return d[k] != null ? d[k] : k;
  }
  function tr(s) { return t(s); }
  function applyI18n() {
    document.documentElement.lang = lang;
    document.querySelectorAll("[data-i18n]").forEach(function (e) { e.textContent = t(e.getAttribute("data-i18n")); });
    document.querySelectorAll("[data-i18n-title]").forEach(function (e) { e.setAttribute("title", t(e.getAttribute("data-i18n-title"))); });
    document.querySelectorAll("[data-i18n-ph]").forEach(function (e) { e.setAttribute("placeholder", t(e.getAttribute("data-i18n-ph"))); });
  }
  function retranslateCards() {
    if (!s) return;
    (s.turns || []).forEach(function (tn) {
      var c = turnEls && turnEls.get(tn.id);
      if (!c) return;
      setText(c.querySelector(".qt"), qOf(tn.kind, tn.question));
      setText(c.querySelector(".meta"), metaOf(tn.provider, tn.first_token_ms));
    });
    if (curCard && s.kind) {
      setText(curCard.querySelector(".qt"), qOf(s.kind, s.question));
      setText(curCard.querySelector(".meta"), metaOf(s.provider, s.first_token_ms));
    }
  }
  function setLang(code) {
    lang = code === "en" ? "en" : "ru";
    applyI18n();
    retranslateCards();
    if (s) renderNotice(noticeOf(s));
    if (typeof moveQThumb === "function") moveQThumb();
    renderPrompter();
  }

  $("toolbar").appendChild($("tb").content.cloneNode(true));
  document.querySelectorAll("[data-i]").forEach(function (e) { if (!e.querySelector("svg")) e.appendChild(mksvg(e.getAttribute("data-i"))); });
  applyI18n();
  document.addEventListener("contextmenu", function (e) { e.preventDefault(); });

  var hovX = NaN, hovY = NaN;
  function clearHov() {
    var on = document.querySelectorAll(".hov");
    for (var i = 0; i < on.length; i++) on[i].classList.remove("hov");
  }
  function setHov(target) {
    clearHov();
    for (var el = target; el && el.nodeType === 1; el = el.parentElement) el.classList.add("hov");
  }
  document.addEventListener("pointermove", function (e) {
    if (e.clientX === hovX && e.clientY === hovY) return;
    hovX = e.clientX; hovY = e.clientY;
    setHov(e.target);
  }, true);
  document.addEventListener("pointerout", function (e) {
    if (!e.relatedTarget) { hovX = NaN; hovY = NaN; clearHov(); }
  }, true);

  document.querySelectorAll("[data-cmd]").forEach(function (b) {
    b.addEventListener("click", function () { send(b.getAttribute("data-cmd")); });
  });
  var tbEl = document.querySelector(".toolbar");
  if (tbEl) tbEl.addEventListener("pointerdown", function (e) {
    if (e.button !== 0 || e.target.closest("[data-cmd]")) return;
    startGeomDrag(e, "move");
  });
  var wgripEl = document.querySelector(".wgrip");
  if (wgripEl) wgripEl.addEventListener("pointerdown", function (e) { startGeomDrag(e, "width"); });
  $("answers").addEventListener("wheel", function () { pinned = null; }, { passive: true });
  $("prompter").addEventListener("wheel", function (e) {
    e.preventDefault();
    prompt.shift += e.deltaY > 0 ? 1 : -1;
    renderPrompter();
  }, { passive: false });
  var qinput = $("qinput"), qmode = "hint";
  function qCmd(t) { return (qmode === "solve" ? "solve " : "question ") + t; }
  function growQ() {
    qinput.style.height = "auto";
    qinput.style.height = Math.min(qinput.scrollHeight, 112) + "px";
    $("qsend").disabled = qinput.value.trim() === "";
  }
  function moveQThumb() {
    var seg = $("qseg"), thumb = seg.querySelector(".qthumb");
    var b = seg.querySelector("[aria-pressed='true']") || seg.querySelector("button");
    if (b && b.offsetWidth) { thumb.style.left = b.offsetLeft + "px"; thumb.style.width = b.offsetWidth + "px"; }
  }
  function setQMode(m) {
    qmode = m;
    document.querySelectorAll("#qseg button").forEach(function (x) {
      x.setAttribute("aria-pressed", x.getAttribute("data-qmode") === m ? "true" : "false");
    });
    moveQThumb();
  }
  var qCloseTimer = null;
  function openQ() {
    var q = $("qwin");
    if (qCloseTimer) { clearTimeout(qCloseTimer); qCloseTimer = null; }
    if (q.classList.contains("show")) { qinput.focus(); return; }
    qinput.value = ""; setQMode("hint");
    q.classList.add("show");
    void q.offsetWidth;
    q.classList.add("in");
    growQ(); moveQThumb();
    qinput.focus();
    requestAnimationFrame(function () { if (q.classList.contains("show")) qinput.focus(); });
    setTimeout(function () { if (q.classList.contains("show")) qinput.focus(); }, 70);
    scheduleRects();
  }
  function closeQ() {
    var q = $("qwin");
    if (!q.classList.contains("show")) return;
    qinput.blur();
    q.classList.remove("in");
    function fin() { qCloseTimer = null; q.classList.remove("show"); qinput.value = ""; scheduleRects(); }
    if (reduceMotion) fin();
    else { if (qCloseTimer) clearTimeout(qCloseTimer); qCloseTimer = setTimeout(fin, 230); }
  }
  function submitQ() { var t = qinput.value.trim(); if (t) { send(qCmd(t)); closeQ(); } }
  qinput.addEventListener("input", growQ);
  qinput.addEventListener("keydown", function (e) {
    if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); submitQ(); }
  });
  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape" && $("qwin").classList.contains("show")) { e.preventDefault(); closeQ(); }
  });
  document.addEventListener("keydown", function (e) {
    if (!(e.ctrlKey && e.shiftKey) || e.altKey || e.metaKey) return;
    if (!$("app").classList.contains("focus")) return;
    var t = e.target;
    if (t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.isContentEditable)) return;
    var step = 20, dx = 0, dy = 0, dw = 0;
    switch (e.code) {
      case "ArrowLeft": dx = -step; break;
      case "ArrowRight": dx = step; break;
      case "ArrowUp": dy = -step; break;
      case "ArrowDown": dy = step; break;
      case "Equal": dw = step; break;
      case "Minus": dw = -step; break;
      default: return;
    }
    e.preventDefault();
    nudge(dx, dy, dw);
  });
  $("qwin").addEventListener("mousedown", function (e) {
    if (e.target === qinput) return;
    if (e.target.closest && e.target.closest("#qseg button, #qsend")) return;
    e.preventDefault();
    qinput.focus();
  });
  $("qsend").addEventListener("click", submitQ);
  document.querySelectorAll("#qseg button").forEach(function (b) {
    b.addEventListener("click", function () { setQMode(b.getAttribute("data-qmode")); qinput.focus(); });
  });
  window.addEventListener("resize", function () { if ($("qwin").classList.contains("show")) moveQThumb(); });

  var s = null, recBase = 0, recAt = 0;
  var keep = 4;
  var openTurns = new Set();
  var subEls = new Map();
  var turnEls = new Map();
  var curCard = null;
  var curAsked = null;
  var curStreamNode = null;
  var curCodeEl = null;
  var curCodeText = "";
  var streamFences = 0;
  var liveOpen = true;

  function withSubtitle(subs, u) {
    var line = { id: u.id, who: u.who, text: u.text, draft: u.draft, voice: u.voice };
    var old = subs.findIndex(function (x) { return x.id === u.id; });
    if (old >= 0) {
      if (!subs[old].draft && u.draft) return subs;
      return subs.map(function (x, i) { return i === old ? line : x; });
    }
    var at = subs.findIndex(function (x) { return x.id > u.id; });
    var out = subs.slice();
    out.splice(at < 0 ? out.length : at, 0, line);
    return out.slice(-keep);
  }

  var common = "`[^`]+`|\\*\\*[^*\\s](?:[^*]*[^*\\s])?\\*\\*|__[^_\\s](?:[^_]*[^_\\s])?__|\\*[^*\\s](?:[^*]*[^*\\s])?\\*";
  var re = (function () {
    try { return new RegExp("(" + common + "|(?<![\\p{L}\\p{N}])_[^_\\s](?:[^_]*[^_\\s])?_(?![\\p{L}\\p{N}]))", "u"); }
    catch (e) { return new RegExp("(" + common + ")", "u"); }
  })();
  function inline(parent, src) {
    var rest = src;
    while (rest) {
      var m = rest.match(re);
      if (!m) { parent.append(rest); break; }
      parent.append(rest.slice(0, m.index));
      var tok = m[0];
      if (tok[0] === "`") { var c = el("code"); c.textContent = tok.slice(1, -1); parent.append(c); }
      else if (tok.startsWith("**") || tok.startsWith("__")) { var b = el("strong"); inline(b, tok.slice(2, -2)); parent.append(b); }
      else { var i = el("em"); inline(i, tok.slice(1, -1)); parent.append(i); }
      rest = rest.slice(m.index + tok.length);
    }
  }

  var KW = new Set(("def return if elif else for while in import from class lambda try except finally with as and or not is None True False async await yield pass break continue raise global nonlocal del assert function const let var new typeof instanceof delete void this null undefined func package type struct interface map range go defer chan select case switch default fn impl match pub mut use mod self Self where enum trait loop move ref dyn unsafe extern crate super static int str bool float").split(" "));
  function highlight(src) {
    var frag = document.createDocumentFragment();
    var reTok = /(#[^\n]*|\/\/[^\n]*|\/\*[\s\S]*?\*\/)|("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'|`(?:[^`\\]|\\.)*`)|(\b\d[\d_]*(?:\.\d+)?\b)|([A-Za-z_$][\w$]*)/g;
    var last = 0, m;
    function raw(t) { if (t) frag.append(t); }
    function span(t, c) { var n = el("span", c); n.textContent = t; frag.append(n); }
    while ((m = reTok.exec(src))) {
      raw(src.slice(last, m.index));
      if (m[1]) span(m[1], "cm");
      else if (m[2]) span(m[2], "st");
      else if (m[3]) span(m[3], "nu");
      else { var w = m[4]; if (KW.has(w)) span(w, "kw"); else if (src[reTok.lastIndex] === "(") span(w, "fn"); else raw(w); }
      last = reTok.lastIndex;
    }
    raw(src.slice(last));
    return frag;
  }

  function splitBlocks(src) {
    var out = [], para = [], list = null, code = null;
    function flushPara() { if (para.length) { out.push({ type: "p", text: para.join(" ") }); para = []; } }
    (src || "").split("\n").forEach(function (line) {
      if (code) {
        if (line.trimStart().startsWith("```")) { code.closed = true; out.push(code); code = null; }
        else code.inner.push(line);
        return;
      }
      var t = line.trim(), m;
      if (t.startsWith("```")) { flushPara(); list = null; code = { type: "code", inner: [], closed: false }; }
      else if (!t) { flushPara(); list = null; }
      else if (/^([-*_])(\s*\1){2,}$/.test(t)) { flushPara(); list = null; out.push({ type: "hr" }); }
      else if ((m = t.match(/^(#{1,6}) (.*)$/))) { flushPara(); list = null; out.push({ type: "h", level: m[1].length, text: m[2] }); }
      else if ((m = t.match(/^(?:([-*+])|(\d{1,3})[.)]) (.*)$/))) {
        flushPara();
        var tag = m[1] ? "ul" : "ol";
        if (!list || list.tag !== tag) { list = { type: "list", tag: tag, start: m[2] ? Number(m[2]) : null, items: [] }; out.push(list); }
        list.items.push(m[3]);
      } else { list = null; para.push(t); }
    });
    flushPara();
    if (code) out.push(code);
    return out;
  }
  function renderBlock(b) {
    if (b.type === "p") { var p = el("p"); inline(p, b.text); return p; }
    if (b.type === "h") { var h = el("h" + Math.min(3, b.level)); inline(h, b.text); return h; }
    if (b.type === "hr") return el("hr");
    if (b.type === "list") {
      var lst = el(b.tag); if (b.start != null) lst.start = b.start;
      b.items.forEach(function (it) { var li = el("li"); inline(li, it); lst.append(li); });
      return lst;
    }
    var pre = el("pre"), cd = el("code"); pre.append(cd);
    cd.replaceChildren(highlight(b.inner.join("\n")));
    return pre;
  }
  function blockKey(b) {
    if (b.type === "p") return "p\x00" + b.text;
    if (b.type === "h") return "h" + b.level + "\x00" + b.text;
    if (b.type === "hr") return "hr";
    if (b.type === "list") return "l\x00" + b.tag + "\x00" + b.start + "\x00" + b.items.join("\x01");
    return "c" + (b.closed ? 1 : 0) + "\x00" + b.inner.join("\n");
  }
  function markdown(src) {
    var root = document.createDocumentFragment();
    splitBlocks(src).forEach(function (b) { root.append(renderBlock(b)); });
    return root;
  }
  function streamBlocks(card, a) {
    var body = card.querySelector(".body");
    var blocks = splitBlocks(a), keys = blocks.map(blockKey), old = card._blockKeys || [], i = 0;
    while (i < keys.length && i < old.length && keys[i] === old[i]) i++;
    while (body.childNodes.length > i) body.removeChild(body.lastChild);
    for (var j = i; j < blocks.length; j++) body.appendChild(renderBlock(blocks[j]));
    card._blockKeys = keys;
  }

  function clock(ms) {
    var tt = Math.floor(ms / 1000), h = Math.floor(tt / 3600), m = Math.floor(tt / 60) % 60, sec = tt % 60;
    function p(n) { return String(n).padStart(2, "0"); }
    return h ? h + ":" + p(m) + ":" + p(sec) : p(m) + ":" + p(sec);
  }
  function tick() {
    if (!s) return;
    var seg = document.querySelector(".seg.rec .t");
    if (seg) seg.textContent = clock(recBase + (s.recording ? Date.now() - recAt : 0));
  }

  function qOf(kind, q) { return q || tr(kind === "solve" ? "Задача на экране" : "Подсказка по разговору"); }
  function metaOf(provider, firstMs) {
    var lat = firstMs != null ? " · " + (firstMs / 1000).toFixed(1) + (lang === "en" ? " s" : " с") : "";
    return (provider || "") + lat;
  }

  function actBtn(kind) {
    var b = el("button", "act " + kind);
    var tk = kind === "del" ? "Удалить эту реплику" : kind === "hint" ? "Подсказка по этой реплике" : "Решить по этой реплике";
    b.title = t(tk); b.setAttribute("data-i18n-title", tk);
    var ic = el("span", "ic"); ic.append(mksvg(kind === "del" ? "x" : kind === "hint" ? "light" : "code"));
    b.append(ic);
    return b;
  }
  function newBubble(x) {
    var b = el("div");
    b.dataset.id = x.id;
    var w = el("span"), wl = el("span"), t = el("span", "txt"), a = el("span", "acts");
    w.append(wl);
    var hint = actBtn("hint"), solve = actBtn("solve"), del = actBtn("del");
    a.append(hint, solve, del);
    b.append(w, t, a);
    b._who = w; b._wl = wl; b._txt = t;

    hint.addEventListener("click", function (e) { e.stopPropagation(); if (b._text) send("question " + b._text); });
    solve.addEventListener("click", function (e) { e.stopPropagation(); if (b._text) send("solve " + b._text); });
    del.addEventListener("click", function (e) {
      e.stopPropagation();
      if (b._deleting) return; b._deleting = true;
      var id = x.id;
      fadeThenCollapse(b, function () { subEls.delete(id); post({ op: "drop-subtitle", id: id }); });
    });
    fillBubble(b, x);
    return b;
  }

  function sigOf(x) {
    return x.id + "|" + (x.draft ? 1 : 0) + "|" + (x.who || "") + "|" + (x.voice || 0) + "|" + (s.voices || 0) + "|" + x.text;
  }
  var SUB_WORD_CAP = 60;
  function capWords(t) {
    var w = t.split(/\s+/);
    if (w.length <= SUB_WORD_CAP) return t;
    return "… " + w.slice(w.length - SUB_WORD_CAP).join(" ");
  }
  function fillBubble(b, x) {
    b._text = x.text; b._sig = sigOf(x);
    b.className = "bubble" + (x.draft ? " draft" : "") + (x.who ? "" : " nowho");
    b._txt.textContent = capWords(x.text);
    var w = b._who;
    if (x.who) {
      w.style.display = "";
      if (x.who === "me") { w.className = "who me"; b._wl.textContent = t("Я"); b._wl.setAttribute("data-i18n", "Я"); }
      else if (x.voice) { var n = x.voice; w.className = "who v" + Math.min(n, 2); b._wl.textContent = String(n); b._wl.removeAttribute("data-i18n"); }
      else if (x.draft) { w.className = "who pending"; b._wl.innerHTML = "<i></i><i></i><i></i>"; b._wl.removeAttribute("data-i18n"); }
      else { w.className = "who v1"; b._wl.textContent = "1"; b._wl.removeAttribute("data-i18n"); }
    } else w.style.display = "none";
  }
  var pinned = null;
  function follow() {
    var a = $("answers");
    if (!a || !pinned) return;
    if (pinned.parentNode !== a || pinned !== a.lastChild) { pinned = null; return; }
    var to = Math.min(pinned.offsetTop, a.scrollHeight - a.clientHeight);
    if (to > a.scrollTop) a.scrollTop = to;
    if (a.scrollTop >= pinned.offsetTop) pinned = null;
  }
  var READ_MODES = ["normal", "column", "prompter"];
  var READ_LABEL = { normal: "Обычный", column: "Колонка", prompter: "Суфлёр" };
  var readMode = "normal";
  try { if (READ_MODES.indexOf(localStorage.getItem("lma-read-mode")) >= 0) readMode = localStorage.getItem("lma-read-mode"); } catch (e) {}
  var LINE_WORDS = 4, LINE_CHARS = 30, LAG = 2;
  var prompt = { seq: null, from: 0, heard: new Map(), text: null, lines: [], toks: [], lineOf: [], start: [], p: 0, shift: 0 };

  function setReadMode(m) {
    if (READ_MODES.indexOf(m) < 0) m = "normal";
    readMode = m;
    try { localStorage.setItem("lma-read-mode", m); } catch (e) {}
    var a = $("app");
    a.classList.toggle("read-col", m === "column");
    a.classList.toggle("read-prompt", m === "prompter");
    var b = $("rmode");
    if (b) { b.setAttribute("data-i18n", READ_LABEL[m]); b.textContent = t(READ_LABEL[m]); }
    $("prompter").hidden = m !== "prompter";
    if (m !== "prompter" && curCard) { pinned = curCard; follow(); }
    renderPrompter();
    capAnswers();
    scheduleRects();
  }
  function nextReadMode() { setReadMode(READ_MODES[(READ_MODES.indexOf(readMode) + 1) % READ_MODES.length]); }
  function normTok(w) { return w.toLowerCase().replace(/ё/g, "е").replace(/[^\p{L}\p{N}]+/gu, ""); }
  function sameTok(a, b) { return a === b || (a.length >= 5 && b.length >= 5 && a.slice(0, 4) === b.slice(0, 4)); }
  function plainAnswer(src) {
    return (src || "").replace(/```[\s\S]*?(```|$)/g, " ").replace(/`/g, "")
      .replace(/\*\*|__/g, "").replace(/^\s{0,3}#+\s+/gm, "").replace(/^\s*(?:[-*•]|\d+[.)])\s+/gm, "");
  }
  function chunkAnswer(text) {
    var lines = [];
    text.split(/\n+/).forEach(function (para) {
      var cur = [];
      para.split(/\s+/).filter(Boolean).forEach(function (w) {
        cur.push(w);
        if (cur.length >= LINE_WORDS || cur.join(" ").length >= LINE_CHARS || (cur.length >= 2 && /[.,;:!?)]$/.test(w))) { lines.push(cur); cur = []; }
      });
      if (cur.length) lines.push(cur);
    });
    return lines;
  }
  function loadPrompt(text) {
    if (text === prompt.text || (text && prompt.text && prompt.text.indexOf(text) === 0)) return;
    if (prompt.text && text.indexOf(prompt.text) !== 0) newPrompt();
    prompt.text = text;
    prompt.lines = chunkAnswer(plainAnswer(text));
    prompt.toks = []; prompt.lineOf = []; prompt.start = [];
    prompt.lines.forEach(function (ws, li) {
      prompt.start.push(prompt.toks.length);
      ws.forEach(function (w) { prompt.toks.push(normTok(w)); prompt.lineOf.push(li); });
    });
  }
  function trackSpeech() {
    var toks = prompt.toks, p = 0;
    (s.subtitles || []).forEach(function (x) { if (x.who === "me" && x.id > prompt.from) prompt.heard.set(x.id, x.text); });
    Array.from(prompt.heard.keys()).sort(function (a, b) { return a - b; }).forEach(function (id) {
      prompt.heard.get(id).split(/\s+/).forEach(function (w) {
        var h = normTok(w);
        if (!h) return;
        var near = Math.min(toks.length, p + (h.length >= 4 ? 7 : 2)), j;
        for (j = p; j < near; j++) if (toks[j] && sameTok(toks[j], h)) { p = j + 1; return; }
        if (h.length < 6) return;
        for (j = near; j < Math.min(toks.length, p + 30); j++) if (toks[j] === h) { p = j + 1; return; }
      });
    });
    if (p > prompt.p) prompt.p = p;
  }
  function renderPrompter() {
    if (readMode !== "prompter" || !s) return;
    var box = $("prompter"), prev = box.children[0], cur = box.children[1], next = box.children[2];
    var text = s.answer || "";
    if (!text && !s.kind && s.turns && s.turns.length) text = s.turns[s.turns.length - 1].answer || "";
    loadPrompt(text);
    trackSpeech();
    var n = prompt.lines.length;
    cur.classList.toggle("wait", !n);
    if (!n) {
      prev.textContent = ""; next.textContent = "";
      cur.textContent = s.error ? t(s.error) : s.kind && !s.answering ? t("В ответе нет текста для чтения") : t("Ждём подсказку");
      return;
    }
    var at = Math.min(prompt.p + LAG, prompt.toks.length - 1);
    var li = Math.max(0, Math.min(n - 1, prompt.lineOf[at] + prompt.shift));
    prompt.shift = li - prompt.lineOf[at];
    prev.textContent = li > 0 ? prompt.lines[li - 1].join(" ") : "";
    next.textContent = li + 1 < n ? prompt.lines[li + 1].join(" ") : "";
    cur.replaceChildren();
    prompt.lines[li].forEach(function (w, k) {
      var sp = el("span", prompt.start[li] + k < prompt.p ? "said" : "");
      sp.textContent = (k ? " " : "") + w;
      cur.append(sp);
    });
  }
  function newPrompt() {
    var done = (s.subtitles || []).filter(function (x) { return !x.draft; }).map(function (x) { return x.id; });
    prompt.seq = s.ask_seq; prompt.from = done.length ? Math.max.apply(null, done) : 0;
    prompt.text = null; prompt.p = 0; prompt.shift = 0; prompt.heard = new Map();
  }
  var curZoom = 1, wiping = false;
  function capAnswers() {
    var a = $("answers"); if (!a) return;
    var top = a.getBoundingClientRect().top;
    a.style.maxHeight = Math.max(140, Math.round((window.innerHeight * 0.5 - top) / curZoom)) + "px";
  }
  function collapseRemove(c) {
    if (reduceMotion || !c.animate || wiping) { c.remove(); return; }
    var h = c.offsetHeight;
    c.style.overflow = "hidden";
    var a = c.animate(
      [{ height: h + "px", opacity: 1, marginTop: "0px" },
       { height: "0px", opacity: 0, marginTop: "-7px" }],
      { duration: 220, easing: "cubic-bezier(.4,0,.58,1)", fill: "forwards" }
    );
    a.onfinish = a.oncancel = function () { c.remove(); updateEmpty(); };
  }
  function fadeThenCollapse(c, after) {
    var fade, col, dead = false;
    function done() { if (dead) return; dead = true; c.remove(); updateEmpty(); if (after) after(); }
    c._undelete = function () {
      dead = true;
      if (fade) { try { fade.cancel(); } catch (e) {} }
      if (col) { try { col.cancel(); } catch (e) {} }
      c.style.overflow = ""; c.style.opacity = ""; c.style.height = ""; c.style.marginTop = "";
      c._deleting = false; c._undelete = null;
    };
    if (reduceMotion || !c.animate) { done(); return; }
    if (am("sub") === "height") {
      var h0 = c.offsetHeight;
      c.style.overflow = "hidden";
      col = c.animate([{ height: h0 + "px", marginTop: "0px" }, { height: "0px", marginTop: "-9px" }],
        { duration: 220, easing: "cubic-bezier(.4,0,.58,1)", fill: "forwards" });
      col.onfinish = col.oncancel = done;
      return;
    }
    fade = c.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 160, easing: "ease", fill: "forwards" });
    fade.oncancel = done;
    fade.onfinish = function () {
      if (dead) return;
      var h = c.offsetHeight;
      c.style.overflow = "hidden";
      col = c.animate([{ height: h + "px", marginTop: "0px" }, { height: "0px", marginTop: "-9px" }],
        { duration: 190, easing: "cubic-bezier(.4,0,.58,1)", fill: "forwards" });
      col.onfinish = col.oncancel = done;
    };
  }

  function classifyBubbles() {
    var list = [], boxed = [];
    subEls.forEach(function (b) { b.classList.remove("boxed"); list.push(b); });
    list.forEach(function (b) {
      var cs = getComputedStyle(b._txt);
      var lh = parseFloat(cs.lineHeight) || 19.5;
      var pad = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
      boxed.push(Math.round((b._txt.offsetHeight - pad) / lh) >= 3);
    });
    list.forEach(function (b, i) { if (boxed[i]) b.classList.add("boxed"); });
  }
  var prefersReduced = false, autoLow = false, userEffects = window.__lmaFewerEffects !== true;
  var reduceMotion = false, motionQuery = null;
  try { motionQuery = matchMedia("(prefers-reduced-motion: reduce)"); prefersReduced = !!motionQuery.matches; } catch (e) {}
  function applyEffects() {
    var root = document.documentElement;
    reduceMotion = prefersReduced || !userEffects;
    root.classList.toggle("calm", reduceMotion);
    if (reduceMotion || autoLow) root.dataset.perf = "low";
    else delete root.dataset.perf;
  }
  function effects(on) { userEffects = !!on; applyEffects(); }
  applyEffects();
  if (motionQuery) {
    var onMotion = function (e) { prefersReduced = !!e.matches; applyEffects(); };
    try { motionQuery.addEventListener("change", onMotion); } catch (e) { try { motionQuery.addListener(onMotion); } catch (e2) {} }
  }
  function am(k) {
    var s = (window.__anim || ""), parts = s.trim().split(/\s+/);
    for (var i = 0; i < parts.length; i++) {
      var e = parts[i].indexOf("=");
      if (e > 0 && parts[i].slice(0, e) === k) return parts[i].slice(e + 1);
    }
    return "";
  }
  function easeOf(n, def) {
    switch (n) {
      case "linear": return "linear";
      case "out": return "cubic-bezier(0,0,.2,1)";
      case "std": return "cubic-bezier(.4,0,.2,1)";
      case "snap": return "cubic-bezier(.2,.9,.3,1)";
      case "soft": return "ease";
      default: return def;
    }
  }

  function animateIn(elm) {
    if (reduceMotion || !elm.animate) return;
    var h = elm.scrollHeight;
    if (!h) return;
    var ov = elm.style.overflow;
    elm.style.overflow = "hidden";

    var a = elm.animate(
      [{ height: "0px" },
       { height: h + "px" }],
      { duration: 230, easing: "cubic-bezier(.22,.61,.36,1)" }
    );
    elm._inAnim = a;
    a.onfinish = a.oncancel = function () { elm.style.overflow = ov; elm._inAnim = null; };
  }
  function expandThenFade(c) {
    if (reduceMotion || !c.animate) return;
    var h = c.scrollHeight;
    if (!h) return;
    var ov = c.style.overflow;
    c.style.overflow = "hidden"; c.style.opacity = "0";
    var col = c.animate(
      [{ height: "0px", marginTop: "-9px" }, { height: h + "px", marginTop: "0px" }],
      { duration: 190, easing: "cubic-bezier(.4,0,.58,1)" }
    );
    c._inAnim = col;
    col.onfinish = col.oncancel = function () {
      c.style.overflow = ov; c.style.height = ""; c.style.marginTop = ""; c._inAnim = null;
      var fd = c.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 160, easing: "ease" });
      fd.onfinish = fd.oncancel = function () { c.style.opacity = ""; };
    };
  }
  function reveal(elm) { if (am("sub") === "height") animateIn(elm); else expandThenFade(elm); }

  var suppressSubAnim = false;
  function renderSubs() {
    var subs = keep > 0 ? (s.subtitles || []).slice(-keep) : [];
    var box = $("subs"), seen = new Set(), prev = null;
    box.style.setProperty("--keep", String(Math.max(keep, 1)));
    var fresh = [];
    subs.forEach(function (x) {
      seen.add(x.id);
      var b = subEls.get(x.id);
      if (b) { if (b._deleting && b._undelete) b._undelete(); if (b._sig !== sigOf(x)) fillBubble(b, x); }
      else { b = newBubble(x); subEls.set(x.id, b); fresh.push(b); }
      var inPlace = prev ? b.previousSibling === prev : b === box.firstChild;
      if (!inPlace) box.insertBefore(b, prev ? prev.nextSibling : box.firstChild);
      prev = b;
    });
    subEls.forEach(function (b, id) { if (!seen.has(id) && !b._deleting) { b.remove(); subEls.delete(id); } });
    classifyBubbles();
    renderSubs._fresh = fresh;
    if (!suppressSubAnim && fresh.length <= 2) fresh.forEach(reveal);
    capAnswers();
    markSubsOver();
  }
  var subsOverTimer = null;
  function subsOver() {
    var box = $("subs"), f = box.firstChild;
    box.classList.toggle("over", !!f && f.getBoundingClientRect().top < box.getBoundingClientRect().top - 0.5);
  }
  function markSubsOver() {
    subsOver();
    clearTimeout(subsOverTimer);
    subsOverTimer = setTimeout(subsOver, 420);
  }

  function setOpen(ans, open) { ans.classList.toggle("open", open); ans.classList.toggle("collapsed", !open); }
  function turnToggle(ans, id) {
    return function () { var now = !ans.classList.contains("open"); setOpen(ans, now); if (now) openTurns.add(id); else openTurns.delete(id); };
  }
  function liveToggle(ans) {
    return function () { liveOpen = !ans.classList.contains("open"); setOpen(ans, liveOpen); };
  }
  function card(o) {
    var ans = el("div");
    ans._kind = o.kind;
    ans.className = "ans" + (o.kind === "solve" ? " solvek" : "") + (o.hero ? " hero" : "") +
      (o.open ? " open" : " collapsed");
    var bar = el("div", "bar");
    var badge = el("span", "badge " + (o.kind === "solve" ? "solve" : "hint"));
    var bi = el("span", "ic"); bi.append(mksvg(o.kind === "solve" ? "code" : "light"));
    badge.append(bi);
    var q = el("span", "q"), qt = el("span", "qt"); qt.textContent = o.question || ""; q.append(qt);
    var m = el("span", "meta"); m.textContent = o.meta || "";
    var chev = el("span", "chev ic"); chev.append(mksvg("chev"));
    var del = el("span", "del ic"); del.append(mksvg("x"));
    del.addEventListener("click", function (e) { e.stopPropagation(); if (ans._turnId != null) post({ op: "drop-turn", id: ans._turnId }); else send("dismiss"); });
    ans._del = del;
    if (o.id != null) ans._turnId = o.id;
    bar.append(badge, q, m, del, chev);
    var bwrap = el("div", "bwrap"), bwin = el("div", "bwin"), body = el("div", "body md");
    bwin.append(body); bwrap.append(bwin);
    ans.append(bar, bwrap);
    fillBody(ans, o);

    if (o.id != null) ans._toggle = turnToggle(ans, o.id);
    else if (o.live) ans._toggle = liveToggle(ans);
    bar.addEventListener("click", function () { if (ans._toggle) ans._toggle(); });

    bar.addEventListener("mouseenter", function () {
      var over = qt.scrollWidth - q.clientWidth;
      if (over > 4) { qt.style.transitionDuration = Math.max(1, over / 55) + "s"; qt.style.transform = "translateX(" + (-over - 6) + "px)"; }
    });
    bar.addEventListener("mouseleave", function () { qt.style.transitionDuration = ".25s"; qt.style.transform = "translateX(0)"; });
    return ans;
  }
  function errBox(msg) {
    var e = el("div", "err"), ei = el("span", "ic"); ei.append(mksvg("alert"));
    var et = el("span", "etxt"); et.textContent = msg;
    e.append(ei, et); return e;
  }
  function fenceCount(t) { return ((t || "").match(/```/g) || []).length; }
  function lastTextNode(elm) {
    var w = document.createTreeWalker(elm, NodeFilter.SHOW_TEXT), last = null;
    while (w.nextNode()) last = w.currentNode;
    return last;
  }

  function fillBody(ans, o) {
    setText(ans.querySelector(".meta"), o.meta);
    var body = ans.querySelector(".body");
    body.replaceChildren();
    ans._blockKeys = null;
    if (ans === curCard) { curStreamNode = null; curCodeEl = null; curCodeText = ""; streamFences = 0; }
    if (o.error) { body.append(errBox(o.error)); return; }
    if (o.busy && !(o.answer || "").length) {
      var th = el("div", "thinking");
      if (o.reading) { var rl = el("span", "rlab"); rl.textContent = tr("Читаю экран"); th.append(rl); }
      th.append(el("i"), el("i"), el("i")); body.append(th); return;
    }
    if (o.busy) {
      body.append(markdown(o.answer || ""));
      if (window.__streamFast) ans._blockKeys = splitBlocks(o.answer || "").map(blockKey);
      if (ans === curCard) grabStreamHandles(body, o.answer || "");
      return;
    }
    body.append(markdown(o.answer || ""));
  }

  function grabStreamHandles(body, a) {
    streamFences = fenceCount(a);
    if (streamFences % 2 === 1) {
      var codes = body.querySelectorAll("pre code");
      curCodeEl = codes.length ? codes[codes.length - 1] : null;
      curCodeText = curCodeEl ? curCodeEl.textContent : "";
      curStreamNode = null;
    } else {
      curCodeEl = null; curCodeText = "";

      var last = lastTextNode(body);
      curStreamNode = (last && last.parentElement && !last.parentElement.closest("pre,code,em,strong")) ? last : null;

      if (curStreamNode) { var sp = (a.match(/[^\S\n]+$/) || [""])[0]; if (sp) curStreamNode.data += sp; }
    }
  }
  function setText(elm, t) { if (elm && elm.textContent !== (t || "")) elm.textContent = t || ""; }

  function toTurn(c, tn) {
    if (c._inAnim) c._inAnim.cancel();
    c.classList.remove("hero");
    setText(c.querySelector(".qt"), qOf(tn.kind, tn.question));
    setText(c.querySelector(".meta"), metaOf(tn.provider, tn.first_token_ms));
    var body = c.querySelector(".body"); body.replaceChildren();
    if (tn.error) body.append(errBox(tn.error));
    else body.append(markdown(tn.answer || ""));
    c._toggle = turnToggle(c, tn.id);
    c._turnId = tn.id;
    setOpen(c, openTurns.has(tn.id));
  }

  function renderAnswers() {
    var box = $("answers"), turns = s.turns || [], seen = new Set(), prev = null;
    var wasEmpty = !box.childElementCount, pin = null;

    if (curCard && curAsked !== s.ask_seq) {
      var last = turns.length ? turns[turns.length - 1] : null;
      if (last && !turnEls.has(last.id)) { turnEls.set(last.id, curCard); toTurn(curCard, last); }
      else curCard.remove();
      curCard = null; curAsked = null; curStreamNode = null;
    }

    var fresh = [];
    turns.forEach(function (tn) {
      seen.add(tn.id);
      var c = turnEls.get(tn.id);
      if (!c) {
        c = card({ id: tn.id, kind: tn.kind, question: qOf(tn.kind, tn.question),
          answer: tn.answer, error: tn.error, meta: metaOf(tn.provider, tn.first_token_ms),
          open: openTurns.has(tn.id) });
        turnEls.set(tn.id, c); fresh.push(c);
      }
      var inPlace = prev ? c.previousSibling === prev : c === box.firstChild;
      if (!inPlace) box.insertBefore(c, prev ? prev.nextSibling : box.firstChild);
      prev = c;
    });
    turnEls.forEach(function (c, id) { if (!seen.has(id)) { if (pinned === c) pinned = null; turnEls.delete(id); openTurns.delete(id); collapseRemove(c); } });

    if (s.kind && (s.answering || s.answer || s.error)) {
      var o = { kind: s.kind, hero: true, live: true, open: liveOpen, busy: s.answering,
        question: qOf(s.kind, s.question), answer: s.answer, error: s.error, reading: s.reading,
        meta: metaOf(s.provider, s.first_token_ms) };
      if (curCard && curAsked === s.ask_seq && curCard._kind === o.kind) {
        setText(curCard.querySelector(".qt"), o.question);
        setText(curCard.querySelector(".meta"), o.meta);
        var body = curCard.querySelector(".body"), sn = curStreamNode, p = sn && sn.parentNode;

        var whole = o.busy && sn && sn.isConnected && p && p.tagName === "P" &&
          p.parentNode === body && body.childNodes.length === 1 && p.childNodes.length === 1;
        if (whole) { if (sn.data !== (o.answer || "")) sn.data = o.answer || ""; }
        else fillBody(curCard, o);
      } else {
        liveOpen = true; o.open = true;
        curCard = card(o); curAsked = s.ask_seq; fresh.push(curCard); pin = curCard;
        newPrompt();
      }
      if (curCard !== box.lastChild) box.appendChild(curCard);
    } else if (curCard) { if (pinned === curCard) pinned = null; collapseRemove(curCard); curCard = null; curAsked = null; curStreamNode = null; }
    if (fresh.length <= 2) fresh.forEach(animateIn);
    capAnswers();
    if (pin) { pinned = pin; follow(); }
    else if (wasEmpty) box.scrollTop = box.scrollHeight;
    renderPrompter();
  }
  function renderAnswerBody() {
    if (!curCard) { renderAnswers(); return; }
    fillBody(curCard, { busy: s.answering, answer: s.answer, error: s.error, reading: s.reading, meta: metaOf(s.provider, s.first_token_ms) });
    follow();
    renderPrompter();
  }

  function streamDelta(text) {
    if (!curCard) { renderAnswerBody(); return; }
    if (window.__streamFast) {
      streamBlocks(curCard, s.answer || "");
    } else {
      var a = s.answer || "", fences = fenceCount(a), inCode = (fences % 2) === 1;
      var body = curCard.querySelector(".body");
      if (fences !== streamFences) {
        body.replaceChildren(markdown(a)); grabStreamHandles(body, a);
      } else if (inCode && curCodeEl) {
        curCodeText += text; curCodeEl.replaceChildren(highlight(curCodeText));
      } else if (curStreamNode && curStreamNode.isConnected && text.indexOf("\n") < 0) {
        curStreamNode.appendData(text);
      } else {
        body.replaceChildren(markdown(a)); grabStreamHandles(body, a);
      }
    }
    setText(curCard.querySelector(".meta"), metaOf(s.provider, s.first_token_ms));
    follow();
    renderPrompter();
  }

  var overlayShown = false, pAnim = null;
  function clearPanel(ov) { ov.style.opacity = ""; ov.style.transform = ""; ov.style.overflow = ""; ov.style.height = ""; }
  function showPanel(ov) {
    if (pAnim) { try { pAnim.cancel(); } catch (e) {} pAnim = null; }
    ov.style.display = "";
    var mode = am("show");
    if (snapSubs || reduceMotion || !ov.animate || mode === "none") { clearPanel(ov); return; }
    var kf;
    if (mode === "slide") kf = [{ transform: "translateY(-6px)" }, { transform: "none" }];
    else if (mode === "fade") kf = [{ opacity: 0 }, { opacity: 1 }];
    else if (mode === "scale") kf = [{ opacity: 0, transform: "translateY(-5px) scale(.99)" }, { opacity: 1, transform: "none" }];
    else kf = [{ opacity: 0, transform: "translateY(-6px)" }, { opacity: 1, transform: "none" }];
    pAnim = ov.animate(kf, { duration: parseInt(am("dur"), 10) || 120, easing: easeOf(am("ease"), "cubic-bezier(0,0,.2,1)"), fill: "backwards" });
    pAnim.onfinish = pAnim.oncancel = function () { pAnim = null; clearPanel(ov); };
  }
  function hidePanel(ov) {
    if (pAnim) { try { pAnim.cancel(); } catch (e) {} pAnim = null; }
    var mode = am("hide");
    if (snapSubs || reduceMotion || !ov.animate || mode === "instant") {
      ov.style.display = "none"; clearPanel(ov); return;
    }
    var kf, dur = parseInt(am("dur"), 10) || 120;
    if (mode === "height") {
      var h = ov.offsetHeight;
      ov.style.overflow = "hidden";
      kf = [{ height: h + "px" }, { height: "0px" }]; if (!am("dur")) dur = 200;
    } else if (mode === "slide") kf = [{ transform: "none" }, { transform: "translateY(-6px)" }];
    else kf = [{ opacity: 1 }, { opacity: 0 }];
    var fin = false;
    pAnim = ov.animate(kf, { duration: dur, easing: easeOf(am("ease"), "cubic-bezier(0,0,.2,1)") });
    pAnim.onfinish = function () { if (fin) return; fin = true; pAnim = null; ov.style.display = "none"; clearPanel(ov); };
    pAnim.oncancel = function () { pAnim = null; clearPanel(ov); };
  }
  function updateEmpty() {
    var empty = $("subs").childElementCount === 0 && $("answers").childElementCount === 0;
    var ov = document.querySelector(".overlay");
    if (empty) {
      if (!overlayShown) { if (!pAnim) ov.style.display = "none"; return; }
      overlayShown = false;
      hidePanel(ov);
      return;
    }
    if (overlayShown) { ov.style.display = ""; return; }
    overlayShown = true;
    showPanel(ov);
  }
  function applyHotkeys(map) {
    if (!map) return;
    document.querySelectorAll("#toolbar .seg[data-cmd]").forEach(function (seg) {
      var k = seg.querySelector(".lab .k"), key = seg.getAttribute("data-key") || seg.getAttribute("data-cmd");
      if (k && map[key]) k.textContent = map[key];
    });
  }
  function renderShots() {
    var b = document.querySelector(".seg.solve .shots");
    if (!b) return;
    var n = (s && s.staged) || 0;
    b.textContent = n;
    b.hidden = n < 1;
  }
  function stealthProbe(on) {
    var d = document.getElementById("stealth-probe");
    if (!d) { d = document.createElement("div"); d.id = "stealth-probe"; document.body.appendChild(d); }
    d.style.display = on ? "block" : "none";
    scheduleRects();
  }
  var stealthTimer = null;
  function showStealthResult(leaked) {
    var en = lang === "en";
    var text, cls;
    if (leaked === true) { cls = "bad"; text = en ? "The overlay IS visible in screen sharing" : "Оверлей ВИДЕН при демонстрации экрана"; }
    else if (leaked === false && window.__lmaOs === "windows") { cls = "ok"; text = en ? "Windows screen capture: not visible" : "Захват экрана Windows: не видно"; }
    else if (leaked === false && window.__lmaOs === "macos") { cls = "ok"; text = en ? "macOS screen capture: not visible" : "Захват экрана macOS: не видно"; }
    else if (leaked === false) { cls = "ok"; text = en ? "Portal capture: not visible (Meet, Zoom in browser)" : "Портальный захват: не видно (Meet, Zoom в браузере)"; }
    else { cls = "warn"; text = en ? "Could not check" : "Не удалось проверить"; }
    var b = document.getElementById("stealth-result");
    if (!b) { b = document.createElement("div"); b.id = "stealth-result"; document.body.appendChild(b); }
    b.className = cls;
    b.textContent = text;
    b.style.display = "block";
    scheduleRects();
    if (stealthTimer) clearTimeout(stealthTimer);
    stealthTimer = setTimeout(function () { b.style.display = "none"; scheduleRects(); }, 6000);
  }
  function noticeOf(s) {
    return s.capture_note || s.hotkeys_note || s.notice || s.access_note || null;
  }
  function renderNotice(text) {
    var n = $("notice");
    if (!n) return;
    var want = text ? t(text) : "";
    if (want === (n._text || "")) return;
    n._text = want;
    if (!want) {
      if (n.hidden) return;
      if (reduceMotion || !n.animate) { n.hidden = true; capAnswers(); return; }
      var out = n.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(-4px)" }],
        { duration: 180, easing: "cubic-bezier(.4,0,1,1)" });
      out.onfinish = out.oncancel = function () { if (!n._text) { n.hidden = true; capAnswers(); } };
      return;
    }
    n.textContent = want;
    if (!n.hidden) return;
    n.hidden = false;
    capAnswers();
    if (!reduceMotion && n.animate) {
      n.animate([{ opacity: 0, transform: "translateY(-4px)" }, { opacity: 1, transform: "none" }],
        { duration: 220, easing: "cubic-bezier(0,0,.2,1)" });
    }
  }
  function fullRender() {
    if (!s) return;
    document.querySelector(".seg.rec").classList.toggle("paused", !s.recording);
    applyHotkeys(s.hotkeys);
    renderNotice(noticeOf(s));
    renderSubs(); renderAnswers(); renderShots(); updateEmpty(); tick();
  }

  function emptyState(st) {
    return !(st.subtitles || []).length && !(st.turns || []).length && !st.kind && !st.answer && !st.error;
  }
  function animateOut(elm, drop, done) {
    if (reduceMotion || !elm.animate || !elm.childElementCount) { done(); return; }
    var a = elm.animate(
      [{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(-" + drop + "px)" }],
      { duration: 210, easing: "cubic-bezier(.4,0,1,1)" }
    );
    a.onfinish = a.oncancel = function () { done(); elm.style.opacity = ""; elm.style.transform = ""; };
  }

  function clearOut() { var ov = document.querySelector(".overlay"); animateOut(ov, 6, function () { overlayShown = false; ov.style.display = "none"; wiping = true; fullRender(); wiping = false; }); }

  function clearAnswersOut() {
    var el2 = $("answers");
    if (reduceMotion || !el2.animate || !el2.childElementCount) { fullRender(); return; }
    var cur = el2.offsetHeight, ov = el2.style.overflow, done = false;
    el2.style.overflow = "hidden";
    var a = el2.animate(
      [{ height: cur + "px", marginTop: "0px", opacity: 1 },
       { height: "0px", marginTop: "-9px", opacity: 0 }],
      { duration: 270, easing: "cubic-bezier(.42,0,.58,1)", fill: "forwards" }
    );
    function finish() {
      if (done) return;
      done = true;

      el2.style.height = "0px"; el2.style.overflow = ov;
      try { a.cancel(); } catch (e) {}
      wiping = true; fullRender(); wiping = false;
      el2.style.height = "";
    }
    a.onfinish = finish; a.oncancel = finish;
  }

  function apply(u) {
    if (typeof u === "string") u = JSON.parse(u);
    switch (u.type) {
      case "snapshot":
        var hadAns = $("answers").childElementCount;
        var wipeAll = emptyState(u.state) && ($("subs").childElementCount || hadAns);
        var wipeAns = !wipeAll && hadAns && !(u.state.turns || []).length &&
          !u.state.kind && !u.state.answer && !u.state.error && (u.state.subtitles || []).length;
        s = u.state; recBase = s.recorded_ms || 0; recAt = Date.now();
        if (!(s.turns || []).length) openTurns.clear();
        if (s.boot) applyBoot(s.boot);
        if (wipeAll) { clearOut(); return; }
        if (wipeAns) { clearAnswersOut(); return; }
        fullRender();
        return;
      case "subtitle":
        if (!s) return;
        s.subtitles = withSubtitle(s.subtitles || [], u); s.voices = Math.max(s.voices || 0, u.voice || 0);
        renderSubs(); updateEmpty(); renderPrompter();
        return;
      case "answer_start":
        if (!s) return;
        s.answer = ""; s.error = null; s.answering = true; s.provider = u.provider; s.first_token_ms = null;
        s.status = ""; s.reading = false; newPrompt(); renderAnswerBody(); updateEmpty();
        return;
      case "answer_delta": if (s) { s.answer += u.text; streamDelta(u.text); } return;
      case "answer_end": if (s) { s.answering = false; renderAnswerBody(); } return;
      case "status": if (s) { s.status = u.text; } return;
      case "reading": if (s) { s.reading = u.on; renderAnswerBody(); } return;
      case "staged": if (s) { s.staged = u.n; renderShots(); } return;
      case "stealth": showStealthResult(u.leaked); return;
      case "error": if (s) { s.error = u.text; s.answering = false; renderAnswerBody(); } return;
      case "boot": applyBoot(u.boot); return;
    }
  }
  function sendRects() {
    if (!window.ipc) return;
    var els = [];
    if (document.querySelector(".toolbar.focus")) {
      els.push(document.querySelector(".toolbar"));
      var ov = document.querySelector(".overlay");
      if (ov && getComputedStyle(ov).display !== "none") els.push(ov);
    }
    var q = $("qwin");
    if (q && q.classList.contains("show")) els.push(q);
    var parts = [];
    els.forEach(function (e) {
      if (!e) return;
      var r = e.getBoundingClientRect();
      if (r.width > 0 && r.height > 0)
        parts.push([r.left, r.top, r.width, r.height].map(Math.round));
    });
    post({ op: "rects", rects: parts });
    if (window.__lmaShape) {
      var full = [[0, 0, innerWidth, innerHeight]];
      var dpr = window.devicePixelRatio;
      post({
        op: "shape",
        rects: physicalRects(dragging ? full : shapeRects(), dpr),
        click: physicalRects(dragging ? full : parts, dpr)
      });
    }
  }
  function physicalRects(list, dpr) {
    var s = isFinite(dpr) && dpr > 0 ? dpr : 1;
    return list.map(function (r) {
      var x = Math.floor(r[0] * s), y = Math.floor(r[1] * s);
      return [x, y, Math.ceil((r[0] + r[2]) * s) - x, Math.ceil((r[1] + r[3]) * s) - y];
    });
  }
  function shapeRects() {
    var out = [];
    function shown(e) { return e && getComputedStyle(e).display !== "none"; }
    function add(e, pad) {
      if (!shown(e)) return;
      var r = e.getBoundingClientRect();
      if (r.width > 0 && r.height > 0)
        out.push([r.left - pad, r.top - pad, r.width + 2 * pad, r.height + 2 * pad].map(Math.round));
    }
    add($("app"), 26);
    add($("toolbar"), 42);
    add($("qwin"), 62);
    var sp = $("splash");
    if (shown(sp)) add(sp.querySelector(".bcard"), 96);
    if (shown($("stealth-probe"))) out.push([0, 0, innerWidth, innerHeight]);
    add($("stealth-result"), 4);
    return out;
  }
  var rectsPending = false;
  function scheduleRects() {
    if (dragging || rectsPending) return;
    rectsPending = true;
    requestAnimationFrame(function () { rectsPending = false; sendRects(); });
  }
  function focusMode(on) {
    document.querySelector(".toolbar").classList.toggle("focus", on);
    $("app").classList.toggle("focus", on);
    hovX = NaN; hovY = NaN;
    clearHov();
    sendRects();
  }
  var GW_MIN = 600, GW_MAX = 2000, gX = -1, gY = 14, gW = 700, dragging = false;
  function clampGeom() {
    var vw = window.innerWidth, vh = window.innerHeight;
    gW = Math.min((vw - 8) / curZoom, Math.max(GW_MIN, Math.min(gW, GW_MAX)));
    if (gX >= 0) gX = Math.max(0, Math.min(gX, vw - gW * curZoom));
    gY = Math.max(0, Math.min(gY, vh - 40));
  }
  function applyGeom() {
    var a = $("app");
    clampGeom();
    var centered = gX < 0;
    a.style.zoom = curZoom;
    a.style.left = centered ? "50%" : gX / curZoom + "px";
    a.style.top = gY / curZoom + "px";
    a.style.width = gW + "px";
    a.style.transform = centered ? "translateX(-50%)" : "none";
    scheduleRects();
  }
  function geom(o) {
    if (o) {
      if (o.x != null) gX = o.x | 0;
      if (o.y != null) gY = o.y | 0;
      if (o.w != null) gW = o.w | 0;
    }
    applyGeom();
    capAnswers();
  }
  function persistGeom() {
    post({ op: "geom", x: Math.round(gX), y: Math.round(gY), w: Math.round(gW) });
  }
  function nudge(dx, dy, dw) {
    var a = $("app");
    if ((dx || dy) && gX < 0) { a.classList.remove("animating"); anchorX(); applyGeom(); }
    a.classList.add("animating");
    if (dx || dy) { gX = Math.max(0, gX + dx); gY = Math.max(0, gY + dy); }
    if (dw) gW += dw;
    applyGeom();
    capAnswers();
    persistGeomSoon();
  }
  var geomSaveT = null;
  function persistGeomSoon() {
    if (geomSaveT) clearTimeout(geomSaveT);
    geomSaveT = setTimeout(persistGeom, 400);
  }
  function anchorX() {
    if (gX < 0) gX = Math.round($("app").getBoundingClientRect().left);
  }
  function startGeomDrag(e, mode) {
    if (!$("app").classList.contains("focus")) return;
    e.preventDefault();
    var a = $("app");
    a.classList.remove("animating");
    dragging = true;
    if (window.__lmaShape) {
      var all = physicalRects([[0, 0, innerWidth, innerHeight]], window.devicePixelRatio);
      post({ op: "shape", rects: all, click: all });
    }
    var sx = e.clientX, sy = e.clientY, ow = gW, dx = 0, dy = 0, raf = 0;
    if (mode === "move" && gX < 0) { anchorX(); applyGeom(); }
    var baseX = gX, baseY = gY;
    function destX() { return Math.max(0, Math.min(baseX + dx, window.innerWidth - gW * curZoom)); }
    function destY() { return Math.max(0, Math.min(baseY + dy, window.innerHeight - 40)); }
    function frame() {
      raf = 0;
      if (mode === "move") {
        a.style.transform =
          "translate(" + (destX() - baseX) / curZoom + "px," + (destY() - baseY) / curZoom + "px)";
      } else {
        gW = ow + dx / curZoom;
        applyGeom();
      }
    }
    function mv(ev) {
      dx = ev.clientX - sx;
      dy = ev.clientY - sy;
      if (!raf) raf = requestAnimationFrame(frame);
    }
    function up() {
      if (!dragging) return;
      document.removeEventListener("pointermove", mv, true);
      document.removeEventListener("pointerup", up, true);
      document.removeEventListener("pointercancel", up, true);
      document.removeEventListener("lostpointercapture", up, true);
      if (raf) cancelAnimationFrame(raf);
      dragging = false;
      if (mode === "move") { gX = destX(); gY = destY(); }
      applyGeom();
      sendRects();
      persistGeom();
    }
    try { e.target.setPointerCapture(e.pointerId); } catch (err) {}
    document.addEventListener("pointermove", mv, true);
    document.addEventListener("pointerup", up, true);
    document.addEventListener("pointercancel", up, true);
    document.addEventListener("lostpointercapture", up, true);
  }
  function view(o, z) {
    var a = $("app");
    if (o != null) a.style.opacity = o;
    if (z != null && z !== curZoom) { curZoom = z; a.classList.remove("animating"); }
    applyGeom();
    capAnswers();
  }
  var subsBusy = false, subsGen = 0, snapSubs = false, lastSubsAt = 0;
  function settleSubs() {
    subsGen++;
    Array.prototype.slice.call($("subs").children).forEach(function (c) {
      if (c._deleting && c._undelete) c._undelete();
    });
    subsBusy = false;
  }
  function setSubs(n) {
    var was = keep, nn = n | 0, box = $("subs"), now = Date.now();
    var rapid = now - lastSubsAt < 250;
    lastSubsAt = now;
    if (subsBusy || rapid) {
      snapSubs = true; suppressSubAnim = true;
      settleSubs(); keep = nn; renderSubs(); updateEmpty();
      suppressSubAnim = false; snapSubs = false;
      return;
    }
    if (nn < was && !reduceMotion && box.animate && box.childElementCount > Math.max(nn, 0)) {
      keep = nn;
      var leaving = [], over = box.childElementCount - Math.max(nn, 0);
      for (var i = 0; i < over; i++) { var c = box.children[i]; if (c && !c._deleting) leaving.push(c); }
      if (!leaving.length) { renderSubs(); updateEmpty(); return; }
      subsBusy = true;
      var gen = ++subsGen, pending = leaving.length;
      leaving.forEach(function (c) {
        c._deleting = true;
        var id = null;
        subEls.forEach(function (b, k) { if (b === c) id = k; });
        fadeThenCollapse(c, function () {
          if (gen !== subsGen) return;
          if (id != null) subEls.delete(id);
          if (--pending === 0) { subsBusy = false; renderSubs(); updateEmpty(); }
        });
      });
      return;
    }
    if (nn > was && !reduceMotion && box.animate) {
      keep = nn;
      suppressSubAnim = true; renderSubs(); suppressSubAnim = false;
      (renderSubs._fresh || []).forEach(reveal);
      updateEmpty();
      return;
    }
    keep = nn; renderSubs(); updateEmpty();
  }
  setReadMode(readMode);
  window.__lma = { apply: apply, focus: focusMode, view: view, geom: geom, nudge: nudge, subs: setSubs, ask: openQ, lang: setLang, stealth: stealthProbe, read: setReadMode, readNext: nextReadMode, effects: effects };

  var warmup = !!window.__warmup, booting = false, bootCur = 0, bootTarget = 0, bootRaf = null;
  function bootTick() {
    var sp = $("splash"), d = bootTarget - bootCur;
    if (Math.abs(d) < 0.4) { bootCur = bootTarget; bootRaf = null; } else { bootCur += d * 0.09; bootRaf = requestAnimationFrame(bootTick); }
    var p = sp.querySelector(".bpct"), f = sp.querySelector(".btrack>i");
    if (p) p.textContent = Math.round(bootCur) + "%";
    if (f) f.style.width = bootCur.toFixed(2) + "%";
  }
  function setBootPct(t) { bootTarget = Math.max(0, Math.min(100, t)); if (!bootRaf) bootRaf = requestAnimationFrame(bootTick); }
  function applyBoot(boot) {
    if (!warmup) return;
    if (boot) {
      if (!booting) showSplash();
      var st = $("splash").querySelector(".bstatus");
      if (st && boot.stage && st.textContent !== t(boot.stage)) {
        st.style.opacity = 0;
        st.setAttribute("data-i18n", boot.stage);
        setTimeout(function () { st.textContent = t(boot.stage); st.style.opacity = 1; }, 120);
      }
      setBootPct(boot.pct || 0);
    } else {
      bootHandover();
    }
  }
  function showSplash() {
    booting = true;
    var sp = $("splash");
    document.documentElement.classList.add("lma-warmup");
    sp.style.display = "flex";
    sp.style.opacity = "0";
    scheduleRects();
    if (!reduceMotion && sp.animate) {
      var a = sp.animate(
        [{ opacity: 0, transform: "scale(.95) translateY(10px)" }, { opacity: 1, transform: "none" }],
        { duration: 720, easing: "cubic-bezier(.2,.7,.2,1)" });
      a.onfinish = a.oncancel = function () { sp.style.opacity = "1"; sp.style.transform = ""; };
    } else { sp.style.opacity = "1"; }
  }
  function bootHandover() {
    if (!booting) return;
    booting = false;
    var sp = $("splash"), app = $("app");
    document.documentElement.classList.remove("lma-warmup");
    if (!reduceMotion && sp.animate) {
      var a = sp.animate([{ opacity: 1, transform: "none" }, { opacity: 0, transform: "translateY(-8px) scale(.985)" }],
        { duration: 300, easing: "cubic-bezier(.4,0,1,1)" });
      a.onfinish = a.oncancel = function () { sp.style.display = "none"; sp.style.opacity = ""; sp.style.transform = ""; scheduleRects(); };
    } else { sp.style.display = "none"; }
    app.style.display = "";
    if (!reduceMotion && app.animate) {
      var base = gX < 0 ? "translateX(-50%) " : "";
      var b = app.animate([{ opacity: 0, transform: base + "translateY(-6px)" }, { opacity: 1, transform: base + "translateY(0)" }],
        { duration: 300, easing: "cubic-bezier(0,0,.2,1)" });
      b.onfinish = b.oncancel = function () { applyGeom(); };
    }
    updateEmpty();
    scheduleRects();
  }

  function warmGpu(done) {
    if (reduceMotion || !document.body) { if (done) done(); return; }
    var w = document.createElement("div");
    w.style.cssText = "position:fixed;left:0;top:0;width:48px;height:48px;background:#12161e;opacity:.01;pointer-events:none;border-radius:8px;z-index:-1";
    document.body.appendChild(w);
    requestAnimationFrame(function () {
      requestAnimationFrame(function () {
        if (!w.animate) { w.remove(); if (done) done(); return; }
        var a = w.animate([{ opacity: .02, transform: "translateY(4px)" }, { opacity: .03, transform: "none" }], { duration: 120, easing: "cubic-bezier(0,0,.2,1)" });
        a.onfinish = a.oncancel = function () { try { a.cancel(); } catch (e) {} w.remove(); if (done) done(); };
      });
    });
  }

  if (warmup) {
    booting = true;
    document.documentElement.classList.add("lma-warmup");
    warmGpu(function () { if (booting) { showSplash(); setBootPct(bootTarget || 0); } });
    setTimeout(function () { if (booting) bootHandover(); }, 45000);
  }
  updateEmpty();

  try {
    var lastW = 0;
    new ResizeObserver(function () {
      var w = $("subs").clientWidth;
      if (w && w !== lastW) { lastW = w; if (s && subEls.size) classifyBubbles(); }
    }).observe($("subs"));
  } catch (e) {}
  window.addEventListener("resize", capAnswers);
  window.addEventListener("resize", scheduleRects);
  ["transitionend", "transitioncancel"].forEach(function (ev) {
    $("app").addEventListener(ev, function (e) { if (e.target === $("app")) scheduleRects(); });
  });

  if (window.ResizeObserver) { try { new ResizeObserver(function () { scheduleRects(); }).observe($("app")); } catch (e) {} }
  scheduleRects();

  setInterval(tick, 1000);

  (function perfWatch() {
    var samples = [], last = 0, until = 0;
    function step(t) {
      if (!until) { until = t + 1300; last = t; requestAnimationFrame(step); return; }
      if (last) samples.push(t - last);
      last = t;
      if (t < until) { requestAnimationFrame(step); return; }
      samples.sort(function (a, b) { return a - b; });
      if (samples.length >= 8 && samples[samples.length >> 1] > 28) {
        autoLow = true;
        applyEffects();
      }
    }
    requestAnimationFrame(step);
  })();

  post({ op: "ready" });
})();
