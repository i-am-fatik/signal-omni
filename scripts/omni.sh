#!/bin/bash
set -euo pipefail
set +x
umask 077
ulimit -c 0

repo=$(cd "$(dirname "$0")/.." && pwd)
home=${OMNI_HOME:-$HOME/.local/share/omni}
config=$home/signal-cli
socket=$home/run/socket
daemon=""
cleaner=""

die() {
    echo "omni: $*" >&2
    exit 1
}

refuse_ai_session() {
    [ -z "${CLAUDECODE:-}" ] || die "run this in your own terminal, not from an AI session"
}

require() {
    local tool
    for tool in "$@"; do
        command -v "$tool" >/dev/null || die "$tool is not installed"
    done
}

prepare_home() {
    mkdir -p "$config" "$(dirname "$socket")"
    chmod 700 "$home" "$config" "$(dirname "$socket")"
    tmutil addexclusion "$home" 2>/dev/null || echo "omni: could not exclude $home from Time Machine" >&2
}

registered_account() {
    signal-cli --config "$config" -o json listAccounts | jq -r '.[0].aci // empty'
}

start_daemon() {
    rm -f "$socket"
    signal-cli --config "$config" "$@" &
    daemon=$!
    trap stop_daemon EXIT
    trap 'exit 130' INT TERM
    for _ in $(seq 150); do
        [ -S "$socket" ] && return 0
        kill -0 "$daemon" 2>/dev/null || die "the signal-cli daemon stopped before opening $socket"
        sleep 0.2
    done
    die "the signal-cli daemon did not open $socket within 30 seconds"
}

stop_daemon() {
    [ -n "$daemon" ] || return 0
    kill "$daemon" 2>/dev/null || true
    wait "$daemon" 2>/dev/null || true
    daemon=""
    rm -f "$socket"
}

delete_old_attachments() {
    while true; do
        find "$config/attachments" -type f -mmin +60 -delete 2>/dev/null || true
        sleep 600
    done
}

start_cleaner() {
    delete_old_attachments &
    cleaner=$!
    trap 'stop_cleaner; stop_daemon' EXIT
}

stop_cleaner() {
    [ -n "$cleaner" ] || return 0
    kill "$cleaner" 2>/dev/null || true
    cleaner=""
}

alnum_lowercase() {
    LC_ALL=C tr -cd 'A-Za-z0-9' | tr '[:upper:]' '[:lower:]'
}

strip_whitespace() {
    perl -CSD -pe 's/\s+//g'
}

clear_clipboard_holding() {
    [ "$(pbpaste | strip_whitespace)" != "$1" ] || pbcopy </dev/null
}

recover() {
    printf '%s\n%s\n%s\n' "$1" "$2" "$3" |
        jq -Rsc 'split("\n") as [$account, $key, $totp]
            | {jsonrpc: "2.0", id: 1, method: "register",
               params: ({account: $account, recoveryKey: $key} + (if $totp == "" then {} else {totp: $totp} end))}' |
        nc -U "$socket" |
        jq -r 'select(.id == 1) | if .error then .error.message else "ok" end'
}

register() {
    refuse_ai_session
    [ -t 0 ] || die "register asks for the keys, run it in an interactive terminal"
    require signal-cli jq nc pbpaste
    prepare_home
    [ -z "$(registered_account)" ] || die "an account is already registered in $config, start it with: $0 run"

    echo "Recovery makes signal-cli the primary device of the account. Use a dedicated account."
    local answer account recovery_key totp response
    read -r -p "Continue? [y/N] " answer
    [ "$answer" = y ] || die "nothing changed"

    read -r -s -p "Account Key (paste it and press Enter, nothing shows on screen): " account
    echo
    account=$(printf '%s' "$account" | alnum_lowercase)
    [[ $account =~ ^[0-9a-f]{32}$ ]] || die "got ${#account} letters and digits, an Account Key is 32 hexadecimal characters"

    read -r -s -p "Recovery Key (paste it and press Enter, nothing shows on screen): " recovery_key || true
    echo
    recovery_key=$(printf '%s' "$recovery_key" | strip_whitespace)
    [ -n "$recovery_key" ] || die "no Recovery Key entered"
    echo "Recovery Key received, ${#recovery_key} characters once spaces are removed."
    clear_clipboard_holding "$recovery_key"

    start_daemon daemon --socket "$socket" --receive-mode manual
    response=$(recover "$account" "$recovery_key" "")
    if [[ $response == *TOTP* ]]; then
        read -r -s -p "Signal asks for a TOTP (type the six digits and press Enter, nothing shows on screen): " totp
        echo
        [[ $totp =~ ^[0-9]{6}$ ]] || die "a TOTP is six digits"
        response=$(recover "$account" "$recovery_key" "$totp")
    fi
    unset recovery_key totp
    stop_daemon
    [ "$response" = ok ] || die "${response:-signal-cli gave no answer}"
    echo "Registered. Start OMNI with: $0 run"
}

run() {
    refuse_ai_session
    require signal-cli jq cargo
    prepare_home
    local account
    account=$(registered_account)
    [ -n "$account" ] || die "no account registered yet, first run: $0 register"
    cargo build --release --quiet --manifest-path "$repo/Cargo.toml"
    local attachments=--ignore-attachments
    [ "${OMNI_FORK_PICTURES:-}" = 1 ] && attachments=
    start_daemon -a "$account" daemon --socket "$socket" \
        --receive-mode on-connection $attachments --ignore-stories
    [ -n "$attachments" ] || start_cleaner
    OMNI_ACCOUNT=$account OMNI_SOCKET=$socket OMNI_FORKS=$home/forks.json "$repo/target/release/omni"
}

case "${1:-}" in
    register) register ;;
    run) run ;;
    *) die "usage: $0 register | run" ;;
esac
