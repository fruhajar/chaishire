#!/usr/bin/env bash
# Fetch candidate models and prove each one loads, one at a time, outside
# systemd.
#
#   ./deploy/model-try.sh --list               # every candidate, and what is cached
#   ./deploy/model-try.sh --probe              # which repos exist, no download
#   ./deploy/model-try.sh --files REPO         # the GGUF file names and sizes in a repo
#   ./deploy/model-try.sh --new [DAYS]         # decensored GGUF repos published lately
#   ./deploy/model-try.sh --add /path/to.gguf  # a file you fetched yourself
#   ./deploy/model-try.sh                      # fetch and load-test the core set
#   ./deploy/model-try.sh --all                # every candidate, which is a lot of GB
#   ./deploy/model-try.sh --only lfm           # just the ones whose name matches
#   ./deploy/model-try.sh --add someone/Their-GGUF:Q4_K_M
#   ./deploy/model-try.sh --bench              # also measure tok/s on what loads
#
# Overnight, without the laptop suspending halfway through, and surviving a
# closed terminal:
#
#   systemd-inhibit --what=idle:sleep --why='fetching models' \
#       ./deploy/model-try.sh --bench 2>&1 | tee ~/model-try.log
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
# It writes target/model-try/summary.txt as it goes, so the morning only needs
# that one file. The bot does not answer while it runs: the backend it talks to
# is the thing being swapped.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PORT=18080
TIMEOUT=3600          # a 20 GB pull on a home line is an hour, not a minute
CTX=512               # the load test does not need a real context
BENCH_CTX=2048        # but the prefill measurement sends ~900 tokens, and a
                      # context smaller than the prompt is an HTTP 400
BENCH=0
KEEP_RUNNING=0
ALL=0
ONLY=""
EXTRA=()

