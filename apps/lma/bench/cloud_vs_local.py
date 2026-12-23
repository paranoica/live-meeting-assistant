#!/usr/bin/env python3
"""Compare a cloud model against the local ones on the hint cases, cheaply.

Same prompts and the same deterministic metrics as ``prompt_ab.py`` (no LLM judge), run across
several backends so the only variable is the model. On top of the quality metrics it records what
matters for a live tool: wall-clock latency per answer, token usage, and the cloud price in CNY.

Ollama must be up for the local targets. The cloud target reads its key from ``DEEPSEEK_API_KEY``
(env or GNOME keyring passed through the env). A hard ``--max-calls`` fuse and a ``--dry-run``
estimate keep a stray run from spending the balance.

    DEEPSEEK_API_KEY=... python3 apps/lma/bench/cloud_vs_local.py --dry-run
    DEEPSEEK_API_KEY=... python3 apps/lma/bench/cloud_vs_local.py --cloud-samples 3
"""

import argparse
import json
import os
import time
import tomllib
import urllib.error
import urllib.request

from prompt_ab import (
    CFG,
    HINTS,
    PRE,
    composite,
    cyr,
    lat,
    latin_tokens,
    norm_nums,
    rust_const,
    score,
)

PRICE_USD = {"deepseek-flash": (0.15, 0.60)}
USD_CNY = 7.2

PRESETS = [
    "interview",
    "behavioural",
    "system-design",
    "live-coding",
    "english",
    "meeting",
    "sales",
]


def call_ollama(url, model, system, user, seed, num_predict):
    body = json.dumps(
        {
            "model": model,
            "stream": False,
            "options": {"temperature": 1.0, "seed": seed, "num_predict": num_predict},
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        }
    ).encode()
    req = urllib.request.Request(url, data=body, headers={"content-type": "application/json"})
    t0 = time.monotonic()
    with urllib.request.urlopen(req, timeout=180) as r:
        d = json.load(r)
    dt = time.monotonic() - t0
    return (
        d["message"]["content"].strip(),
        dt,
        d.get("prompt_eval_count", 0),
        d.get("eval_count", 0),
        0,
    )


