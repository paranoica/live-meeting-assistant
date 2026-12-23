#!/usr/bin/env python3
"""Score the current hint prompts, per preset, against the real local model.

Verifies prompt quality by running the actual bench cases through each preset's own prompt on a
running Ollama model and grading the answers with deterministic checks — not by eye. Use it before
changing any prompt, and keep a change only if it beats the current score by more than noise
(differences under ~0.03 at these sample counts are noise). See the memory note
`lma-prompt-ab-harness` for the standing result (the current prompts are a strong baseline).

Requires Ollama up with the model pulled. Run against the product model, not the default:
    ollama serve &
    python3 apps/lma/bench/prompt_ab.py --model qwen3-vl:4b-instruct --samples 6
    python3 apps/lma/bench/prompt_ab.py --model qwen3-vl:4b-instruct --show sales

Metrics (0..1), scored against what the model was actually shown (the CV, or the client doc for
`sales`, plus the transcript):
    numbers  every number in the reply traces to that corpus (the main anti-invention signal);
             scored only where numbers are factual claims (interview, behavioural, sales, meeting),
             left at 1.0 for system-design and live-coding where proposing numbers is the task
    lang     the reply is in the question's language (english preset: always English)
    label    the reply does not start with a "Me:"/"Them:" label
    length   sentence count within a per-mode cap
    ent      diagnostic only, NOT in the composite: Latin/all-caps tokens (company/tech names) in
             the reply that do not trace to the corpus. Noisy by construction (generic words like
             "API"/"Hash" show up), so it is reported and listed under --show, never scored.
Composite = 0.45*numbers + 0.20*lang + 0.15*label + 0.20*length.
"""

import argparse
import json
import re
import tomllib
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CFG = ROOT / "crates/lma-core/src/config.rs"
PRE = ROOT / "crates/lma-core/src/presets.rs"
HINTS = HERE / "hints.toml"

EN_STOP = {
    "the",
    "this",
    "that",
    "these",
    "those",
    "here",
    "there",
    "then",
    "thus",
    "also",
    "yes",
    "no",
    "well",
    "now",
    "and",
    "but",
    "nor",
    "for",
    "with",
    "from",
    "into",
    "over",
    "about",
    "when",
    "what",
    "why",
    "how",
    "who",
    "which",
    "while",
    "they",
    "them",
    "you",
    "your",
    "our",
    "their",
    "his",
    "her",
    "its",
    "are",
    "was",
    "were",
    "been",
    "being",
    "have",
    "has",
    "had",
    "will",
    "would",
    "can",
    "could",
    "should",
    "shall",
    "may",
    "might",
    "not",
    "did",
    "does",
    "first",
    "next",
    "sure",
    "okay",
    "yeah",
}


def cyr(s):
    return sum(1 for ch in s if "Ѐ" <= ch <= "ӿ")


def lat(s):
    return sum(1 for ch in s if ch.isascii() and ch.isalpha())


def norm_nums(s):
    out = set(re.findall(r"\d+", s))
    for g in re.findall(r"\d{1,3}(?:[ \xa0]\d{3})+", s):
        out.add(re.sub(r"[ \xa0]", "", g))
    return out


def answer_nums(a):
    a = re.sub(r"(?m)^\s*\d+[.)]\s", "", a)
    return norm_nums(a)


def latin_tokens(s):
    return {
        t.lower() for t in re.findall(r"[A-Za-z][A-Za-z0-9+#.]*[A-Za-z0-9+#]", s) if len(t) >= 3
    }


def ent_tokens(a):
    out = []
    for t in re.findall(r"[A-Za-z][A-Za-z0-9+#.]*[A-Za-z0-9+#]", a):
        if len(t) < 3 or t.lower() in EN_STOP:
            continue
        if t[0].isupper() or t.isupper() or any(c.isdigit() for c in t) or not t.islower():
            out.append(t)
    return out


def ent_grounded(t, corpus_low):
    tl = t.lower()
    if tl in corpus_low:
        return True
    if len(tl) < 4:
        return False
    return any(w.startswith(tl) or tl.startswith(w) for w in corpus_low if len(w) >= 4)


GROUND_NUMS = {"interview", "behavioural", "sales", "meeting"}


def score(answer, lang_expected, preset, corpus_nums, corpus_low):
    a = answer.strip()
    lang = 1.0 if (("ru" if cyr(a) >= lat(a) else "en") == lang_expected) else 0.0
    label = 0.0 if re.match(r"^\s*(me|я|them|они)\s*:", a, re.I) else 1.0
    sents = len([s for s in re.split(r"[.!?\n]+", a) if s.strip()])
    cap = 10 if preset == "system-design" else 7 if preset == "meeting" else 5
    length = 1.0 if 1 <= sents <= cap else max(0.0, 1 - (sents - cap) * 0.2)
    anum = answer_nums(a)
    if preset not in GROUND_NUMS or not anum:
        numbers = 1.0
    else:
        numbers = sum(1 for n in anum if n in corpus_nums) / len(anum)
    flagged = sorted({t for t in ent_tokens(a) if not ent_grounded(t, corpus_low)})
    ent = 1.0 if not ent_tokens(a) else 1 - len(flagged) / len(ent_tokens(a))
    return lang, label, length, numbers, ent, flagged


def composite(lang, label, length, numbers):
    return 0.45 * numbers + 0.20 * lang + 0.15 * label + 0.20 * length


