#!/usr/bin/env python3
"""Enough of Open WebUI's API for signal-bot-crawly to run against a bare
llama-server, so the two bots can be compared on one model and one machine.

Serves exactly two routes and refuses the rest with a legible error:

    GET  /api/models            -> llama-server /v1/models
    POST /api/chat/completions  -> llama-server /v1/chat/completions

Search, images, files and skills are Open WebUI's own and are not emulated: a
request for one answers 501 with a reason crawly will print. Bearer tokens are
accepted and ignored.

    python3 deploy/crawly-shim.py --listen 127.0.0.1:8081 --llama http://127.0.0.1:8080
"""

import argparse
import json
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DEFAULT_LLAMA = "http://127.0.0.1:8080"

# Added by crawly for zero-data-retention backends. llama.cpp has no provider
# to deny, and an unknown field is a needless risk on a hand-rolled parser.
STRIP = ("provider", "data_collection")


def forward(base: str, path: str, body: bytes | None, timeout: float):
    req = urllib.request.Request(
        base.rstrip("/") + path,
        data=body,
        headers={"content-type": "application/json"},
        method="POST" if body is not None else "GET",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read()
    except OSError as exc:
        return 502, json.dumps({"error": f"llama-server unreachable: {exc}"}).encode()


class Shim(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    llama = DEFAULT_LLAMA

    def log_message(self, fmt, *args):
        # Method, path and status only. Never the body: these carry conversations.
        status = args[1] if len(args) > 1 else "?"
        print(f"[shim] {self.command} {self.path} -> {status}", flush=True)

    def reply(self, status: int, payload: bytes):
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.path.rstrip("/") == "/api/models":
            status, body = forward(self.llama, "/v1/models", None, 15)
            return self.reply(status, body)
        self.unsupported()

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length) if length else b"{}"
        if self.path.rstrip("/") != "/api/chat/completions":
            return self.unsupported()
        try:
            payload = json.loads(raw)
        except ValueError as exc:
            return self.reply(400, json.dumps({"error": f"bad json: {exc}"}).encode())
        for key in STRIP:
            payload.pop(key, None)
        status, body = forward(
            self.llama, "/v1/chat/completions", json.dumps(payload).encode(), 900
        )
        self.reply(status, body)

    def unsupported(self):
        self.reply(
            501,
            json.dumps(
                {
                    "error": f"{self.path} is Open WebUI's own API and this shim only "
                    "proxies chat completions and model listing. Search, images, "
                    "files and skills need a real Open WebUI."
                }
            ).encode(),
        )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--listen", default="127.0.0.1:8081")
    ap.add_argument("--llama", default=DEFAULT_LLAMA)
    args = ap.parse_args()
    Shim.llama = args.llama
    host, _, port = args.listen.rpartition(":")
    print(f"[shim] {args.listen} -> {args.llama} (chat completions and models only)", flush=True)
    ThreadingHTTPServer((host, int(port)), Shim).serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