# name|repo:quant|approx GB|kind|active params|set|note
#
# Sorted into the list by what decides speed on this laptop, which is active
# parameters, not total ones and not the file size. Four cores with no usable
# GPU put dense models over about 4B into one or two tokens a second, so the way
# to a bigger model here is a mixture of experts with a small active count: a
# 1.5B-active 8B model decodes like a 1.5B and answers like an 8B.
#
# File size only has to clear 31 GB of RAM, which is a separate and much looser
# limit. The two together are why Qwen was the whole list before: it was the
# first family we tried, not the only one that fits.
#
# set: core is tonight's run, extra needs --all or --only. Kind matters because
# a vision model has to load its projector, so --no-mmproj would hide the only
# interesting failure.
CANDIDATES=(
    # The baseline to beat, and the one that has been answering.
    "qwen3.5-4b-q8|mradermacher/Huihui-Qwen3.5-4B-abliterated-GGUF:Q8_0|4.3|text|4B|core|the one to beat"
    "qwen3.5-2b-q4|mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF:Q4_K_M|1.5|text|2B|extra|where this started"
    "qwen3.5-2b-q8|mradermacher/Huihui-Qwen3.5-2B-abliterated-GGUF:Q8_0|2.2|text|2B|extra|same weights, less quantisation damage"
    "qwen3.5-4b-q4|mradermacher/Huihui-Qwen3.5-4B-abliterated-GGUF:Q4_K_M|2.7|text|4B|extra|twice the parameters, same architecture"

    # Small active count, big model. The interesting direction.
    "lfm2.5-8b-a1b-q4|mradermacher/Huihui-LFM2.5-8B-A1B-abliterated-GGUF:Q4_K_M|5.2|text|1.5B|extra|FAST AND UNUSABLE: 24 tok/s, but its template has no enable_thinking, so it thinks past 500 tokens and answers nothing"
    "lfm2.5-8b-a1b-q8|mradermacher/Huihui-LFM2.5-8B-A1B-abliterated-GGUF:Q8_0|9.0|text|1.5B|extra|cheap to run at Q8, so worth seeing what Q4 costs"
    "granite4-tiny-q4|mradermacher/Huihui-granite-4.0-h-tiny-abliterated-GGUF:Q4_K_M|4.2|text|1B|core|7B total, 1B active, hybrid mamba (granitemoehybrid)"
    "minicpm5-15b-a2.5b|nokeepai/MiniCPM5-15B-A2.5B-Unbound-GGUF:Q4_K_M|9.1|text|2.5B|core|15B total, 2.5B active, and its template honours enable_thinking"
    "ling-mini-2-q4|mradermacher/Huihui-Ling-mini-2.0-abliterated-GGUF:Q4_K_M|9.9|text|1.4B|core|16B total, 1.4B active (bailingmoe2)"
    "gpt-oss-20b-heretic|mradermacher/gpt-oss-20b-heretic-GGUF:MXFP4_MOE|12.1|text|3.6B|core|21B total; MXFP4 is how it was trained, so this quant is the real weights"
    "gemma4-26b-a4b-qat|huihui-ai/Huihui-gemma-4-26B-A4B-it-qat-q4_0-unquantized-abliterated-GGUF:Q4_K|16.8|text|4B|core|quantisation-aware trained, so 4 bits costs far less than usual; can do pictures too"
    "qwen3.6-35b-a3b|mradermacher/Huihui-Qwen3.6-35B-A3B-abliterated-GGUF:IQ4_XS|18.9|text|3B|core|the 20 GB one that has been failing to download"
    "ornith-1.5-35b-a3b|mradermacher/Huihui-Ornith-1.5-35B-A3B-abliterated-GGUF:IQ4_XS|19.4|text|3B|extra|same shape as the Qwen A3B, different tuning, MIT"
    "inkling-2-mini|huihui-ai/Huihui-Inkling-2-Mini-abliterated-GGUF:UD-IQ4_XS|15.7|text|~3B|extra|128 experts, 8 per token; a brand new architecture, so expect the load test to decide it"
    "inkling-2-mini-unbound|nokeepai/Inkling-2-Mini-Unbound-GGUF:v3.1-Q4_K_M|17.8|text|~3B|extra|the same architecture decensored by nokeepai, projector included"

    # Other families at 4B and under, for a straight comparison against Qwen.
    "gemma3-4b-heretic|mradermacher/gemma-3-4b-it-heretic-GGUF:Q4_K_M|2.5|text|4B|core|Heretic rather than huihui abliteration, same size class"
    "gemma4-e4b-qat|huihui-ai/Huihui-gemma-4-E4B-it-qat-q4_0-unquantized-abliterated-GGUF:Q4_K|5.3|text|4B|extra|MatFormer, quantisation-aware trained, pictures included"
    "nanbeige4.3-3b|mradermacher/Nanbeige4.3-3B-Abliterated-Arete-GGUF:Q4_K_M|2.6|text|3B|extra|a 3B that is not a Qwen derivative"
    "lfm3-1.7b-heretic|mradermacher/LFM3-1.7B-heretic-GGUF:Q8_0|1.8|text|1.7B|core|Liquid's October model; Q8 because 1.8 GB resident is cheaper than the quantisation question"
    "lfm3-1.7b-looped|mradermacher/LFM3-1.7B-Looped-Abliterated-GGUF:Q8_0|2.1|text|1.7B|extra|days old, looped layers, experimental by construction"
    "lfm2.5-vl-3b-heretic|saidutta69/LFM2.5-VL-3B-heretic:Q4_K_M|1.7|vision|3B|extra|Liquid's VL decensored, projector in the same repo"
    "phi4-mini-reasoning|mradermacher/Phi-4-mini-reasoning-heretic-GGUF:Q4_K_M|2.5|text|4B|extra|Microsoft lineage; reasoning tuning may fight the persona"
    "lfm2.5-2.6b|mradermacher/LFM-2.5-2.6B-heretic-GGUF:Q4_K_M|1.7|text|2.6B|extra|the small Liquid, for the floor of what is usable"
    "minicpm5-2b|mradermacher/Huihui-MiniCPM5-2B-abliterated-GGUF:Q4_K_M|1.6|text|2B|extra|on-device tuning, long context"
    "neohorse-4b|mradermacher/Huihui-NeoHorse-1-4B-abliterated-GGUF:Q4_K_M|2.7|text|4B|extra|agentic tuning at 4B"

    # Dense and over 4B: in RAM comfortably, probably too slow to chat with.
    # Here because --bench is cheaper than arguing about it.
    "granite4.1-8b|mradermacher/IBM-granite-4.1-8b-heretic-GGUF:Q4_K_M|5.1|text|8B|extra|dense 8B: expect two tokens a second, measure it anyway"
    "gemma3-12b-heretic|mradermacher/gemma-3-12b-it-heretic-GGUF:IQ4_XS|6.6|text|12B|extra|dense 12B, the slowest thing worth measuring"

    # Pictures. The vision backend is a separate unit on port 8090.
    "qwen3vl-4b-uncensored|mradermacher/Qwen3-VL-4B-Instruct-Uncensored-abliterated-GGUF:Q4_K_M|2.8|vision|4B|core|abliterated projector and all"
    "qwen3vl-2b-heretic|mradermacher/Qwen-3-VL-2B-Instruct-heretic-GGUF:Q4_K_M|1.1|vision|2B|extra|half the size, for when chat and vision share the cores"
    "granite-vision-4b|mradermacher/granite-vision-4.1-4b-heretic-GGUF:Q4_K_M|2.1|vision|4B|extra|document-oriented, so a different kind of description"
    "minicpm-v-4.6-heretic|mradermacher/MiniCPM-V-4.6-heretic-GGUF:Q4_K_M|0.5|vision|1B|extra|tiny; the projector is larger than the model"
)