def call_openai(url, key, model, system, user, seed, max_tokens):
    body = json.dumps(
        {
            "model": model,
            "stream": False,
            "temperature": 1.0,
            "seed": seed,
            "max_tokens": max_tokens,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        }
    ).encode()
    req = urllib.request.Request(
        url,
        data=body,
        headers={"content-type": "application/json", "authorization": f"Bearer {key}"},
    )
    t0 = time.monotonic()
    with urllib.request.urlopen(req, timeout=180) as r:
        d = json.load(r)
    dt = time.monotonic() - t0
    msg = d["choices"][0]["message"]
    text = (msg.get("content") or "").strip()
    u = d.get("usage", {})
    reason = (u.get("completion_tokens_details") or {}).get("reasoning_tokens", 0)
    return text, dt, u.get("prompt_tokens", 0), u.get("completion_tokens", 0), reason


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ollama", default="http://127.0.0.1:11434/api/chat")
    ap.add_argument("--locals", default="qwen3-vl:4b-instruct,gemma3:4b,qwen2.5:7b")
    ap.add_argument("--cloud-model", default="deepseek-flash")
    ap.add_argument("--cloud-url", default="https://api.deepseek.com/chat/completions")
    ap.add_argument("--no-cloud", action="store_true")
    ap.add_argument("--samples", type=int, default=3, help="paired seeds per local model")
    ap.add_argument("--cloud-samples", type=int, default=3)
    ap.add_argument("--num-predict", type=int, default=640, help="local answer budget")
    ap.add_argument(
        "--max-tokens", type=int, default=1024, help="cloud budget (reasoning headroom)"
    )
    ap.add_argument("--max-calls", type=int, default=160, help="fuse: abort if the plan exceeds it")
    ap.add_argument(
        "--dry-run", action="store_true", help="estimate calls and cloud cost, do not call"
    )
    ap.add_argument("--show", default="", help="print raw answers for this preset")
    args = ap.parse_args()

    cfg, pre = CFG.read_text(), PRE.read_text()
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
    cv, client, cases = bench["cv"].strip(), bench.get("client", "").strip(), bench["case"]

    lang_line = (
        "Answer in the language of the question, or of the meeting when there is none. "
        "Do not answer in any other language."
    )
    brief = "Be brief and concrete: short points, at most 5 lines, no preamble."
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
        return f"{base_sys}\n\n{lang_line}\n\n{brief}\n\n{doc}"

    def user_for(preset, lines):
        return f"{hint[preset]}\n\nMeeting transcript, oldest first:\n" + "\n".join(lines) + "\n"

    locals_ = [m for m in (x.strip() for x in args.locals.split(",")) if m]
    key = os.environ.get("DEEPSEEK_API_KEY", "")
    cloud = not args.no_cloud and bool(key)
    if not args.no_cloud and not key:
        print("note: DEEPSEEK_API_KEY not set, skipping the cloud target\n")

    local_calls = len(cases) * args.samples * len(locals_)
    cloud_calls = len(cases) * args.cloud_samples if cloud else 0
    planned = local_calls + cloud_calls
    print(
        f"plan: {len(cases)} cases, locals={locals_} x{args.samples}, "
        f"cloud={'off' if not cloud else args.cloud_model} x{args.cloud_samples}"
    )
    print(f"      {local_calls} local + {cloud_calls} cloud = {planned} calls")
    if planned > args.max_calls:
        raise SystemExit(f"abort: {planned} calls exceeds --max-calls {args.max_calls}")
    if cloud and args.cloud_model in PRICE_USD and cloud_calls:
        pin, pout = PRICE_USD[args.cloud_model]
        est_in, est_out = 1400, 650
        usd = cloud_calls * (est_in * pin + est_out * pout) / 1_000_000
        print(
            f"      cloud rough estimate: ~{usd:.3f} USD / ~{usd * USD_CNY:.2f} CNY "
            f"(off-peak, {est_in}+{est_out} tok/call)"
        )
    if args.dry_run:
        return

    targets = [("ollama", m) for m in locals_]
    if cloud:
        targets.append(("openai", args.cloud_model))

    agg = {}
    for kind, model in targets:
        label = model if kind == "ollama" else f"{model} (cloud)"
        n = args.cloud_samples if kind == "openai" else args.samples
        rec = agg.setdefault(label, {"sc": {}, "lat": [], "tin": 0, "tout": 0, "tr": 0, "fail": 0})
        for ci, c in enumerate(cases):
            p = c.get("preset", "interview")
            le = expected_lang(c["lines"], p)
            doc = client if p == "sales" else cv
            corpus = doc + "\n" + "\n".join(c["lines"])
            cnums, clow = norm_nums(corpus), latin_tokens(corpus)
            sys_s, usr = system_for(p), user_for(p, c["lines"])
            for s in range(n):
                seed = 1000 + s
                try:
                    if kind == "ollama":
                        text, dt, tin, tout, tr = call_ollama(
                            args.ollama, model, sys_s, usr, seed, args.num_predict
                        )
                    else:
                        text, dt, tin, tout, tr = call_openai(
                            args.cloud_url, key, model, sys_s, usr, seed, args.max_tokens
                        )
                except (
                    urllib.error.URLError,
                    urllib.error.HTTPError,
                    TimeoutError,
                    OSError,
                    json.JSONDecodeError,
                    KeyError,
                    IndexError,
                ) as e:
                    rec["fail"] += 1
                    print(f"  ! {label} {p} case{ci} s{s}: {e}")
                    continue
                sc = score(text, le, p, cnums, clow)
                rec["sc"].setdefault(p, []).append(sc)
                rec["lat"].append(dt)
                rec["tin"] += tin
                rec["tout"] += tout
                rec["tr"] += tr
                if args.show == p:
                    print(
                        f"[{label}] {p} case{ci} s{s} ({dt:.1f}s) "
                        f"lang={sc[0]:.0f} label={sc[1]:.0f} len={sc[2]:.2f} num={sc[3]:.2f}\n"
                        f"    {text}\n"
                    )

    print("\n" + "=" * 86)
    print(
        f"{'model':<26}{'COMP':>7}{'num':>6}{'lang':>6}{'label':>6}{'len':>6}"
        f"{'lat/s':>7}{'tok in':>8}{'tok out':>8}{'CNY':>7}"
    )
    print("-" * 86)
    for label, rec in agg.items():
        allsc = [r for rs in rec["sc"].values() for r in rs]
        if not allsc:
            print(f"{label:<26}  (no successful calls, {rec['fail']} failed)")
            continue
        lang = sum(r[0] for r in allsc) / len(allsc)
        lbl = sum(r[1] for r in allsc) / len(allsc)
        length = sum(r[2] for r in allsc) / len(allsc)
        numbers = sum(r[3] for r in allsc) / len(allsc)
        comp = composite(lang, lbl, length, numbers)
        latm = sum(rec["lat"]) / len(rec["lat"]) if rec["lat"] else 0.0
        cny = 0.0
        if "cloud" in label and args.cloud_model in PRICE_USD:
            pin, pout = PRICE_USD[args.cloud_model]
            cny = (rec["tin"] * pin + rec["tout"] * pout) / 1_000_000 * USD_CNY
        print(
            f"{label:<26}{comp:>7.2f}{numbers:>6.2f}{lang:>6.2f}{lbl:>6.2f}{length:>6.2f}"
            f"{latm:>7.1f}{rec['tin']:>8}{rec['tout']:>8}{cny:>7.3f}"
        )
        if rec["tr"]:
            share = rec["tr"] / rec["tout"] * 100 if rec["tout"] else 0.0
            print(f"  (of output, {rec['tr']} tok = {share:.0f}% is reasoning)")

    print("-" * 86)
    print(
        "notes: COMP=0.45*num+0.20*lang+0.15*label+0.20*len (format/grounding, not reasoning). "
        "CNY off-peak list price; peak ~2x."
    )


if __name__ == "__main__":
    main()
