#!/usr/bin/env python3
"""Plain HTTP on loopback in front of an HTTPS SearXNG instance, because
chaishire speaks no TLS by design: TLS belongs in a tunnel or a proxy, not in a
hand-rolled client.

    python3 deploy/search-proxy.py --listen 127.0.0.1:8088 --upstream https://searx.example

Then set search.url = "http://127.0.0.1:8088" in chaishire.toml.

Only /search is forwarded, so this cannot be used as a general proxy even if
something else reaches the port. Bind it to loopback regardless.
"""

import argparse
import os
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# A neutral client name. Some instances refuse unknown agents, and some refuse
# anything that is not a browser; neither is something to work around quietly.
AGENT = "chaishire-search/1"


class Proxy(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    upstream = ""
    timeout = 20.0

    def log_message(self, fmt, *args):
        # Path without the query string: the query is the user's search terms.
        path = self.path.split("?", 1)[0]
        status = args[1] if len(args) > 1 else "?"
        print(f"[search-proxy] {self.command} {path} -> {status}", flush=True)

    def reply(self, status: int, body: bytes, ctype: str = "application/json"):
        self.send_response(status)
        self.send_header("content-type", ctype)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path, _, query = self.path.partition("?")
        if path.rstrip("/") != "/search":
            return self.reply(404, b'{"error":"only /search is forwarded"}')
        url = f"{self.upstream.rstrip('/')}/search?{query}"
        req = urllib.request.Request(
            url, headers={"user-agent": AGENT, "accept": "application/json"}
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                self.reply(resp.status, resp.read())
        except urllib.error.HTTPError as exc:
            # Pass the status through: chaishire turns 403 into the advice about
            # search.formats, which is the usual cause.
            self.reply(exc.code, exc.read() or f'{{"error":"HTTP {exc.code}"}}'.encode())
        except OSError as exc:
            self.reply(502, f'{{"error":"upstream unreachable: {exc}"}}'.encode())


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--listen", default=os.environ.get("SEARCH_PROXY_LISTEN", "127.0.0.1:8088")
    )
    ap.add_argument(
        "--upstream",
        default=os.environ.get("SEARXNG_UPSTREAM", ""),
        help="https://searx.example, or SEARXNG_UPSTREAM",
    )
    ap.add_argument("--timeout", type=float, default=20.0)
    args = ap.parse_args()
    if not args.upstream:
        # Exit 0, not a failure: a unit enabled before the upstream is known
        # should sit idle rather than restart forever.
        print("[search-proxy] no SEARXNG_UPSTREAM set, nothing to proxy", flush=True)
        return 0
    if not args.upstream.startswith(("http://", "https://")):
        print("upstream must start with http:// or https://")
        return 2
    Proxy.upstream = args.upstream
    Proxy.timeout = args.timeout
    host, _, port = args.listen.rpartition(":")
    scrubbed = urllib.parse.urlsplit(args.upstream).netloc
    print(f"[search-proxy] {args.listen} -> {scrubbed} (/search only)", flush=True)
    ThreadingHTTPServer((host, int(port)), Proxy).serve_forever()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
