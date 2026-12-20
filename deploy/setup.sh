#!/usr/bin/env bash
# Chaishire laptop setup helper. Run the steps in order:
#   ./setup.sh check    what is missing
#   ./setup.sh link     link signal-cli to your Signal account as a device
#   ./setup.sh groups   list group ids for chaishire.toml
#   ./setup.sh install  build, place config and enable the three user services
#   ./setup.sh stop     stop all three, in dependency order
#   ./setup.sh start    start all three again
#   ./setup.sh units    reinstall the unit files after editing them
#   ./setup.sh character  show the loaded card, or install one and apply it
#   ./setup.sh model    show CHAI_MODEL, or set it and reload the backend
#   ./setup.sh memory   install and verify the optional local sentence encoder
#   ./setup.sh vision   same for the picture server, with an optional projector
#   ./setup.sh account  set the Signal number in both places that hold it
#   ./setup.sh update   fetch, discard local build churn, reinstall
set -euo pipefail

CONF_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/chaishire"
UNIT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/systemd/user"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO="$(dirname "$HERE")"

have() { command -v "$1" >/dev/null 2>&1; }
ok()   { printf '  ok   %s\n' "$1"; }
miss() { printf '  MISS %s\n' "$1"; }

account() {
    if [[ -f "$CONF_DIR/env" ]]; then
        # shellcheck disable=SC1091
        source "$CONF_DIR/env"
    fi
    if [[ -z "${SIGNAL_ACCOUNT:-}" ]]; then
        read -rp "Your Signal number in E.164 (+420...): " SIGNAL_ACCOUNT
    fi
    echo "$SIGNAL_ACCOUNT"
}

