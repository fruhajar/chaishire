#!/usr/bin/env python3
"""Ask the running signal-cli daemon for the group list, or format one from
stdin when no daemon is up.

The daemon owns the account lock, so the CLI cannot be used while it runs; it
does expose the same calls over its unix socket as newline-delimited JSON-RPC.
"""

import json
import socket
import sys


def rows_from(result):
    rows = result if isinstance(result, list) else result.get("groups", [])
    for g in rows:
        # A pending member is in the list but receives nothing, which looks
        # exactly like a bot that ignores you.
        state = []
        if g.get("isBlocked") or g.get("blocked"):
            state.append("BLOCKED")
        if g.get("isPendingMember") or g.get("pendingMember"):
            state.append("PENDING-INVITE")
        if g.get("isMember") is False:
            state.append("NOT-A-MEMBER")
        yield g.get("id", "?"), g.get("name") or "(no name)", " ".join(state)


def ask(path: str, method: str, params=None):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(20)
        sock.connect(path)
        req = {"jsonrpc": "2.0", "method": method, "id": 1}
        if params:
            req["params"] = params
        sock.sendall((json.dumps(req) + "\n").encode())
        buf = b""
        while True:
            chunk = sock.recv(65536)
            if not chunk:
                raise SystemExit(f"{path}: daemon closed the socket")
            buf += chunk
            # Notifications share the stream, so read lines until ours comes back.
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                if not line.strip():
                    continue
                msg = json.loads(line)
                if msg.get("id") != 1:
                    continue
                if "error" in msg:
                    raise SystemExit(f"{method}: {msg['error']}")
                return msg.get("result", [])


def watch(path: str) -> int:
    """Print every line the daemon pushes. Stop chaishire first, so there is no
    question of which client a notification went to."""
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.connect(path)
        print(f"watching {path}, send a message now (ctrl-c to stop)", file=sys.stderr)
        buf = b""
        while True:
            chunk = sock.recv(65536)
            if not chunk:
                print("daemon closed the socket", file=sys.stderr)
                return 1
            buf += chunk
            while b"\n" in buf:
                line, buf = buf.split(b"\n", 1)
                if line.strip():
                    print(line.decode(errors="replace"), flush=True)


def main() -> int:
    if sys.argv[2:3] == ["--watch"]:
        return watch(sys.argv[1])
    method = "listGroups"
    if sys.argv[1:2] == ["--stdin"]:
        result = json.load(sys.stdin)
    else:
        if len(sys.argv) < 3:
            print(
                "usage: rpc.py SOCKET METHOD [JSON-PARAMS] | rpc.py SOCKET --watch "
                "| rpc.py --stdin",
                file=sys.stderr,
            )
            return 2
        method = sys.argv[2]
        params = json.loads(sys.argv[3]) if len(sys.argv) > 3 else None
        result = ask(sys.argv[1], method, params)

    # Only the group list gets formatted; anything else is printed as it came,
    # because this is a debugging shim and not a signal-cli client.
    if method != "listGroups":
        print(json.dumps(result, indent=2, ensure_ascii=False))
        return 0

    n = 0
    for gid, name, state in rows_from(result):
        print(gid, name, state, sep="\t")
        n += 1
    print(f"{n} group(s); copy the ids you want into allow_groups", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
