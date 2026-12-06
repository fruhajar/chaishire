#!/usr/bin/env python3
"""Repair a config where [[llm.examples]] blocks sit in the middle of [llm].

TOML accepts that: every key after the last block silently becomes part of that
example table, so `max_tokens` turns into a field of an example and the bot
refuses to start with "unknown field max_tokens, expected user or reply". This
hoists any such key back into [llm] and moves the example blocks to the end,
where nothing can follow them.

    python3 deploy/fix-examples.py [path-to-chaishire.toml]

Writes nothing unless the result parses and still has the keys it started with.
"""

import pathlib
import re
import sys
import tomllib

EXAMPLE_KEYS = ("user", "reply")


def main() -> int:
    p = pathlib.Path(
        sys.argv[1]
        if len(sys.argv) > 1
        else pathlib.Path.home() / ".config/chaishire/chaishire.toml"
    )
    original = p.read_text()
    before = tomllib.loads(original)

    parts = re.split(r"(?m)^(?=\[)", original)
    if not any(x.startswith("[[llm.examples]]") for x in parts):
        print("no [[llm.examples]] blocks, nothing to do")
        return 0

    kept, examples, strays = [], [], []
    for part in parts:
        if not part.startswith("[[llm.examples]]"):
            kept.append(part)
            continue
        body = ["[[llm.examples]]"]
        for line in part.splitlines()[1:]:
            key = re.match(r"\s*([A-Za-z_][A-Za-z0-9_-]*)\s*=", line)
            if key and key.group(1) not in EXAMPLE_KEYS:
                strays.append(line.rstrip())  # a key that was never an example's
            else:
                body.append(line.rstrip())
        examples.append("\n".join(body).rstrip() + "\n")

    # Put the stolen keys back at the end of [llm]'s own body.
    if strays:
        for i, part in enumerate(kept):
            if part.startswith("[llm]"):
                kept[i] = part.rstrip() + "\n" + "\n".join(strays) + "\n"
                break
        else:
            return print("no [llm] section to hoist keys into") or 2

    rebuilt = "".join(k.rstrip() + "\n\n" for k in kept) + "\n".join(examples)
    try:
        after = tomllib.loads(rebuilt)
    except tomllib.TOMLDecodeError as exc:
        return print(f"refusing to write, result does not parse: {exc}") or 2

    # Every [llm] key that existed before must still be there, and an example
    # must have exactly its two fields.
    lost = set(before.get("llm", {})) - set(after.get("llm", {}))
    if lost:
        return print(f"refusing to write, would lose llm keys: {sorted(lost)}") or 2
    for e in after.get("llm", {}).get("examples", []):
        if set(e) - set(EXAMPLE_KEYS):
            return print(f"refusing to write, example still has {sorted(set(e))}") or 2

    p.write_text(rebuilt)
    print(
        f"repaired: {len(after['llm']['examples'])} example(s) moved to the end, "
        f"{len(strays)} key(s) hoisted back into [llm]"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
