#!/usr/bin/env bash
# Fetch candidate models and prove each one loads, one at a time, outside
# systemd.
#
# Why this exists: the service runs llama-server with Restart=always, so a model
# that downloads 20 GB and then exits because the build does not know its
# architecture looks exactly like a model that is still downloading, forever. In
# the foreground, with the port polled and the process watched, the difference
# takes one line to see.
#
# Everything lands in llama.cpp's own cache, so a model that passes here starts
# instantly under `setup.sh model` afterwards.
#
#   ./deploy/model-try.sh --list               # the candidates, and what is cached
#   ./deploy/model-try.sh --probe              # which repos exist, no download
#   ./deploy/model-try.sh --files REPO         # the GGUF file names and sizes in a repo
#   ./deploy/model-try.sh --add /path/to.gguf  # a file you fetched yourself
#   ./deploy/model-try.sh                      # fetch and load-test, smallest first
#   ./deploy/model-try.sh --only 4b            # just the ones whose name matches
#   ./deploy/model-try.sh --add someone/Their-GGUF:Q4_K_M
#   ./deploy/model-try.sh --bench              # also measure tok/s on what loads
#
# Overnight, without the laptop suspending halfway through, and surviving a
# closed terminal:
#
#   systemd-inhibit --what=idle:sleep --why='fetching models' \
#       ./deploy/model-try.sh --bench 2>&1 | tee ~/model-try.log
#
# It writes target/model-try/summary.txt as it goes, so the morning only needs
# that one file. The bot does not answer while it runs: the backend it talks to
# is the thing being swapped.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PORT=18080
TIMEOUT=3600          # a 20 GB pull on a home line is an hour, not a minute
CTX=512               # the load test does not need a real context
BENCH=0
KEEP_RUNNING=0
ONLY=""
EXTRA=()

# name|repo:quant|approx GB|kind|note
# Kind matters: a vision model has to load its projector, so --no-mmproj would
# hide the only interesting failure.
CANDIDATES=(
    "qwen3.5-2b-q4|mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF:Q4_K_M|1.5|text|the one that has been working"
    "qwen3.5-2b-q8|mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF:Q8_0|2.2|text|same weights, less quantisation damage"
    "qwen3.5-4b-q4|mradermacher/Huihui-Qwen3.5-4B-abliterated-GGUF:Q4_K_M|2.7|text|twice the parameters, same architecture"
    "qwen3.5-4b-q8|mradermacher/Huihui-Qwen3.5-4B-abliterated-GGUF:Q8_0|4.3|text|the one to beat, probably"
    "qwen3.5-35b-a3b|mradermacher/Huihui-Qwen3.5-35B-A3B-abliterated-GGUF:Q4_K_M|20|text|3B active, a generation this build runs"
    "qwen3.6-35b-a3b|mradermacher/Huihui-Qwen3.6-35B-A3B-abliterated-GGUF:Q4_K_M|20|text|newer, and the one that got stuck"
    "qwen3vl-4b-uncensored|mradermacher/Qwen3-VL-4B-Instruct-Uncensored-abliterated-GGUF:Q4_K_M|2.8|vision|abliterated projector and all"
)

usage() {
    sed -n '2,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit "${1:-0}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --list)         LIST=1; shift ;;
        --probe)        PROBE=1; shift ;;
        --only)         ONLY="${2:-}"; shift 2 ;;
        --add)          EXTRA+=("custom|${2:-}|?|text|from the command line"); shift 2 ;;
        --files)        FILES="${2:-}"; shift 2 ;;
        --bench)        BENCH=1; shift ;;
        --keep-running) KEEP_RUNNING=1; shift ;;
        --port)         PORT="${2:-}"; shift 2 ;;
        --timeout)      TIMEOUT="${2:-}"; shift 2 ;;
        -h|--help)      usage ;;
        *)              echo "unknown argument: $1" >&2; usage 2 ;;
    esac
done

CANDIDATES+=("${EXTRA[@]+"${EXTRA[@]}"}")

wanted() {
    [[ -z "$ONLY" ]] && return 0
    [[ "$1" == *"$ONLY"* ]]
}

