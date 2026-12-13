#!/usr/bin/env bash
# Everything someone needs to diagnose this bot, in one paste.
#
# Prints no message contents and no search upstream: the first is other people's
# conversations, the second is somebody's infrastructure.
#
#   ./deploy/doctor.sh
set -uo pipefail

CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/chaishire"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
SOCKET="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/signal-cli/socket"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

# Not named `head`: that would shadow the command this script uses.
section() { printf '\n== %s ==\n' "$1"; }
have() { command -v "$1" >/dev/null 2>&1; }

section "versions"
git -C "$(dirname "$HERE")" log --oneline -1 2>/dev/null || echo "not a git checkout"
grep -m1 '^version' "$(dirname "$HERE")/Cargo.toml" 2>/dev/null
for c in llama-server signal-cli python3 cargo; do
    have "$c" && echo "$c: $("$c" --version 2>&1 | head -1)" || echo "$c: MISSING"
done

section "units"
systemctl --user --no-pager --plain --lines=0 \
    list-units 'chaishire*' 'llama*' 'signal-cli*' 'search-proxy*' 2>/dev/null |
    grep -E 'service' || echo "no units"

section "config"
if [[ -x "$HOME/.local/bin/chaishire" ]]; then
    # With the same environment the service gets: without it, anything that
    # falls back to env (the vision model) reads as unset and looks broken.
    (set -a; [[ -f "$CONF_DIR/env" ]] && . "$CONF_DIR/env"; set +a
     "$HOME/.local/bin/chaishire" --config "$CONF_DIR/chaishire.toml" --check)
else
    echo "binary not installed"
fi
echo "sections: $(grep -c '^\[' "$CONF_DIR/chaishire.toml" 2>/dev/null) in $(grep -c '' "$CONF_DIR/chaishire.toml" 2>/dev/null) lines"
grep -n '^\[' "$CONF_DIR/chaishire.toml" 2>/dev/null | tr '\n' ' '; echo

section "env"
if [[ -f "$CONF_DIR/env" ]]; then
    # the search upstream is somebody else's address, so only its presence
    sed -e 's|^\(SEARXNG_UPSTREAM=\).*|\1<set>|' -e 's|^\(SEARXNG_UPSTREAM=\)$|\1<empty>|' \
        "$CONF_DIR/env"
else
    echo "no env file"
fi

grep -q '^CHAI_MODEL_ARGS=' "$CONF_DIR/env" 2>/dev/null ||
    echo "CHAI_MODEL_ARGS missing: run setup.sh install, or llama-server starts with no model"

section "backends"
for port in 8080 8090 8088; do
    code="$(curl -s -m 4 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$port/health" 2>/dev/null)"
    [[ "$code" == "000" || -z "$code" ]] && code="no answer"
    ids="$(curl -s -m 4 "http://127.0.0.1:$port/v1/models" 2>/dev/null |
        python3 -c 'import json,sys
try: d = json.load(sys.stdin)
except Exception: raise SystemExit("")
rows = d.get("data") or d.get("models") or []
print(", ".join(str(r.get("id") or r.get("name")) for r in rows[:4]), end="")
print(f" (+{len(rows)-4} more)" if len(rows) > 4 else "", end="")' 2>/dev/null)"
    note=""
    [[ "$port" == 8088 && "$code" == "404" ]] && note="  (expected: the proxy serves /search only)"
    printf '%s: health %s%s%s\n' "$port" "${code:-no answer}" "${ids:+, serving $ids}" "$note"
done
echo "multimodal in llama-vision's last start:"
journalctl --user -u llama-vision --no-pager 2>/dev/null |
    grep -i 'multimodal\|mmproj' | tail -2 || echo "  nothing logged"

section "signal daemon"
echo "socket: $([[ -S "$SOCKET" ]] && echo present || echo MISSING) $SOCKET"
systemctl --user --no-pager --lines=3 status signal-cli.service 2>/dev/null |
    sed -n '/Active:/p;/signal-cli\[/p' | cut -c1-120
if [[ -S "$SOCKET" && -f "$HERE/rpc.py" ]]; then
    timeout 10 python3 "$HERE/rpc.py" "$SOCKET" listGroups 2>&1 | tail -4
fi
# grep -v on this script's own name: a pattern that matches the command line
# running it finds itself, which is confusing in a diagnostic.
ps -eo pid,etime,cmd 2>/dev/null | grep -E 'llama-server|signal-cli' |
    grep -vE 'grep|doctor\.sh' | cut -c1-100 || echo "no processes"

