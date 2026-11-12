#!/usr/bin/env python3
"""Score the current hint prompts, per preset, against the real local model.

Verifies prompt quality by running the actual bench cases through each preset's own prompt on a
running Ollama model and grading the answers with deterministic checks — not by eye. Use it before
changing any prompt, and keep a change only if it beats the current score by more than noise
(differences under ~0.03 at these sample counts are noise). See the memory note
`lma-prompt-ab-harness` for the standing result (the current prompts are a strong baseline).

Requires Ollama up with the model pulled:
    ollama serve &            # if not already running
    ollama pull gemma3:4b
    python3 apps/lma/bench/prompt_ab.py --samples 6
    python3 apps/lma/bench/prompt_ab.py --show system-design   # print raw answers for one preset

Metrics (0..1): lang = reply is in the question's language (english preset: always English);
label = reply does not start with a "Me:"/"Them:" label; length = sentence count within a per-mode
cap. Composite = 0.45*lang + 0.30*label + 0.25*length.
"""
import argparse
import json
import re
import tomllib
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]  # apps/lma/bench -> repo root
CFG = ROOT / "crates/lma-core/src/config.rs"
PRE = ROOT / "crates/lma-core/src/presets.rs"
HINTS = HERE / "hints.toml"


def rust_const(text, name):
    m = re.search(r'(?:pub )?const %s: &str = "((?:[^"\\]|\\.)*)";' % name, text, re.S)
    if not m:
        raise SystemExit(f"const {name} not found")
    s = re.sub(r"\\\n\s*", "", m.group(1))
    return s.replace('\\"', '"').replace("\\n", "\n").replace("\\\\", "\\")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--model", default="gemma3:4b")
    ap.add_argument("--ollama", default="http://127.0.0.1:11434/api/chat")
    ap.add_argument("--samples", type=int, default=6)
    ap.add_argument("--show", default="", help="print raw answers for this preset")
    args = ap.parse_args()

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

    lang_line = "Answer in the language of the question, or of the meeting when there is none."
    brief = "Be brief and concrete: short points, at most 5 lines, no preamble."
    cv_head = "The participant's CV; questions about their experience are answered from it:"
    cl_head = ("What the participant knows about the client company and its product; fit answers to "
               "them:")

    def cyr(s):
        return sum(1 for ch in s if "Ѐ" <= ch <= "ӿ")

    def lat(s):
        return sum(1 for ch in s if ch.isascii() and ch.isalpha())

    def expected_lang(lines, preset):
        if preset == "english":
            return "en"
        q = next((ln for ln in reversed(lines) if ln.startswith("Them:")), lines[-1])
        return "ru" if cyr(q) >= lat(q) else "en"

    def system_for(preset):
        doc = f"{cl_head}\n{client}" if preset == "sales" else f"{cv_head}\n{cv}"
        return f"{base_sys}\n\n{lang_line}\n\n{brief}\n\n{doc}"

    def ask(preset, lines, seed):
        user = f"{hint[preset]}\n\nMeeting transcript, oldest first:\n" + "\n".join(lines) + "\n"
        body = json.dumps({
            "model": args.model, "stream": False,
            "options": {"temperature": 1.0, "seed": seed, "num_predict": 640},
            "messages": [{"role": "system", "content": system_for(preset)},
                         {"role": "user", "content": user}],
        }).encode()
        req = urllib.request.Request(args.ollama, data=body,
                                     headers={"content-type": "application/json"})
        with urllib.request.urlopen(req, timeout=120) as r:
            return json.load(r)["message"]["content"].strip()

    def score(answer, lang_expected, preset):
        a = answer.strip()
        lang = 1.0 if (("ru" if cyr(a) >= lat(a) else "en") == lang_expected) else 0.0
        label = 0.0 if re.match(r"^\s*(me|я|them|они)\s*:", a, re.I) else 1.0
        sents = len([s for s in re.split(r"[.!?\n]+", a) if s.strip()])
        cap = 7 if preset in ("meeting", "system-design") else 5
        length = 1.0 if 1 <= sents <= cap else max(0.0, 1 - (sents - cap) * 0.2)
        return lang, label, length

    print(f"model={args.model} samples={args.samples} (paired seeds)")
    by = {}
    for ci, c in enumerate(cases):
        p = c.get("preset", "interview")
        le = expected_lang(c["lines"], p)
        for s in range(args.samples):
            a = ask(p, c["lines"], 1000 + s)
            sc = score(a, le, p)
            by.setdefault(p, []).append(sc)
            if args.show == p:
                print(f"[{p}] case{ci} s{s} lang={sc[0]:.0f} label={sc[1]:.0f} len={sc[2]:.2f}"
                      f"\n    {a}\n")

    print("\n" + "=" * 60)
    print(f"{'preset':<16}{'COMP':>7}{'lang':>7}{'label':>7}{'len':>7}  n")
    print("-" * 60)
    for p in ["interview", "behavioural", "system-design", "live-coding", "english", "meeting",
              "sales"]:
        rs = by.get(p)
        if not rs:
            continue
        lang = sum(r[0] for r in rs) / len(rs)
        label = sum(r[1] for r in rs) / len(rs)
        length = sum(r[2] for r in rs) / len(rs)
        comp = 0.45 * lang + 0.30 * label + 0.25 * length
        print(f"{p:<16}{comp:>7.2f}{lang:>7.2f}{label:>7.2f}{length:>7.2f}  {len(rs)}")


if __name__ == "__main__":
    main()