# Smallest first: a quick answer on the 4B is worth more than a 20 GB download
# finishing first, and if the disk runs out the cheap ones are already done.
mapfile -t CANDIDATES < <(printf '%s\n' "${CANDIDATES[@]}" | sort -t'|' -k3 -g)

# llama.cpp mangles repo names into its cache file names differently between
# builds, so this looks for the distinctive part rather than guessing the whole.
cached_mark() {
    local repo="${1%%:*}" quant="${1##*:}" slug dir
    slug="${repo##*/}"
    for dir in "${CACHES[@]}"; do
        [[ -d "$dir" ]] || continue
        if find "$dir" -iname "*${slug}*${quant}*" -print -quit 2>/dev/null | grep -q .; then
            echo "cached"
            return
        fi
    done
    echo "-"
}

if [[ -n "${LIST:-}" ]]; then
    printf '%-24s %-6s %-7s %-7s %s\n' NAME GB KIND CACHE REPO
    for row in "${CANDIDATES[@]}"; do
        IFS='|' read -r name repo gb kind note <<<"$row"
        printf '%-24s %-6s %-7s %-7s %s\n    %s\n' \
            "$name" "$gb" "$kind" "$(cached_mark "$repo")" "$repo" "$note"
    done
    exit 0
fi

# The GGUF file names inside a repo, for fetching one with a downloader that
# resumes. llama.cpp's -hf is not that: on a slow link a dropped connection can
# mean starting the 20 GB again, which is three failures in one evening.
if [[ -n "${FILES:-}" ]]; then
    curl -s --max-time 20 "https://huggingface.co/api/models/${FILES%%:*}" |
        tr ',' '\n' | sed -n 's/.*"rfilename":"\([^"]*\.gguf\)".*/\1/p' | sort
    echo
    echo "Fetch one with resume, on whatever network is fast:"
    echo "  curl -L -C - -o NAME.gguf https://huggingface.co/${FILES%%:*}/resolve/main/NAME.gguf"
    echo "Then use the file directly, no download:"
    echo "  deploy/setup.sh model /path/to/NAME.gguf"
    exit 0
fi

# Does the repo exist at all? One HEAD per candidate, no bytes transferred,
# which is how to check a name before committing a night to it.
if [[ -n "${PROBE:-}" ]]; then
    for row in "${CANDIDATES[@]}"; do
        IFS='|' read -r name repo gb kind note <<<"$row"
        code=$(curl -sI -o /dev/null -w '%{http_code}' --max-time 10 \
               "https://huggingface.co/${repo%%:*}")
        case "$code" in
            200) printf 'exists    %-24s %s\n' "$name" "${repo%%:*}" ;;
            401|403) printf 'gated     %-24s %s (accept its terms first)\n' "$name" "${repo%%:*}" ;;
            404) printf 'MISSING   %-24s %s\n' "$name" "${repo%%:*}" ;;
            *)   printf 'unknown   %-24s %s (http %s)\n' "$name" "${repo%%:*}" "$code" ;;
        esac
    done
    echo
    echo "A quant inside an existing repo can still be absent; the load test is what proves it."
    exit 0
fi

# Where llama.cpp keeps what it fetches. Reported rather than assumed, because
# builds disagree about it and an empty cache directory sent us chasing a
# download that was landing somewhere else.
CACHES=("${LLAMA_CACHE:-$HOME/.cache/llama.cpp}" "$HOME/.cache/huggingface")

command -v llama-server >/dev/null || { echo "no llama-server in PATH" >&2; exit 1; }

say() { printf '\n== %s ==\n' "$1"; }

RESTORE=""
cleanup() {
    [[ -n "${pid:-}" ]] && kill "$pid" 2>/dev/null
    if [[ -n "$RESTORE" ]]; then
        echo "restarting $RESTORE"
        # shellcheck disable=SC2086
        systemctl --user start $RESTORE 2>/dev/null
        RESTORE=""
    fi
}
trap cleanup EXIT INT TERM

