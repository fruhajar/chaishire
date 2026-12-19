#!/usr/bin/env python3
"""Measure what the laptop actually does: decode and prefill rate, with CPU
clocks sampled *during* the request rather than before or after it.

    python3 deploy/bench.py [--url http://127.0.0.1:8080] [--tokens 300]
"""

import argparse
import glob
import json
import threading
import urllib.error
import urllib.request

PROMPT = "Write about 200 words on rain."

# Prefill rate is what decides how a long conversation feels, and it cannot be
# measured from a 20-token prompt: the fixed per-request cost dominates. This
# filler is roughly 1.3 tokens per word, so ~900 tokens, about what chaishire
# sends once a thread has some history.
FILLER = (
    "The following is background material that needs no reply. "
    + "A grey afternoon, a wet pavement, a bus that does not come. " * 90
    + "Reply with exactly: ok"
)


def avg_mhz() -> float:
    vals = [
        float(line.split(":")[1])
        for line in open("/proc/cpuinfo")
        if line.startswith("cpu MHz")
    ]
    return sum(vals) / len(vals) if vals else 0.0


def pkg_temp() -> float:
    # First thermal zone, which on most laptops is the CPU package sensor.
    for path in sorted(glob.glob("/sys/class/thermal/thermal_zone*/temp")):
        try:
            return int(open(path).read()) / 1000.0
        except (OSError, ValueError):
            continue
    return 0.0


class Sampler(threading.Thread):
    def __init__(self, interval: float = 0.5) -> None:
        super().__init__(daemon=True)
        self.interval = interval
        self.stop = threading.Event()
        self.mhz: list[float] = []
        self.temp: list[float] = []

    def run(self) -> None:
        while not self.stop.wait(self.interval):
            self.mhz.append(avg_mhz())
            self.temp.append(pkg_temp())


def ask(
    url: str,
    prompt: str,
    max_tokens: int,
    system: str | None = None,
    temp: float | None = None,
):
    """One completion, with clocks sampled while it is in flight."""
    messages = [{"role": "user", "content": prompt}]
    if system:
        messages.insert(0, {"role": "system", "content": system})
    payload = {
        "model": "local",
        "messages": messages,
        "max_tokens": max_tokens,
        "stream": False,
    }
    if temp is not None:
        payload["temperature"] = temp
    body = json.dumps(payload).encode()
    req = urllib.request.Request(
        url.rstrip("/") + "/v1/chat/completions",
        data=body,
        headers={"content-type": "application/json"},
    )
    sampler = Sampler()
    sampler.start()
    try:
        with urllib.request.urlopen(req, timeout=900) as resp:
            return json.load(resp), sampler
    except urllib.error.HTTPError as exc:
        print(f"HTTP {exc.code}: {exc.read().decode(errors='replace')[:400]}")
        return None, sampler
    except OSError as exc:
        print(f"could not reach {url}: {exc}")
        return None, sampler
    finally:
        sampler.stop.set()
        sampler.join(timeout=2)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", default="http://127.0.0.1:8080")
    ap.add_argument("--tokens", type=int, default=300)
    ap.add_argument("--prompt", default=PROMPT)
    ap.add_argument("--skip-prefill", action="store_true")
    ap.add_argument("--no-warmup", action="store_true")
    # Decode reads the resident weights once per token, so the effective
    # bandwidth below is only meaningful against the file actually loaded.
    ap.add_argument("--weights-gb", type=float, default=2.73,
                    help="GB of weights resident, for the bandwidth estimate")
    args = ap.parse_args()

    # One throwaway request first. The first completion after a load pays for
    # graph allocation and whatever pages the weights still owe, and on a 19 GB
    # model that cost lands entirely on the measurement.
    if not args.no_warmup:
        ask(args.url, "Say ok.", 4)

    payload, sampler = ask(args.url, args.prompt, args.tokens)
    if payload is None:
        return 1

    t = payload.get("timings") or {}
    if not t:
        print("no timings in the response: this build does not report them, "
              "so there is nothing to measure")
        return 1
    mhz, temp = sampler.mhz, sampler.temp
    weights_gb = args.weights_gb
    decode = t.get("predicted_per_second", 0.0)
    print(f"model       {payload.get('model', '?')}")
    print(f"decode      {decode:.1f} tok/s ({t.get('predicted_n', 0)} tokens)")
    if mhz:
        print(f"cpu         avg {sum(mhz) / len(mhz):.0f} MHz, "
              f"peak {max(mhz):.0f} MHz over {len(mhz)} samples")
    if temp:
        print(f"temp        {max(temp):.0f} C peak")
    if decode:
        # Decode is bandwidth-bound: every token reads the whole model.
        print(f"bandwidth   ~{decode * weights_gb:.0f} GB/s effective "
              f"(dual-channel DDR4-3200 should reach 35-40)")
    choice = (payload.get("choices") or [{}])[0]
    reply = (choice.get("message") or {}).get("content") or ""
    print(f"reply       {len(reply)} chars, starts: {reply[:60]!r}")

    if args.skip_prefill:
        return 0
    print("\nprefill, with a ~900 token prompt (the short one above cannot "
          "measure it):")
    long_payload, _ = ask(args.url, FILLER, 8)
    if long_payload is None:
        # Nearly always the context: the filler is ~900 tokens and a server
        # started with -c 512 refuses it rather than truncating.
        print("prefill    not measured; if that was a 400, the server's "
              "context is smaller than the 900-token prompt")
        return 1
    lt = long_payload.get("timings") or {}
    n = lt.get("prompt_n", 0)
    rate = lt.get("prompt_per_second", 0.0)
    print(f"prefill     {rate:.1f} tok/s over {n} tokens")
    if rate:
        print(f"            so a {n}-token context costs {n / rate:.0f}s "
              f"before the first word, unless the cache is reused")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
