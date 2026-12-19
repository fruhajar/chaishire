#!/usr/bin/env python3
"""Build a character card PNG from a JSON card and a portrait, or show one.

    python3 deploy/card.py build CARD.json PORTRAIT.png OUT.card
    python3 deploy/card.py show CARD.card
    python3 deploy/card.py lint CARD.json

The card is a V2 card, base64 JSON in a PNG tEXt chunk with the keyword
"chara", which is what SillyTavern writes and what chaishire reads. A portrait
that already carries a card has that chunk dropped, so an installed card can be
its own portrait when only the text changes.

lint checks the mechanical half of docs/character.md, the traps that came out
of live replies. It cannot tell whether an example has a subject; read those.
"""

import base64
import json
import re
import struct
import sys
import zlib

PNG = b"\x89PNG\r\n\x1a\n"
CARD_KEYS = (b"chara", b"ccv3")
PAID = ("description", "personality", "scenario")


def chunks(raw: bytes):
    if raw[:8] != PNG:
        raise SystemExit("not a PNG")
    at = 8
    while at + 8 <= len(raw):
        ln = struct.unpack(">I", raw[at:at + 4])[0]
        yield raw[at + 4:at + 8], raw[at + 8:at + 8 + ln], raw[at:at + 12 + ln]
        at += 12 + ln


def read_card(path: str) -> dict:
    if path.endswith(".json"):
        return json.load(open(path, encoding="utf-8"))
    for kind, data, _ in chunks(open(path, "rb").read()):
        if kind == b"tEXt":
            key, _, value = data.partition(b"\x00")
            if key in CARD_KEYS:
                return json.loads(base64.b64decode(value))
    raise SystemExit(f"{path}: no card chunk")


def tokens(text: str) -> int:
    # About 3.6 characters per token for English on these tokenizers: an
    # estimate, and /tokenize on the live server is the real number.
    return round(len(text) / 3.6)


def lint(card: dict) -> list[str]:
    d = card.get("data", card)
    out = []
    for field in PAID:
        text = d.get(field, "")
        if re.search(r'["“”]', text):
            out.append(f"{field}: has a quotation; a quotable line in a paid field gets recited")
        if re.search(r"\{\{char\}\}\s+(is|has|was)\b", text):
            out.append(f"{field}: third person; a small model reads it as somebody else")
    if "{{original}}" in d.get("system_prompt", "") and d.get("description", "").strip():
        out.append("system_prompt keeps {{original}} beside a description: the character is described twice")
    for i, block in enumerate(d.get("mes_example", "").split("<START>")[1:], 1):
        if re.search(r"\d", block.replace("{{user}}", "").replace("{{char}}", "")):
            out.append(f"example {i}: has a number in it; is it about something? Examples must not be")
    for e in (d.get("character_book") or {}).get("entries", []):
        for k in e.get("keys", []):
            if len(k.strip()) < 4:
                out.append(f"lore key {k!r}: very short keys match far more often than intended")
        if e.get("constant"):
            out.append(f"lore entry {e.get('comment') or e['keys']!r}: constant, so it is sent every message")
    return out


def show(card: dict) -> None:
    d = card.get("data", card)
    for field in ("name", "description", "personality", "scenario", "system_prompt",
                  "post_history_instructions", "mes_example", "first_mes", "tags"):
        print(f"\n## {field}")
        print(d.get(field, ""))
    entries = (d.get("character_book") or {}).get("entries", [])
    print(f"\n## character_book ({len(entries)} entries)")
    for e in entries:
        print(f"- {e.get('keys')}: {e.get('content')}")
    print("\n## cost, estimated")
    paid = sum(tokens(d.get(f, "")) for f in PAID)
    fixed = paid + tokens(d.get("system_prompt", "")) + tokens(d.get("mes_example", ""))
    print(f"  description, personality, scenario  ~{paid} tok")
    print(f"  fixed, with system prompt and examples ~{fixed} tok, cached after the first message")
    print(f"  post-history, every message         ~{tokens(d.get('post_history_instructions', ''))} tok")
    print(f"  lore, only when a key is mentioned  ~{sum(tokens(e['content']) for e in entries)} tok in all")


def build(card_path: str, portrait: str, out: str) -> None:
    card = read_card(card_path)
    blob = json.dumps(card, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    text = b"chara\x00" + base64.b64encode(blob)
    chunk = struct.pack(">I", len(text)) + b"tEXt" + text
    chunk += struct.pack(">I", zlib.crc32(b"tEXt" + text) & 0xFFFFFFFF)
    raw = open(portrait, "rb").read()
    pieces = [PNG]
    for kind, data, whole in chunks(raw):
        if kind in (b"tEXt", b"iTXt", b"zTXt") and data.partition(b"\x00")[0] in CARD_KEYS:
            continue  # an old card in the portrait must not win over this one
        if kind == b"IEND":
            pieces.append(chunk)
        pieces.append(whole)
    open(out, "wb").write(b"".join(pieces))
    print(f"wrote {out}")


def main() -> int:
    if len(sys.argv) < 3 or sys.argv[1] not in ("build", "show", "lint"):
        print(__doc__.strip())
        return 2
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "build":
        if len(args) != 3:
            print(__doc__.strip())
            return 2
        build(*args)
        card = read_card(args[2])
    else:
        card = read_card(args[0])
    if cmd == "show":
        show(card)
    problems = lint(card)
    for p in problems:
        print(f"lint: {p}")
    if cmd == "lint" and not problems:
        print("lint: nothing mechanical to report")
    return 1 if (cmd == "lint" and problems) else 0


if __name__ == "__main__":
    raise SystemExit(main())