# How this list is kept current, which is not by guessing repo names. Searching
# by who does the abliteration (huihui-ai, heretic-org and the mradermacher
# mirrors) misses anything decensored by a fourth party, and that is how the
# whole LFM3 family went unnoticed for a month. Ask the index instead: --new
# queries Hugging Face for GGUF repos tagged heretic, abliterated or uncensored
# and created lately, whoever made them.
#
# Deliberately not candidates, so the next person does not re-check them:
#   Qwen4-35B-A3B abliterated   Q4_K_M is 36.6 GB and even IQ4_XS is 31.7 GB.
#                               Newer than 3.6 and the same 3B active, but it
#                               does not fit in 31 GB of RAM. Nothing to do
#                               about that on this machine.
#   GLM-5.3, DeepSeek-V4-Flash, Mistral-Large-4-1T-A52B abliterated
#                               hundreds of GB, and A52B active besides.
#   Qwen3.5-122B-A10B           10B active is four cores' worth of nothing.
#   Qwen4-35B-A3B-Unbound       nokeepai's decensoring is well regarded and the
#                               shape is right, but Q4_K_M is 37 GB across two
#                               files. Same wall as every other Qwen4 build.
#
# One thing no benchmark here reports, and it decided a model: whether the chat
# template defines enable_thinking. A hybrid reasoner whose template has no such
# switch cannot be quietened, and on four cores it spends the whole token budget
# thinking and answers nothing. Check before fetching:
#   curl -s https://huggingface.co/BASE_MODEL/raw/main/chat_template.jinja |
#       grep -c enable_thinking

usage() {
    sed -n '2,21p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit "${1:-0}"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --list)         LIST=1; shift ;;
        --probe)        PROBE=1; shift ;;
        --all)          ALL=1; shift ;;
        --only)         ONLY="${2:-}"; shift 2 ;;
        --add)          EXTRA+=("custom|${2:-}|?|text|?|core|from the command line"); shift 2 ;;
        --files)        FILES="${2:-}"; shift 2 ;;
        --new)          if [[ -n "${2:-}" && "$2" != -* ]]; then NEWEST="$2"; shift 2
                        else NEWEST=14; shift; fi ;;
        --bench)        BENCH=1; shift ;;
        --keep-running) KEEP_RUNNING=1; shift ;;
        --port)         PORT="${2:-}"; shift 2 ;;
        --timeout)      TIMEOUT="${2:-}"; shift 2 ;;
        -h|--help)      usage ;;
        *)              echo "unknown argument: $1" >&2; usage 2 ;;
    esac
done

CANDIDATES+=("${EXTRA[@]+"${EXTRA[@]}"}")

# --only names what to run and overrides the set, because naming a model is
# already saying you want it.
wanted() {
    if [[ -n "$ONLY" ]]; then
        [[ "$1" == *"$ONLY"* ]]
        return
    fi
    [[ "$ALL" == 1 || "$2" == core ]]
}

# Smallest first: a quick answer on the 4B is worth more than a 20 GB download
# finishing first, and if the disk runs out the cheap ones are already done.
mapfile -t CANDIDATES < <(printf '%s\n' "${CANDIDATES[@]}" | sort -t'|' -k3 -g)

# Where llama.cpp keeps what it fetches. Reported rather than assumed, because
# builds disagree about it and an empty cache directory sent us chasing a
# download that was landing somewhere else.
CACHES=("${LLAMA_CACHE:-$HOME/.cache/llama.cpp}" "$HOME/.cache/huggingface")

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
    printf '%-24s %-6s %-7s %-7s %-6s %-7s %s\n' NAME GB ACTIVE KIND SET CACHE REPO
    total=0
    for row in "${CANDIDATES[@]}"; do
        IFS='|' read -r name repo gb kind active set note <<<"$row"
        printf '%-24s %-6s %-7s %-7s %-6s %-7s %s\n    %s\n' \
            "$name" "$gb" "$active" "$kind" "$set" "$(cached_mark "$repo")" "$repo" "$note"
        [[ "$set" == core ]] && total=$(awk -v t="$total" -v g="$gb" 'BEGIN{print t+g}')
    done
    echo
    echo "core set: $total GB if none of it is cached. --all adds the rest."
    exit 0
fi

# What has been published lately, by anyone. Three tags because the community
# uses them interchangeably, deduplicated, newest first. This is a reading list
# and not a candidate list: most of it is too large, a fine-tune of a fine-tune,
# or somebody's quant of a quant. Check one with --files, add it with --add.
if [[ -n "${NEWEST:-}" ]]; then
    python3 -I "$HERE/hf-new.py" "$NEWEST"
    exit 0