section "storage"
# From the parsed config, not the file: [store] is optional and usually absent,
# in which case the default applies and grepping the toml finds nothing.
log_dir="$("$HOME/.local/bin/chaishire" --config "$CONF_DIR/chaishire.toml" --check 2>/dev/null |
    sed -n 's/.*log  *[A-Za-z]* in \([^ ]*\).*/\1/p' | head -1)"
echo "log dir: ${log_dir:-unknown}"
[[ -d "$log_dir" ]] && echo "  $(ls "$log_dir" | wc -l) day file(s), $(du -sh "$log_dir" 2>/dev/null | cut -f1)"
if [[ -d "$log_dir" ]]; then
    plain=$(find "$log_dir" -name '*.jsonl' 2>/dev/null | wc -l)
    sealed=$(find "$log_dir" -name '*.chai' 2>/dev/null | wc -l)
    echo "  $sealed sealed, $plain in the clear$([[ "$plain" != 0 ]] && echo " (restart to migrate them)")"
    # Not the key's contents, only whether one is there and who can read it.
    key="$log_dir/../db.key"
    [[ -f "$key" ]] && echo "  key file: mode $(stat -c '%a' "$key"), $(stat -c '%U' "$key")"
    grep -q '^LoadCredentialEncrypted=chai-db-key' "$UNIT_DIR/chaishire.service" 2>/dev/null &&
        echo "  key from a systemd credential (sealed to this machine)"
fi
section "database"
"$HOME/.local/bin/chaishire" --config "$CONF_DIR/chaishire.toml" --check 2>/dev/null |
    sed -n 's/^  \(database\|personas\|corpus\) */: /p'
for d in personas corpus; do
    dir="$HOME/.local/state/chaishire/$d"
    [[ -d "$dir" ]] || continue
    echo "$d: $(ls "$dir" | wc -l) file(s), mode $(stat -c '%a' "$dir"), $(du -sh "$dir" 2>/dev/null | cut -f1)"
    # Anything in there without the seal header would be a bug worth seeing.
    bad=0
    for f in "$dir"/*; do
        [[ -f "$f" ]] || continue
        [[ "$(head -c 5 "$f" 2>/dev/null)" == "CHAI1" ]] || bad=$((bad + 1))
    done
    [[ "$bad" != 0 ]] && echo "  $bad file(s) with no seal header"
done
[[ -f "$HOME/.local/state/chaishire/log/forgotten" ]] &&
    echo "forgotten: $(grep -c '' "$HOME/.local/state/chaishire/log/forgotten") sender(s) excluded by request"

section "attachments"
att="$HOME/.local/share/signal-cli/attachments"
echo "attachments: $([[ -d "$att" ]] && echo "$(ls "$att" 2>/dev/null | wc -l) file(s), $(du -sh "$att" 2>/dev/null | cut -f1)" || echo "no directory")"
echo "free: $(df -h "$HOME" | awk 'NR==2{print $4" of "$2}'), mem: $(free -h | awk '/^Mem:/{print $7" available"}')"

section "metrics"
# The listen address comes from the parsed config for the same reason as the log
# directory: [metrics] is optional and absent means off, not missing.
listen="$("$HOME/.local/bin/chaishire" --config "$CONF_DIR/chaishire.toml" --check 2>/dev/null |
    sed -n 's/^  metrics  *//p' | head -1)"
echo "chaishire: ${listen:-unknown}"
if [[ -n "$listen" && "$listen" != "off" ]]; then
    curl -s --max-time 3 "http://$listen/metrics" |
        grep -E '^chai_(llm_tokens_total|llm_tokens_per_second|messages_total|queue|cpu)' ||
        echo "  endpoint not answering"
fi
for port in 8080 8090; do
    n=$(curl -s --max-time 3 "http://127.0.0.1:$port/metrics" | grep -c '^llama' || true)
    echo "llama $port: ${n:-0} series$([[ "${n:-0}" == 0 ]] && echo " (needs --metrics)")"
done

section "recent trouble"
journalctl --user -u chaishire --since '2 hours ago' --no-pager 2>/dev/null |
    grep -iE 'no reply|vision:|search:|llm:|error|could not|refus' | tail -12 ||
    echo "nothing in the last two hours"

section "load"
uptime
