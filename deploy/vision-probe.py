#!/usr/bin/env python3
"""Ask the vision backend what colour a generated square is.

The image is built here rather than pasted, because a base64 data URL on a
command line gets wrapped and corrupted, which looks exactly like a broken
backend.

    python3 deploy/vision-probe.py [--url http://127.0.0.1:8090]

"red" means the whole image path works: encoding, transport, projector, model.
A wrong colour means the picture did not reach the model.
"""

import argparse
import base64
import pathlib
import json
import struct
import urllib.error
import urllib.request
import zlib


def png(width: int, height: int, rgb: tuple[int, int, int]) -> bytes:
    def chunk(tag: bytes, data: bytes) -> bytes:
        body = tag + data
        return (
            struct.pack(">I", len(data))
            + body
            + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)
        )

    raw = b"".join(b"\x00" + bytes(rgb) * width for _ in range(height))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--url", default="http://127.0.0.1:8090")
    ap.add_argument("--size", type=int, default=96)
    ap.add_argument(
        "--image",
        help="post this file instead of a generated square: a real photo, to see "
        "what it costs and whether it fits the context",
    )
    ap.add_argument("--ask", default="What colour is this image? One word.")
    ap.add_argument("--model", default="", help="default: whatever the server serves")
    ap.add_argument("--timeout", type=float, default=600.0)
    args = ap.parse_args()

    if args.image:
        path = pathlib.Path(args.image)
        image = path.read_bytes()
        mime = {
            ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".png": "image/png",
            ".webp": "image/webp", ".gif": "image/gif",
        }.get(path.suffix.lower(), "image/jpeg")
        ask = args.ask if args.ask != ap.get_default("ask") else "What is in this picture?"
    else:
        image = png(args.size, args.size, (220, 30, 30))
        mime, ask = "image/png", args.ask
    # A multimodal llama-server refuses a made-up model name, so ask it.
    model = args.model
    if not model:
        try:
            with urllib.request.urlopen(
                args.url.rstrip("/") + "/v1/models", timeout=10
            ) as resp:
                served = json.load(resp)
            model = (
                (served.get("data") or [{}])[0].get("id")
                or (served.get("models") or [{}])[0].get("name")
                or "local"
            )
        except OSError as exc:
            print(f"could not list models at {args.url}: {exc}")
            return 1
    print(f"model: {model}")

    body = json.dumps(
        {
            "model": model,
            "max_tokens": 60,
            "temperature": 0,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        {"type": "text", "text": ask},
                        {
                            "type": "image_url",
                            "image_url": {
                                "url": f"data:{mime};base64,"
                                + base64.b64encode(image).decode()
                            },
                        },
                    ],
                }
            ],
        }
    ).encode()


    what = args.image if args.image else f"a {args.size}x{args.size} red square"
    print(f"posting {what} ({len(image)} bytes, {mime}) to {args.url}")
    req = urllib.request.Request(
        args.url.rstrip("/") + "/v1/chat/completions",
        data=body,
        headers={"content-type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=args.timeout) as resp:
            payload = json.load(resp)
    except urllib.error.HTTPError as exc:
        print(f"HTTP {exc.code}: {exc.read().decode(errors='replace')[:400]}")
        return 1
    except OSError as exc:
        print(f"could not reach {args.url}: {exc}")
        return 1

    if "choices" not in payload:
        # The usual cause is a server with no projector: it rejects the image
        # part rather than answering.
        print("no choices in the reply, which is the error itself:")
        print(json.dumps(payload, indent=2)[:600])
        return 1

    answer = (payload["choices"][0]["message"].get("content") or "").strip()
    timings = payload.get("timings") or {}
    print(f"answer: {answer!r}")
    if timings:
        print(
            f"prompt {timings.get('prompt_n', '?')} tokens at "
            f"{timings.get('prompt_per_second', 0):.1f} tok/s, "
            f"{timings.get('predicted_n', '?')} generated"
        )
    if args.image:
        print("the backend answered; judge the description yourself")
        return 0
    ok = "red" in answer.lower()
    print("PASS: the image reached the model" if ok else "FAIL: that is not the colour")
    return 0 if ok else 2


if __name__ == "__main__":
    raise SystemExit(main())
