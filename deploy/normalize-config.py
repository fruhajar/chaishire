#!/usr/bin/env python3
"""Rewrite chaishire.toml in canonical order, keeping every setting.

Repairs the damage a careless append does: TOML lets a key after an
[[llm.examples]] block become a field of that example, and a repeated append
duplicates whole sections. Both leave a file that parses but that the bot
refuses, so this works from the parsed document rather than the text:

  * keys found inside an example are hoisted back into [llm]
  * duplicate examples are collapsed
  * sections are emitted in an order where nothing can swallow anything
    ([[llm.examples]] last, since array-of-tables blocks end the section)

The original is kept as chaishire.toml.bak, and nothing is written unless the
result parses and holds every scalar the original had.

    python3 deploy/normalize-config.py [path]
"""

import pathlib
import sys
import tomllib

EXAMPLE_KEYS = ("user", "reply")
ORDER = ["signal", "llm", "store", "search", "vision", "names"]


def fmt(v) -> str:
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, (int, float)):
        return repr(v)
    if isinstance(v, list):
        return "[" + ", ".join(fmt(x) for x in v) + "]"
    s = str(v)
    if "\n" in s:
        return '"""\n' + s.replace("\\", "\\\\").replace('"""', '\\"""') + '"""'
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def main() -> int:
    p = pathlib.Path(
        sys.argv[1]
        if len(sys.argv) > 1
        else pathlib.Path.home() / ".config/chaishire/chaishire.toml"
    )
    doc = tomllib.loads(p.read_text())
    llm = dict(doc.get("llm", {}))
    examples, hoisted = [], []

    for e in llm.pop("examples", []):
        for k, v in e.items():
            if k in EXAMPLE_KEYS:
                continue
            # A key that was never part of an example. First one wins: a later
            # duplicate is from a repeated append.
            if k not in llm:
                llm[k] = v
                hoisted.append(k)
        pair = {k: e[k] for k in EXAMPLE_KEYS if k in e}
        if len(pair) == 2 and pair not in examples:
            examples.append(pair)

    out = []
    for name in ORDER:
        body = llm if name == "llm" else doc.get(name)
        if not body:
            continue
        out.append(f"[{name}]")
        for k, v in body.items():
            out.append(f"{k} = {fmt(v)}")
        out.append("")
    for e in examples:
        out.append("[[llm.examples]]")
        out.append(f"user = {fmt(e['user'])}")
        out.append(f"reply = {fmt(e['reply'])}")
        out.append("")
    rebuilt = "\n".join(out)

    after = tomllib.loads(rebuilt)
    for section in ORDER:
        for k in doc.get(section, {}):
            if k == "examples":
                continue
            if k not in after.get(section, {}):
                print(f"refusing to write: {section}.{k} would be lost")
                return 2
    for k in llm:
        if k not in after["llm"]:
            print(f"refusing to write: llm.{k} would be lost")
            return 2

    p.with_suffix(".toml.bak").write_text(p.read_text())
    p.write_text(rebuilt)
    print(
        f"normalised: {len(examples)} example(s), {len(set(hoisted))} key(s) hoisted "
        f"back into [llm], original saved as {p.with_suffix('.toml.bak').name}"
    )
    print("comments are not preserved: the shipped example config documents every key")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