fi
# The GGUF file names inside a repo, for fetching one with a downloader that
# resumes. llama.cpp's -hf is not that: on a slow link a dropped connection can
# mean starting the 20 GB again, which is three failures in one evening.
if [[ -n "${FILES:-}" ]]; then
    curl -s --max-time 20 "https://huggingface.co/api/models/${FILES%%:*}?blobs=true" |
        python3 -I -c 'import json,sys
d = json.load(sys.stdin)
for s in d.get("siblings", []):
    f = s.get("rfilename", "")
    if f.endswith(".gguf"):
        print("%8.1f GB  %s" % ((s.get("size") or 0) / 1e9, f))' | sort -k3
    echo
    echo "Fetch one with resume, on whatever network is fast:"
    echo "  curl -L -C - -o NAME.gguf https://huggingface.co/${FILES%%:*}/resolve/main/NAME.gguf"
    echo "Then use the file directly, no download:"
    echo "  deploy/setup.sh model /path/to/NAME.gguf"
    echo "A name like part1of2 means the rest belong beside it in one directory."
    exit 0
fi

# Does the repo exist at all? One HEAD per candidate, no bytes transferred,
# which is how to check a name before committing a night to it.
if [[ -n "${PROBE:-}" ]]; then
    for row in "${CANDIDATES[@]}"; do
        IFS='|' read -r name repo gb kind active set note <<<"$row"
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
    IFS='|' read -r name repo gb kind active set note <<<"$row"
    [[ -n "$name" ]] || continue
    wanted "$name" "$set" || continue

    say "$name ($gb GB, $active active, $kind) at $(date '+%H:%M')"
    echo "$repo"
    echo "$note"
    log="$LOGS/$name.log"
    ctx="$CTX"
    [[ "$BENCH" == 1 ]] && ctx="$BENCH_CTX"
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

    # A load test gets mmap alone: it is not a deployment, and locking 20 GB
    # while the desktop is up is its own failure mode. A bench gets mlock,
    # because the service does, and because without it a 19 GB file is still
    # being faulted off NVMe while the tokens are counted. That reported the
    # three largest candidates at a third of their real rate.
    lock=mmap
    [[ "$BENCH" == 1 ]] && lock=mmap+mlock
    llama-server "${source_args[@]}" --jinja --reasoning off "${mmproj[@]+"${mmproj[@]}"}" \
        -c "$ctx" -t 4 -lm "$lock" --host 127.0.0.1 --port "$PORT" >"$log" 2>&1 &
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
        rates=""
        if [[ "$BENCH" == 1 && "$kind" == "text" ]]; then
            # Both halves. Decode is what a reply costs; prefill is what the
            # character, the lorebook and the history cost, and on four cores
            # prefill is three to five times the larger number. A mixture of
            # experts wins decode by its active count and gives most of that
            # back on prefill, where a long prompt reaches every expert, so one
            # number without the other picks the wrong model.
            weights=()
            [[ "$gb" =~ ^[0-9.]+$ ]] && weights=(--weights-gb "$gb")
            bench=$(python3 "$HERE/bench.py" --url "http://127.0.0.1:$PORT" \
                    --tokens 60 "${weights[@]+"${weights[@]}"}" 2>&1)
            printf '\n--- bench ---\n%s\n' "$bench" >>"$log"
            dec=$(sed -n 's/^decode  *\([0-9.]*\) tok\/s.*/\1/p' <<<"$bench" | head -1)
            pre=$(sed -n 's/^prefill  *\([0-9.]*\) tok\/s.*/\1/p' <<<"$bench" | head -1)
            # The clock during the request, because two runs of this script
            # once disagreed by a factor of four and nothing in the summary
            # said whether the cores were busy with something else.
            mhz=$(sed -n 's/^cpu  *avg \([0-9]*\) MHz.*/\1/p' <<<"$bench" | head -1)
            [[ -n "$dec" ]] && rates="${dec} decode"
            [[ -n "$pre" ]] && rates="${rates:+$rates, }${pre} prefill"
            [[ -n "$rates" ]] && rates="$rates tok/s"
            [[ -n "$mhz" ]] && rates="${rates:+$rates at }${mhz} MHz"
        fi
        if [[ "$BENCH" == 1 && "$kind" == "text" && -z "$rates" ]]; then
            record "WARN $name  loaded, but the bench measured nothing: see $log"
        fi
        record "OK   $name  ${rates:+${rates}  }$repo"
        echo "loaded: $id${rates:+  ($rates)}"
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