cmd_check() {
    echo "prerequisites:"
    have signal-cli   && ok "signal-cli $(signal-cli --version 2>/dev/null || true)" || miss "signal-cli (needs JRE 25+, or use the GraalVM native build)"
    have java         && ok "java $(java -version 2>&1 | head -1)" || miss "java 25+ (not needed for the native signal-cli build)"
    have llama-server && ok "llama-server" || miss "llama-server (llama.cpp)"
    have cargo        && ok "cargo $(cargo --version)" || miss "cargo (rustup)"
    have qrencode     && ok "qrencode" || miss "qrencode (only needed to scan the link QR)"
    echo "cores: $(nproc) logical, $( (lscpu | awk -F: '/^Core\(s\) per socket/{print $2}') 2>/dev/null | tr -d ' ' ) physical"
    echo "ram:   $(free -h | awk '/^Mem:/{print $2" total, "$7" available"}')"
    local env_acct toml_acct
    env_acct="$(sed -n 's/^SIGNAL_ACCOUNT=//p' "$CONF_DIR/env" 2>/dev/null | head -1)"
    toml_acct="$(sed -n 's/^account *= *"\?\([^"]*\)"\?/\1/p' "$CONF_DIR/chaishire.toml" 2>/dev/null | head -1)"
    if [[ -x "$HOME/.local/bin/chaishire" && -f "$CONF_DIR/chaishire.toml" ]]; then
        echo "config:"
        "$HOME/.local/bin/chaishire" --config "$CONF_DIR/chaishire.toml" --check ||
            miss "the config does not parse, see above"
    fi
    if [[ -n "$env_acct" && -n "$toml_acct" && "$env_acct" != "$toml_acct" ]]; then
        miss "account mismatch: env $env_acct vs toml $toml_acct (./setup.sh account $env_acct)"
    elif [[ -n "$env_acct" ]]; then
        ok "account $env_acct in env and toml"
    fi
}

cmd_link() {
    echo "A 'sgnl://linkdevice?...' URI will appear below."
    echo "On your phone: Signal > Settings > Linked devices > + and scan it."
    echo "Leave this running until it says the link finished."
    signal-cli link -n "chaishire" | while IFS= read -r line; do
        printf '%s\n' "$line"
        if [[ "$line" == sgnl://* ]] && have qrencode; then
            qrencode -t UTF8 "$line"
        fi
    done
}

cmd_groups() {
    local sock="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/signal-cli/socket"
    if [[ -S "$sock" ]]; then
        # The daemon holds the account lock, so a second signal-cli would just
        # print "Config file is in use by another instance" and wait forever.
        python3 "$HERE/rpc.py" "$sock" listGroups
    else
        signal-cli -a "$(account)" -o json listGroups | python3 "$HERE/rpc.py" --stdin
    fi
}

cmd_install() {
    local acct; acct="$(account)"
    mkdir -p "$CONF_DIR" "$UNIT_DIR" "$HOME/.local/bin"

    cargo build --release --manifest-path "$REPO/Cargo.toml"
    install -m755 "$REPO/target/release/chaishire" "$HOME/.local/bin/chaishire"
    install -m755 "$HERE/search-proxy.py" "$HOME/.local/bin/chaishire-search-proxy"

    if [[ ! -f "$CONF_DIR/chaishire.toml" ]]; then
        sed "s|^account = .*|account = \"$acct\"|" "$REPO/chaishire.example.toml" > "$CONF_DIR/chaishire.toml"
        echo "wrote $CONF_DIR/chaishire.toml"
    else
        echo "kept existing $CONF_DIR/chaishire.toml"
    fi

    # account() is called in a command substitution, so whatever it sources
    # stays in that subshell: read the current model back out of the file, or
    # reinstalling silently reverts a model you switched to on purpose.
    local model="${CHAI_MODEL:-}"
    if [[ -z "$model" && -f "$CONF_DIR/env" ]]; then
        model="$(sed -n 's/^CHAI_MODEL=//p' "$CONF_DIR/env" | head -1)"
    fi
    model="${model:-unsloth/Qwen3.5-0.8B-GGUF:Q4_K_M}"
    # Same reason as the model: keep a value the user set rather than resetting it.
    local upstream="${SEARXNG_UPSTREAM:-}"
    if [[ -z "$upstream" && -f "$CONF_DIR/env" ]]; then
        upstream="$(sed -n 's/^SEARXNG_UPSTREAM=//p' "$CONF_DIR/env" | head -1)"
    fi
    # Same again. Blanking this leaves llama-vision serving a model with no
    # projector, which answers "image input is not supported".
    local vision="${CHAI_VISION_MODEL:-}"
    if [[ -z "$vision" && -f "$CONF_DIR/env" ]]; then
        vision="$(sed -n 's/^CHAI_VISION_MODEL=//p' "$CONF_DIR/env" | head -1)"
    fi
    local mmproj="${CHAI_VISION_MMPROJ:-}"
    if [[ -z "$mmproj" && -f "$CONF_DIR/env" ]]; then
        mmproj="$(sed -n 's/^CHAI_VISION_MMPROJ=//p' "$CONF_DIR/env" | head -1)"
    fi
    local memory="${MEMORY_MODEL_DIR:-}"
    if [[ -z "$memory" && -f "$CONF_DIR/env" ]]; then
        memory="$(sed -n 's/^MEMORY_MODEL_DIR=//p' "$CONF_DIR/env" | head -1)"
    fi
    cat > "$CONF_DIR/env" <<EOF
SIGNAL_ACCOUNT=$acct
CHAI_MODEL=$model
MEMORY_MODEL_DIR=$memory
# What llama-server is actually passed: -hf for a repo, -m for a local file.
CHAI_MODEL_ARGS=$(model_args "$model")
# The SearXNG instance /news and /fact-check search, read by search-proxy.
SEARXNG_UPSTREAM=$upstream
# A vision-capable repo for llama-vision.service, e.g.
# unsloth/Qwen3.5-2B-GGUF:Q4_K_M, whose repo ships an mmproj file.
CHAI_VISION_MODEL=$vision
# Optional: a projector file to pair with a model whose own repo has none, which
# is how an abliterated model gets vision. Path to an mmproj-*.gguf.
CHAI_VISION_MMPROJ=$mmproj
EOF
    echo "model: $model${vision:+, vision: $vision}"
    # Before the units start: chaishire refuses to run without a key rather
    # than write anybody's messages in the clear. A config this cannot parse
    # stops the install here, which is better than enabling units that will
    # crash-loop on the same error.
    cmd_key || return 1

    install -m644 "$HERE"/*.service "$UNIT_DIR/"
    systemctl --user daemon-reload
    systemctl --user enable llama-server.service signal-cli.service chaishire.service \
        search-proxy.service
    if [[ -n "$vision" ]]; then
        systemctl --user enable llama-vision.service
    else
        systemctl --user disable llama-vision.service >/dev/null 2>&1 || true
    fi
    # enable --now would leave already-running units alone, which is how a
    # signal-cli daemon ends up still serving the previous SIGNAL_ACCOUNT while
    # everything else has moved on. Restart all three in dependency order.
    cmd_stop || true
    cmd_start
    echo
    echo "Enabled. Watch it come up with:"
    echo "  journalctl --user -fu llama-server -u signal-cli -u chaishire"
    echo "Then message it: Note to Self on a linked device, or @mention it in"
    echo "an allow_groups group when it has its own number."
    echo "If the laptop should answer while the lid is shut: sudo loginctl enable-linger $USER"
}

# The laptop is a build host for a repo it never edits, and cargo rewrites
# Cargo.lock whenever its resolver differs, which blocks every pull. So this
# discards tracked changes rather than merging them. It lists what goes first,
# and refuses if anything but build churn is dirty.
# The database key. Written once and never rewritten, because a lost key is
# unreadable data: the log, the analysis database and every persona.
cmd_key() {
    local bin="$HOME/.local/bin/chaishire"
    local conf="$CONF_DIR/chaishire.toml"
    [[ -x "$bin" ]] || { echo "no $bin yet: run setup.sh install" >&2; return 1; }
    if ! "$bin" --keygen --config "$conf"; then
        echo "The config above could not be parsed, so no key was written and nothing was" >&2
        echo "installed. Fix it, then: $0 key && $0 install" >&2
        return 1
    fi
    local key
    key="$(sed -n 's/^key_file = "\(.*\)"/\1/p' "$conf" | head -1)"
    key="${key/\$HOME/$HOME}"
    key="${key:-$HOME/.local/state/chaishire/db.key}"
    if [[ -f "$key" ]] && command -v systemd-creds >/dev/null 2>&1; then
        echo
        echo "To seal it to this machine's TPM instead of leaving it on the disk:"
        echo "  systemd-creds encrypt --with-key=tpm2 --name=chai-db-key $key $CONF_DIR/chai-db-key.cred"
        echo "then uncomment this line in $UNIT_DIR/chaishire.service:"
        echo "  LoadCredentialEncrypted=chai-db-key:$CONF_DIR/chai-db-key.cred"
        echo "  systemctl --user daemon-reload && systemctl --user restart chaishire"
        echo "and only then delete $key, having backed the hex up elsewhere."
        echo "A user unit needs /dev/tpmrm0 readable: $USER must be in the tss group."
        echo "docs/encryption.md explains what that buys and what it costs."
    fi
}

# The one personality, from a character card. The card is copied next to the
# config so the unit never depends on a path in somebody's downloads, and the
# Signal profile picture is set from its art, once, because this bot has one
# personality for the whole run. The profile name is left alone.
cmd_character() {
    local src="${1:-}"
    local conf="$CONF_DIR/chaishire.toml"
    local bin="$HOME/.local/bin/chaishire"
    if [[ -z "$src" ]]; then
        "$bin" --check --config "$conf" | sed -n 's/^  character */character: /p'
        return 0
    fi
    [[ -f "$src" ]] || { echo "no such file: $src" >&2; return 1; }
    local dest="$CONF_DIR/character.card"
    install -m600 "$src" "$dest"

    # A backup first: this rewrites a live config, and a malformed one is a
    # crash loop rather than a warning.
    cp -f "$conf" "$conf.bak"
    if grep -q '^\[character\]' "$conf"; then
        awk -v dest="$dest" '
            /^\[character\]/ { in_sec = 1; print; next }
            /^\[/ {
                if (in_sec && !done) { print "card = \"" dest "\""; done = 1 }
                in_sec = 0; print; next
            }
            in_sec && /^card[[:space:]]*=/ { print "card = \"" dest "\""; done = 1; next }
            { print }
            END { if (in_sec && !done) print "card = \"" dest "\"" }
        ' "$conf" > "$conf.tmp" && mv "$conf.tmp" "$conf"
    else
        printf '\n[character]\ncard = "%s"\n' "$dest" >> "$conf"
    fi
    if ! "$bin" --check --config "$conf" >/dev/null; then
        mv -f "$conf.bak" "$conf"
        echo "that card did not load, so the config was put back; run --check for why" >&2
        return 1
    fi
    systemctl --user restart chaishire.service
    # The picture is cosmetic and the upload talks to Signal's servers, so a
    # failure here must not look like the character failing to install. It is
    # already installed by this point.
    if ! "$bin" --apply-character --config "$conf"; then
        echo "the character is installed; only the profile picture did not go up." >&2
        echo "retry that alone with: $bin --apply-character --config $conf" >&2
    fi
    "$bin" --check --config "$conf" | sed -n 's/^  character */character: /p'
}

# Cards out of the vault and into a directory, in the clear. Deliberately a
# command rather than files left beside the sealed ones.
cmd_cards() {
    local into="${1:-$HOME/chaishire-cards}"
    "$HOME/.local/bin/chaishire" --export-cards "$into" \
        --config "$CONF_DIR/chaishire.toml"
}

cmd_update() {
    local branch
    branch="$(git -C "$REPO" rev-parse --abbrev-ref HEAD)"
    git -C "$REPO" fetch --quiet origin "$branch"

    local dirty
    dirty="$(git -C "$REPO" status --porcelain --untracked-files=no | awk '{print $2}')"
    local unexpected=""
    for f in $dirty; do
        [[ "$f" == "Cargo.lock" ]] || unexpected+=" $f"
    done
    if [[ -n "$unexpected" ]]; then
        echo "refusing to discard your edits:$unexpected" >&2
        echo "commit or stash them, or check them out by hand" >&2
        return 1
    fi
    [[ -n "$dirty" ]] && echo "discarding build churn: $dirty"
    git -C "$REPO" checkout --quiet -- . 2>/dev/null || true
    git -C "$REPO" merge --quiet --ff-only "origin/$branch" || {
        echo "cannot fast-forward: the history diverged, re-clone" >&2
        return 1
    }
    git -C "$REPO" log --oneline -1
    cmd_install
}

cmd_units() {
    mkdir -p "$UNIT_DIR"
    install -m644 "$HERE"/*.service "$UNIT_DIR/"
    systemctl --user daemon-reload
    echo "reinstalled units into $UNIT_DIR and reloaded"
}

# The number lives in env (for signal-cli) and in the toml (for chaishire).
# They must agree, so nothing sets just one of them.
# Order matters, and getting it wrong looks like a bug: chaishire.service has
# Wants=llama-server.service with Restart=always, so stopping llama-server while
# the bot is running brings it straight back within RestartSec.
SERVICES=(chaishire.service signal-cli.service llama-server.service search-proxy.service)
# Vision is optional, and an empty CHAI_VISION_MODEL makes its unit exit, which
# Restart=always turns into a crash loop. So it joins the set only once it has a
# model. Leaving it out is also why stop used to report the picture server as an
# unsupervised stray.
if grep -qs '^CHAI_VISION_MODEL=..*' "$CONF_DIR/env"; then
    SERVICES+=(llama-vision.service)
fi

cmd_stop() {
    systemctl --user stop "${SERVICES[@]}"
    sleep 3
    local left; left="$(pgrep -a 'llama-server|signal-cli' || true)"
    if [[ -n "$left" ]]; then
        echo "still running, not supervised by these units:"
        echo "$left"
        return 1
    fi
    echo "stopped: ${SERVICES[*]}"
}

cmd_start() {
    local rev=()
    for ((i = ${#SERVICES[@]} - 1; i >= 0; i--)); do rev+=("${SERVICES[i]}"); done
    systemctl --user start "${rev[@]}"
    systemctl --user --no-pager --lines=0 status "${rev[@]}" | grep -E 'Active:|●' || true
}

cmd_account() {
    local want="${1:-}"
    local toml="$CONF_DIR/chaishire.toml"
    if [[ -z "$want" ]]; then
        grep -m1 '^SIGNAL_ACCOUNT=' "$CONF_DIR/env" 2>/dev/null || echo "env: unset"
        grep -m1 '^account' "$toml" 2>/dev/null || echo "toml: unset"
        return 0
    fi
    [[ "$want" == +* ]] || { echo "need E.164, e.g. +420123456789" >&2; return 1; }
    mkdir -p "$CONF_DIR"
    if [[ -f "$CONF_DIR/env" ]] && grep -q '^SIGNAL_ACCOUNT=' "$CONF_DIR/env"; then
        sed -i "s|^SIGNAL_ACCOUNT=.*|SIGNAL_ACCOUNT=$want|" "$CONF_DIR/env"
    else
        printf 'SIGNAL_ACCOUNT=%s\n' "$want" >> "$CONF_DIR/env"
    fi
    if [[ -f "$toml" ]]; then
        sed -i "s|^account = .*|account = \"$want\"|" "$toml"
    else
        echo "no $toml yet; run install" >&2
    fi
    echo "account set to $want in env and toml"
    # Not advice: signal-cli keeps serving the old account until it restarts,
    # and the symptom is a socket that connects and delivers nothing.
    cmd_stop || true
    cmd_start
}

# Rewrites one key in place rather than appending, because a second
# KEY= line further down wins and the first one is what everything greps for.
# A repo spec goes to llama.cpp's own fetcher; a path is a file somebody already
# has. Both end up as the words the unit passes through.
model_args() {
    case "$1" in
        /*) printf -- '-m %s' "$1" ;;
        *)  printf -- '-hf %s' "$1" ;;
    esac
}

set_env() {
    local key="$1" val="$2"
    if grep -q "^$key=" "$CONF_DIR/env"; then
        sed -i "s|^$key=.*|$key=$val|" "$CONF_DIR/env"
    else
        printf '%s=%s\n' "$key" "$val" >> "$CONF_DIR/env"
    fi
}

# An uncached repo downloads the weights first, so allow minutes, not seconds.
wait_model() {
    local port="$1" id
    for _ in $(seq 1 90); do
        id=$(curl -s --max-time 2 "http://127.0.0.1:$port/v1/models" |
             sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
        if [[ -n "$id" ]]; then
            echo "serving $id"
            return 0
        fi
        sleep 2
    done
    echo "nothing on $port after 3 minutes: journalctl --user -fu llama-server -u llama-vision" >&2
    return 1
}

cmd_model() {
    local want="${1:-}"
    if [[ -z "$want" ]]; then
        grep -m1 '^CHAI_MODEL=' "$CONF_DIR/env" 2>/dev/null || echo "no CHAI_MODEL set"
        return 0
    fi
    [[ -f "$CONF_DIR/env" ]] || { echo "no $CONF_DIR/env, run install first" >&2; return 1; }
    if [[ "$want" == /* && ! -f "$want" ]]; then
        echo "no such file: $want" >&2
        return 1
    fi
    set_env CHAI_MODEL "$want"
    set_env CHAI_MODEL_ARGS "$(model_args "$want")"
    systemctl --user restart llama-server.service
    wait_model 8080
}

# The projector is a second argument because a repo that ships its own needs
# none, and a stale path silently overrides the one in the repo. "-" clears it.
cmd_memory() (
    set -euo pipefail
    umask 077
    [[ -f "$CONF_DIR/env" ]] || { echo "run install first" >&2; exit 1; }
    local revision=e8f8c211226b894fcb81acc59f3b34ba3efd5f42
    local root="${XDG_DATA_HOME:-$HOME/.local/share}/chaishire"
    local dest="$root/minilm-$revision" temp file
    # env is read by both systemd and bash.
    [[ "$dest" =~ ^/[a-zA-Z0-9._/-]+$ ]] || { echo "set MEMORY_MODEL_DIR manually for this path" >&2; exit 1; }
    mkdir -p "$root"
    temp="$(mktemp -d "$root/.memory.XXXXXXXX")"
    trap 'rm -rf -- "$temp"' EXIT
    for file in model.safetensors tokenizer.json; do
        if [[ -f "$dest/$file" ]]; then
            cp "$dest/$file" "$temp/$file"
        else
            curl --fail --location --proto '=https' --proto-redir '=https' --retry 3 \
                "https://huggingface.co/sentence-transformers/paraphrase-multilingual-MiniLM-L12-v2/resolve/$revision/$file" \
                -o "$temp/$file"
        fi
    done
    (cd "$temp" && sha256sum --check <<'HASHES'
eaa086f0ffee582aeb45b36e34cdd1fe2d6de2bef61f8a559a1bbc9bd955917b  model.safetensors
2c3387be76557bd40970cec13153b3bbf80407865484b209e655e5e4729076b8  tokenizer.json
HASHES
    )
    mkdir -p "$dest"
    chmod 400 "$temp"/*
    mv -f "$temp"/* "$dest/"
    set_env MEMORY_MODEL_DIR "$dest"
    systemctl --user restart chaishire.service
)

cmd_vision() {
    local want="${1:-}" proj="${2-}"
    if [[ -z "$want" ]]; then
        grep -m1 '^CHAI_VISION_MODEL=' "$CONF_DIR/env" 2>/dev/null || echo "no CHAI_VISION_MODEL set"
        grep -m1 '^CHAI_VISION_MMPROJ=' "$CONF_DIR/env" 2>/dev/null || true
        return 0
    fi
    [[ -f "$CONF_DIR/env" ]] || { echo "no $CONF_DIR/env, run install first" >&2; return 1; }
    [[ "$proj" == "-" ]] && proj=""
    if [[ -n "$proj" && ! -f "$proj" ]]; then
        echo "no projector file at $proj" >&2
        return 1
    fi
    set_env CHAI_VISION_MODEL "$want"
    # Only when the caller said something about it, so swapping the model alone
    # keeps the pairing that was already working.
    [[ $# -ge 2 ]] && set_env CHAI_VISION_MMPROJ "$proj"
    systemctl --user enable llama-vision.service >/dev/null 2>&1 || true
    systemctl --user restart llama-vision.service
    wait_model 8090
}

case "${1:-check}" in
    check)   cmd_check ;;
    link)    cmd_link ;;
    groups)  cmd_groups ;;
    install) cmd_install ;;
    stop)    cmd_stop ;;
    start)   cmd_start ;;
    units)   cmd_units ;;
    update)  cmd_update ;;
    key)     cmd_key ;;
    character) cmd_character "${2:-}" ;;
    cards)   cmd_cards "${2:-}" ;;
    model)   cmd_model "${2:-}" ;;
    memory)  cmd_memory ;;
    vision)  shift || true; cmd_vision "$@" ;;
    account) cmd_account "${2:-}" ;;
    *) echo "usage: $0 {check|link|groups|install|update|stop|start|units|key|character [CARD]|cards [DIR]|model [REPO:QUANT]|memory|vision [REPO:QUANT [MMPROJ|-]]|account [+E164]}" >&2; exit 2 ;;
esac
