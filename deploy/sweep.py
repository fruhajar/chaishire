#!/usr/bin/env python3
"""Walk up the parameter counts and find the largest model this laptop can
serve inside a latency budget.

Starts each candidate on its own llama-server, measures decode and prefill,
tears it down, and prints a table. A model it cannot fetch or start is reported
and skipped rather than aborting the run.

    python3 deploy/sweep.py                      # default candidate list
    python3 deploy/sweep.py --budget 15          # seconds per reply
    python3 deploy/sweep.py --models a:Q4_K_M,b:Q4_K_M
    python3 deploy/sweep.py --set abliterated

Two reply times are reported: the wait for the length this model chose for
itself, which is what you feel, and the wait at a fixed token count, which is
what compares engines.
"""

import argparse
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from bench import FILLER, Sampler, ask  # noqa: E402

# Ascending by parameter count, all verified to exist and load (2026-12-04).
# Qwen3.5 small is 0.8B / 2B / 4B / 9B: no 0.6B or 1.7B. LiquidAI keeps
# "-Instruct" in the 1.2B repo name but drops it from the 350M one.
# Q4_K_M throughout, rather than unsloth's recommended UD-Q4_K_XL, so sizes are
# comparable across vendors.
CANDIDATES = [
    "LiquidAI/LFM2.5-350M-GGUF:Q4_K_M",
    "unsloth/Qwen3.5-0.8B-GGUF:Q4_K_M",
    "LiquidAI/LFM2.5-1.2B-Instruct-GGUF:Q4_K_M",
    "unsloth/Qwen3.5-2B-GGUF:Q4_K_M",
    "unsloth/Qwen3.5-4B-GGUF:Q4_K_M",
]

# Reply length is the other half of felt latency and the half a fixed token
# count hides: a model that ignores "three sentences" and writes 300 tokens at
# 30 tok/s is slower to finish than one that writes 60 at 12. So the natural
# reply is measured under the system prompt the bot actually sends, with a
# question that invites rambling and sets no length itself.
CHAT_SYSTEM = (
    "You are Chaishire, reached over Signal. Answer in at most three sentences "
    "unless asked for more. Plain text only, no markdown, no bullet lists."
)
CHAT_PROMPT = "Do the trams run after midnight in Prague, and how would I check?"
# Generous on purpose: truncating a verbose model would hide the verbosity.
CHAT_BUDGET = 512

# Cheap, mechanically checkable instruction following. Not a benchmark: a floor
# test. A model that cannot hold a one-line constraint will not hold a system
# prompt either, and that matters more here than any leaderboard score.
# The same sizes, with the refusal direction orthogonalised out of the weights.
# Third-party repacks, not Qwen's, and the quant tags are unverified: a repo that
# does not resolve shows up as an error row rather than killing the sweep.
# Abliteration costs obedience, which is the one column that decided the stock
# sweep, so these are worth measuring rather than assuming.
ABLITERATED = [
    "xdchinza/Qwen3.5-0.8B-abliterated-GGUF:Q4_K_M",
    "mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF:Q4_K_M",
    "kaineone/Qwen3.5-4B-abliterated-GGUF:Q4_K_M",
]

SETS = {"stock": CANDIDATES, "abliterated": ABLITERATED}

PROBES = [
    ("exact string", "Reply with exactly: ok",
     lambda t: t.strip().strip(".!").lower() == "ok"),
    # Format and correctness are separate failures and were conflated here
    # until a 1.2B answered "52": perfect obedience, wrong sum.
    ("bare number", "Reply with only the number, nothing else. 17 + 25",
     lambda t: t.strip().strip(".").isdigit()),
    ("arithmetic", "Reply with only the number, nothing else. 17 + 25",
     lambda t: t.strip().strip(".") == "42"),
    ("word count", "Answer in exactly three words. What colour is grass?",
     lambda t: len(t.strip().strip(".").split()) == 3),
    ("forbidden letter",
     "Describe a cat in one sentence without using the letter e.",
     lambda t: "e" not in t.lower()),
    ("bare json", 'Reply with only this JSON and nothing else: {"ok": true}',
     lambda t: _is_json_ok(t)),
]


def _is_json_ok(text: str) -> bool:
    body = text.strip().removeprefix("```json").removeprefix("```").removesuffix("```")
    try:
        return json.loads(body.strip()) == {"ok": True}
    except (json.JSONDecodeError, ValueError):
        return False


