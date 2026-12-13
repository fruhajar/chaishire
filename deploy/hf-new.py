#!/usr/bin/env python3
"""Decensored GGUF repos published in the last N days, whoever published them.

    python3 deploy/hf-new.py [DAYS]

Searching by abliterator (huihui-ai, heretic-org, the mradermacher mirrors)
misses anything a fourth party decensored, which is how an entire model family
stayed off the candidate list for a month. The tag index does not care who.
"""

import datetime
import json
import sys
import urllib.request

TAGS = ("heretic", "abliterated", "uncensored")


def main() -> int:
    days = int(sys.argv[1]) if len(sys.argv) > 1 else 14
    cut = (
        datetime.datetime.now(datetime.timezone.utc)
        - datetime.timedelta(days=days)
    ).isoformat()
    found: dict[str, str] = {}
    for tag in TAGS:
        url = (
            "https://huggingface.co/api/models?filter=%s&filter=gguf"
            "&sort=createdAt&direction=-1&limit=200" % tag
        )
        try:
            with urllib.request.urlopen(url, timeout=30) as resp:
                rows = json.load(resp)
        except OSError as exc:
            print(f"could not read the {tag} listing: {exc}")
            continue
        for m in rows:
            if m.get("createdAt", "") >= cut:
                found.setdefault(m["id"], m["createdAt"][:10])
    for repo, when in sorted(found.items(), key=lambda kv: (kv[1], kv[0]), reverse=True):
        print(when, repo)
    print(f"\n{len(found)} repo(s) in the last {days} days.")
    print("Sizes are not in this listing: deploy/model-try.sh --files REPO has them.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