# The 20 GB candidates do not fit beside a model that is already resident, and
# the bot is deaf while this runs either way: the backend it talks to is the
# thing being swapped.
if [[ "$KEEP_RUNNING" == 0 ]]; then
    for unit in llama-server.service llama-vision.service; do
        if systemctl --user is-active --quiet "$unit"; then
            RESTORE="$RESTORE $unit"
        fi
    done
    if [[ -n "$RESTORE" ]]; then
        echo "stopping$RESTORE for the duration; the bot will not answer until it is back"
        # shellcheck disable=SC2086
        systemctl --user stop $RESTORE
    fi
fi

mkdir -p "$HERE/../target/model-try"
LOGS="$(cd "$HERE/../target/model-try" && pwd)"
SUMMARY="$LOGS/summary.txt"
RESULTS=()
: >"$SUMMARY"
record() {
    RESULTS+=("$1")
    printf '%s  %s\n' "$(date '+%F %T')" "$1" >>"$SUMMARY"
}

for row in "${CANDIDATES[@]}"; do
    IFS='|' read -r name repo gb kind note <<<"$row"
    [[ -n "$name" ]] || continue
    wanted "$name" || continue

    say "$name ($gb GB, $kind) at $(date '+%H:%M')"
    echo "$repo"
    echo "$note"
    log="$LOGS/$name.log"
    mmproj=(--no-mmproj)
    [[ "$kind" == "vision" ]] && mmproj=()
    # A path is a file somebody already fetched; a name is for llama.cpp to go
    # and get.
    if [[ "$repo" == /* ]]; then
        source_args=(-m "$repo")
        [[ -f "$repo" ]] || { record "FAIL $name  no such file: $repo"; continue; }
    else
        source_args=(-hf "$repo")
    fi

    # No mlock: this is a load test, not a deployment, and locking 20 GB while
    # the desktop is up is its own failure mode.
    llama-server "${source_args[@]}" --jinja --reasoning off "${mmproj[@]+"${mmproj[@]}"}" \
        -c "$CTX" -t 4 -lm mmap --host 127.0.0.1 --port "$PORT" >"$log" 2>&1 &
    pid=$!

    id=""
    deadline=$(( $(date +%s) + TIMEOUT ))
    while [[ $(date +%s) -lt $deadline ]]; do
        if ! kill -0 "$pid" 2>/dev/null; then
            break   # it gave up; the log says why
        fi
        id=$(curl -s --max-time 2 "http://127.0.0.1:$PORT/v1/models" |
             sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
        [[ -n "$id" ]] && break
        sleep 5
    done

    if [[ -n "$id" ]]; then
        rate=""
        if [[ "$BENCH" == 1 && "$kind" == "text" ]]; then
            rate=$(python3 "$HERE/bench.py" --url "http://127.0.0.1:$PORT" --tokens 60 2>/dev/null |
                   sed -n 's/.*decode \([0-9.]*\) tok\/s.*/\1/p' | head -1)
        fi
        record "OK   $name  ${rate:+${rate} tok/s  }$repo"
        echo "loaded: $id"
    else
        reason=$(grep -iE 'error|unsupported|unknown|failed|no space|not found|404' "$log" |
                 tail -2 | tr '\n' ' ')
        record "FAIL $name  ${reason:-see $log}"
        echo "did not load. $log has the detail:"
        tail -5 "$log" | sed 's/^/    /'
    fi

    kill "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    unset pid
done

say "summary"
for line in "${RESULTS[@]+"${RESULTS[@]}"}"; do echo "$line"; done
echo
echo "also in $SUMMARY"


say "on disk"
for dir in "${CACHES[@]}"; do
    [[ -d "$dir" ]] && du -sh "$dir" 2>/dev/null
done
df -h "$HOME" | tail -1

cat <<'TXT'

Anything marked OK is cached, so switching to it is one command and no download:
  deploy/setup.sh model REPO:QUANT        # chat, port 8080
  deploy/setup.sh vision REPO:QUANT -     # pictures, port 8090

If this run was interrupted, start it again: a model already in the cache loads
in seconds, so it picks up where it stopped.
TXT