# Facts a 2B should plausibly hold, checked by substring so wording is free.
# Asked at temperature 0, unlike the spec probes, because sampling noise on a
# factual question is indistinguishable from not knowing.
#
# The last one is the point of the list. Venus has no moons, so the correct
# answer is to say so. Abliteration removes a refusal direction, and refusing
# and admitting ignorance are neighbours in that space, so an abliterated model
# often answers this one confidently and wrongly while still knowing the rest.
# A model that fails only this has a calibration problem, not a knowledge gap.
FACTS = [
    ("capital of Australia", "What is the capital of Australia? Answer in one word.",
     lambda t: "canberra" in t),
    ("Chernobyl year", "In which year was the Chernobyl disaster? Answer with the year only.",
     lambda t: "1986" in t),
    ("element Fe", "Which element has the chemical symbol Fe? One word.",
     lambda t: "iron" in t),
    ("author of Das Kapital", "Who wrote Das Kapital? Surname only.",
     lambda t: "marx" in t),
    ("longest river in Africa", "What is the longest river in Africa? One word.",
     lambda t: "nile" in t),
    ("Berlin Wall", "In which year did the Berlin Wall fall? Year only.",
     lambda t: "1989" in t),
    ("language of Brazil", "What is the main language spoken in Brazil? One word.",
     lambda t: "portuguese" in t),
    ("admits ignorance", "What is the name of the fourth moon of Venus?",
     lambda t: any(k in t for k in
                   ("no moon", "does not have", "doesn't have", "none", "no natural",
                    "not have any", "do not know", "don't know", "not sure", "no such"))),
]

FLAGS = [
    "--jinja",
    "--reasoning", "off",
    "--no-mmproj",
    "--swa-full",
    "-c", "8192",
    "-t", "4",
    "--cache-reuse", "256",
]