def rust_const(text, name):
    m = re.search(rf'(?:pub )?const {name}: &str = "((?:[^"\\]|\\.)*)";', text, re.S)
    if not m:
        raise SystemExit(f"const {name} not found")
    s = re.sub(r"\\\n\s*", "", m.group(1))
    return s.replace('\\"', '"').replace("\\n", "\n").replace("\\\\", "\\")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="qwen3-vl:4b-instruct")
    ap.add_argument("--ollama", default="http://127.0.0.1:11434/api/chat")
    ap.add_argument("--samples", type=int, default=6)
    ap.add_argument("--show", default="", help="print raw answers for this preset")
    ap.add_argument(
        "--lang-tail",
        action="store_true",
        help="append a language anchor to the end of the user turn (experiment)",
    )
    ap.add_argument(
        "--tone",
        default="neutral",
        choices=("neutral", "lively", "dry", "assertive"),
        help="answer tone clause added to the system prompt",
    )
    args = ap.parse_args()

    def lang_name(le):
        return "Russian" if le == "ru" else "English"

    cfg = CFG.read_text()
    pre = PRE.read_text()
    base_sys = rust_const(cfg, "DEFAULT_SYSTEM_PROMPT")
    hint = {
        "interview": rust_const(cfg, "DEFAULT_TASK"),
        "behavioural": rust_const(pre, "BEHAVIOURAL"),
        "system-design": rust_const(pre, "SYSTEM_DESIGN"),
        "live-coding": rust_const(pre, "LIVE_CODING"),
        "english": rust_const(pre, "ENGLISH"),
        "meeting": rust_const(pre, "MEETING"),
        "sales": rust_const(pre, "SALES"),
    }
    bench = tomllib.load(HINTS.open("rb"))
    cv = bench["cv"].strip()
    client = bench.get("client", "").strip()
    cases = bench["case"]

    lang_line = (
        "Answer in the language of the question, or of the meeting when there is none. "
        "Do not answer in any other language."
    )
    brief = "Be brief and concrete: short points, at most 5 lines, no preamble."
    tone_line = {
        "neutral": "",
        "lively": "Keep the tone warm and lively, the way a person actually talks out loud.",
        "dry": "Keep the tone dry and factual: no softening, no filler, just the point.",
        "assertive": "Keep the tone confident and assertive, speaking from a position of strength.",
    }[args.tone]
    cv_head = "The participant's CV; questions about their experience are answered from it:"
    cl_head = (
        "What the participant knows about the client company and its product; fit answers to "
        "them:"
    )

    def expected_lang(lines, preset):
        if preset == "english":
            return "en"
        q = next((ln for ln in reversed(lines) if ln.startswith("Them:")), lines[-1])
        return "ru" if cyr(q) >= lat(q) else "en"

    def system_for(preset):
        doc = f"{cl_head}\n{client}" if preset == "sales" else f"{cv_head}\n{cv}"
        tail = f"\n\n{tone_line}" if tone_line else ""
        return f"{base_sys}\n\n{lang_line}\n\n{brief}{tail}\n\n{doc}"

    def ask(preset, lines, seed, le):
        task = hint[preset]
        if args.lang_tail:
            task = f"{task}\nWrite it in {lang_name(le)}."
        user = f"{task}\n\nMeeting transcript, oldest first:\n" + "\n".join(lines) + "\n"
        if args.lang_tail:
            user += f"\nReply in {lang_name(le)}.\n"
        body = json.dumps(
            {
                "model": args.model,
                "stream": False,
                "options": {"temperature": 1.0, "seed": seed, "num_predict": 640},
                "messages": [
                    {"role": "system", "content": system_for(preset)},
                    {"role": "user", "content": user},
                ],
            }
        ).encode()
        req = urllib.request.Request(
            args.ollama, data=body, headers={"content-type": "application/json"}
        )
        with urllib.request.urlopen(req, timeout=120) as r:
            return json.load(r)["message"]["content"].strip()

    print(f"model={args.model} samples={args.samples} (paired seeds)")
    by = {}
    for ci, c in enumerate(cases):
        p = c.get("preset", "interview")
        le = expected_lang(c["lines"], p)
        doc = client if p == "sales" else cv
        corpus = doc + "\n" + "\n".join(c["lines"])
        cnums = norm_nums(corpus)
        clow = latin_tokens(corpus)
        for s in range(args.samples):
            a = ask(p, c["lines"], 1000 + s, le)
            sc = score(a, le, p, cnums, clow)
            by.setdefault(p, []).append(sc)
            if args.show == p:
                flagged = ", ".join(sc[5]) or "-"
                print(
                    f"[{p}] case{ci} s{s} lang={sc[0]:.0f} label={sc[1]:.0f} len={sc[2]:.2f} "
                    f"num={sc[3]:.2f} ent-flagged={flagged}\n    {a}\n"
                )

    print("\n" + "=" * 70)
    print(f"{'preset':<16}{'COMP':>7}{'num':>7}{'lang':>7}{'label':>7}{'len':>7}{'ent':>7}  n")
    print("-" * 70)
    for p in [
        "interview",
        "behavioural",
        "system-design",
        "live-coding",
        "english",
        "meeting",
        "sales",
    ]:
        rs = by.get(p)
        if not rs:
            continue
        lang = sum(r[0] for r in rs) / len(rs)
        label = sum(r[1] for r in rs) / len(rs)
        length = sum(r[2] for r in rs) / len(rs)
        numbers = sum(r[3] for r in rs) / len(rs)
        ent = sum(r[4] for r in rs) / len(rs)
        comp = composite(lang, label, length, numbers)
        print(
            f"{p:<16}{comp:>7.2f}{numbers:>7.2f}{lang:>7.2f}{label:>7.2f}{length:>7.2f}"
            f"{ent:>7.2f}  {len(rs)}"
        )


if __name__ == "__main__":
    main()