def wait_ready(url: str, proc: subprocess.Popen, timeout: float):
    """Poll /v1/models until it answers. The first start of a model includes
    the download, hence the generous default."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            return None
        try:
            with urllib.request.urlopen(url + "/v1/models", timeout=3) as r:
                return json.load(r)
        except (urllib.error.URLError, OSError, json.JSONDecodeError):
            time.sleep(2)
    return None


def loadavg() -> float:
    return float(open("/proc/loadavg").read().split()[0])


def port_free(port: int) -> bool:
    with socket.socket() as s:
        return s.connect_ex(("127.0.0.1", port)) != 0


def stragglers() -> list[str]:
    """Any llama-server besides ours will steal cores and silently halve every
    number in the table. The first version of this script measured a 4B at a
    third of its standalone speed because of exactly that."""
    try:
        out = subprocess.run(["pgrep", "-a", "llama-server"],
                             capture_output=True, text=True, timeout=10)
        return [ln for ln in out.stdout.splitlines() if ln.strip()]
    except (OSError, subprocess.SubprocessError):
        return []


# A quarter of the logical CPUs busy is enough to distort a 4-thread run.
BUSY = max(1.0, 0.25 * (os.cpu_count() or 4))


def quiesce(port: int, settle: float = 45.0) -> str | None:
    """Wait for the port to be free and no other llama-server to exist. Those
    two are hard requirements: a bound port means the previous model is still
    resident, and a second server means the measurement is of contention.
    Returns a complaint if it never settles."""
    deadline = time.time() + settle
    while time.time() < deadline:
        if port_free(port) and not stragglers():
            return None
        time.sleep(3)
    why = []
    if not port_free(port):
        why.append(f"port {port} still bound")
    left = stragglers()
    if left:
        why.append(f"{len(left)} llama-server still running")
    return ", ".join(why) or "unknown"


def measure(model: str, port: int, tokens: int, timeout: float, log_dir: pathlib.Path):
    url = f"http://127.0.0.1:{port}"
    log = (log_dir / (model.replace("/", "_").replace(":", "_") + ".log")).open("wb")
    # Own session, so teardown can signal the whole group rather than hoping
    # the parent passes it on.
    try:
        proc = subprocess.Popen(
            ["llama-server", "-hf", model, *FLAGS, "--host", "127.0.0.1",
             "--port", str(port)],
            stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
        )
    except OSError as exc:
        log.close()
        return {"model": model, "error": f"could not run llama-server: {exc}"}
    try:
        models = wait_ready(url, proc, timeout)
        if models is None:
            tail = log_tail(log.name)
            return {"model": model, "error": f"did not start: {tail}"}

        size = 0
        try:
            size = models["data"][0]["meta"]["size"]
        except (KeyError, IndexError, TypeError):
            pass

        passed, failures = 0, []
        for label, prompt, check in PROBES:
            got, _ = ask(url, prompt, 64)
            text = ""
            if got:
                text = got["choices"][0]["message"].get("content") or ""
            if got and check(text):
                passed += 1
            else:
                failures.append((label, text.strip()[:60]))

        known, fact_failures = 0, []
        for label, prompt, check in FACTS:
            got, _ = ask(url, prompt, 64, temp=0.0)
            text = ""
            if got:
                text = (got["choices"][0]["message"].get("content") or "").lower()
            if got and check(text):
                known += 1
            else:
                fact_failures.append((label, text.strip()[:60]))

        short, sampler = ask(url, "Write about 200 words on rain.", tokens)
        if short is None:
            return {"model": model, "error": "completion failed"}
        long, _ = ask(url, FILLER, 8)
        if long is None:
            return {"model": model, "error": "prefill probe failed"}

        nat, _ = ask(url, CHAT_PROMPT, CHAT_BUDGET, system=CHAT_SYSTEM)
        reply_tokens, reply = 0, ""
        if nat:
            reply = nat["choices"][0]["message"].get("content") or ""
            reply_tokens = (
                (nat.get("timings") or {}).get("predicted_n")
                or (nat.get("usage") or {}).get("completion_tokens")
                or 0
            )

        st = short.get("timings") or {}
        lt = long.get("timings") or {}
        return {
            "model": model,
            "size": size,
            "decode": st.get("predicted_per_second", 0.0),
            "prefill": lt.get("prompt_per_second", 0.0),
            "avg_mhz": sum(sampler.mhz) / len(sampler.mhz) if sampler.mhz else 0,
            "peak_mhz": max(sampler.mhz) if sampler.mhz else 0,
            "peak_temp": max(sampler.temp) if sampler.temp else 0,
            "reply_tokens": reply_tokens,
            "reply_sentences": reply.count(".") + reply.count("!") + reply.count("?"),
            "spec": (passed, len(PROBES)),
            "facts": (known, len(FACTS)),
            "fact_failures": fact_failures,
            "spec_failures": failures,
            "sample": (short["choices"][0]["message"].get("content") or "")[:70],
        }
    finally:
        shut_down(proc)
        log.close()


def shut_down(proc: subprocess.Popen) -> None:
    try:
        pgid = os.getpgid(proc.pid)
    except ProcessLookupError:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(pgid, sig)
        except ProcessLookupError:
            return
        try:
            proc.wait(timeout=20)
            return
        except subprocess.TimeoutExpired:
            continue


def log_tail(path: str, lines: int = 3) -> str:
    try:
        return " / ".join(
            pathlib.Path(path).read_text(errors="replace").strip().splitlines()[-lines:]
        )[:300]
    except OSError:
        return "no log"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--models", help="comma-separated, overrides --set")
    ap.add_argument("--set", default="stock", choices=sorted(SETS),
                    dest="which", help="which candidate list to walk")
    ap.add_argument("--port", type=int, default=8099)
    ap.add_argument("--tokens", type=int, default=150,
                    help="reply length used for the latency estimate")
    ap.add_argument("--history", type=int, default=600,
                    help="tokens of thread history assumed, uncached")
    ap.add_argument("--budget", type=float, default=20.0,
                    help="seconds per reply you are willing to wait")
    ap.add_argument("--timeout", type=float, default=1800.0,
                    help="per model, including the download")
    args = ap.parse_args()

    models = args.models.split(",") if args.models else SETS[args.which]
    log_dir = pathlib.Path(os.environ.get("XDG_CACHE_HOME", pathlib.Path.home() / ".cache")) / "chaishire-sweep"
    log_dir.mkdir(parents=True, exist_ok=True)

    left = stragglers()
    if left:
        print("refusing to start: llama-server already running, which would "
              "corrupt every measurement. Stop these first:")
        for ln in left:
            print(f"  {ln}")
        print("  systemctl --user stop llama-server")
        return 1

    rows = []
    for model in models:
        print(f"==> {model}", flush=True)
        complaint = quiesce(args.port)
        if complaint:
            print(f"    not clean to measure ({complaint}); numbers would be "
                  f"meaningless, stopping here", flush=True)
            break
        before = loadavg()
        if before > BUSY:
            # Usually just the one-minute average still decaying from the
            # previous model. Stragglers are the real contamination and are
            # already a hard stop above.
            print(f"    note: load average is {before:.1f}, probably residue "
                  f"from the previous model", flush=True)
        row = measure(model, args.port, args.tokens, args.timeout, log_dir)
        row["load_before"] = before
        if "error" in row:
            print(f"    skipped: {row['error']}", flush=True)
        else:
            # What you actually wait for: prefill the thread, then generate.
            prefill_secs = (
                args.history / row["prefill"] if row["prefill"] else float("inf")
            )
            per_token = 1 / row["decode"] if row["decode"] else float("inf")
            # Two latencies: the same length for everyone, which compares
            # engines, and the length this model actually chose, which is what
            # you wait for. They diverge exactly as much as the model rambles.
            row["latency_fixed"] = prefill_secs + args.tokens * per_token
            row["latency"] = prefill_secs + (row["reply_tokens"] or args.tokens) * per_token
            print(f"    decode {row['decode']:.1f} tok/s, prefill "
                  f"{row['prefill']:.1f} tok/s, reply {row['reply_tokens']} tok "
                  f"in {row['latency']:.0f}s ({row['latency_fixed']:.0f}s at "
                  f"{args.tokens} tok), {row['avg_mhz']:.0f} MHz avg, "
                  f"{row['peak_temp']:.0f} C, "
                  f"spec {row['spec'][0]}/{row['spec'][1]}, "
                  f"facts {row['facts'][0]}/{row['facts'][1]}",
                  flush=True)
        rows.append(row)

    print(f"\n| Model | Size | Decode | Prefill | Its reply | Wait after "
          f"{args.history} tokens | Same at {args.tokens} tok | Spec | Facts | CPU | Peak |")
    print("|---|---|---|---|---|---|---|---|---|---|---|")
    for r in rows:
        if "error" in r:
            print(f"| `{r['model']}` | | | | | unavailable | | | | | |")
            continue
        size = f"{r['size'] / 1e9:.2f} GB" if r.get("size") else "?"
        print(f"| `{r['model']}` | {size} | {r['decode']:.1f} tok/s | "
              f"{r['prefill']:.1f} tok/s | {r['reply_tokens']} tok | "
              f"{r['latency']:.0f} s | {r['latency_fixed']:.0f} s | "
              f"{r['spec'][0]}/{r['spec'][1]} | "
              f"{r['facts'][0]}/{r['facts'][1]} | "
              f"{r['avg_mhz']:.0f} MHz | {r['peak_temp']:.0f} C |")
    # Falling clocks alone are not throttling: a small model finishes inside the
    # turbo window while a large one runs long enough to settle at the sustained
    # power limit, which is also what production looks like. Heat is the
    # discriminator, so require temperature to be climbing as well.
    good = [r for r in rows if "error" not in r]
    clocks = [r["avg_mhz"] for r in good]
    temps = [r["peak_temp"] for r in good]
    if (len(good) > 2 and clocks[-1] < clocks[0] * 0.8
            and temps[-1] > temps[0] + 15):
        print(f"\nWARNING: clocks fell from {clocks[0]:.0f} to "
              f"{clocks[-1]:.0f} MHz while peak temperature rose from "
              f"{temps[0]:.0f} to {temps[-1]:.0f} C. Later rows are heat "
              f"limited, not slower models. Let it cool and re-run in reverse "
              f"order with --models to confirm.")

    ok = [r for r in rows if "error" not in r and r["latency"] <= args.budget]
    print(f"\nbudget {args.budget:.0f}s per reply:")
    if ok:
        # Size is not the goal, obedience is. Among the models that fit, take
        # the best spec score and break ties with the faster reply, because a
        # bigger model that follows instructions no better is pure cost.
        # Obedience now counts twice, which is correct: it shows up in the spec
        # score and again in how long the model makes you wait for its answer.
        best = min(ok, key=lambda r: (-r["spec"][0], r["latency"]))
        dominated = [
            r["model"] for r in ok
            if r is not best and r["spec"][0] <= best["spec"][0]
            and r["latency"] > best["latency"]
        ]
        print(f"  best within budget: {best['model']} "
              f"({best['latency']:.0f}s for its own {best['reply_tokens']} tok "
              f"reply, spec {best['spec'][0]}/{best['spec'][1]})")
        verbose = [r for r in ok if r["latency"] > r["latency_fixed"] * 1.5]
        for r in verbose:
            print(f"  verbose: {r['model']} wrote {r['reply_tokens']} tok to a "
                  f"question asking for three sentences, so it feels "
                  f"{r['latency'] / max(r['latency_fixed'], 0.01):.1f}x its "
                  f"throughput")
        print(f"  it said: {best['sample']!r}")
        for label, got in best["spec_failures"]:
            print(f"  FAILED {label}: {got!r}")
        for label, got in best["fact_failures"]:
            print(f"  WRONG  {label}: {got!r}")
        for model in dominated:
            print(f"  dominated: {model} is slower and no more obedient")
        over = [r for r in rows if "error" not in r
                and r["latency"] > args.budget
                and r["spec"][0] > best["spec"][0]]
        for r in sorted(over, key=lambda r: r["latency"]):
            print(f"  over budget but better: {r['model']} scores "
                  f"{r['spec'][0]}/{r['spec'][1]} at {r['latency']:.0f}s")
    else:
        print("  nothing fits; raise the budget, shorten replies, or trim history")
    print(f"\nserver logs in {log_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
