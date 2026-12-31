#!/bin/sh
# Installs the drain command on Linux.
#
#   curl -fsSL https://drain.stegailo.com/install.sh | sh
#
# Environment variables:
#   DRAIN_VERSION      the version to install, such as 0.1.0 (default: the latest)
#   DRAIN_INSTALL_DIR  where to put it (default: /usr/local/bin for root,
#                      ~/.local/bin for others)

set -u

base=${DRAIN_BASE_URL:-https://drain.stegailo.com}
work=
staged=

cleanup() {
    [ -z "$work" ] || rm -rf "$work"
    [ -z "$staged" ] || rm -f "$staged"
}

fail() {
    printf '\n 😨 Error: %s\n' "$1" >&2
    printf ' 😞 drain was not installed.\n' >&2
    exit 1
}

# task TEXT COMMAND...: runs a command, and shows its output only if it fails.
task() {
    label=$1
    shift
    [ ! -t 1 ] || printf '    %s' "$label"
    if "$@" >"$work/log" 2>&1; then
        [ ! -t 1 ] || printf '\r'
        printf ' ✅ %s\n' "$label"
    else
        [ ! -t 1 ] || printf '\r'
        printf ' 💥 %s\n' "$label"
        fail "$(cat "$work/log")"
    fi
}

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --connect-timeout 15 -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        echo "curl or wget is needed"
        return 1
    fi || {
        echo "could not download $1"
        return 1
    }
}

download() {
    fetch "$url" "$work/$archive" && fetch "$url.sha256" "$work/$archive.sha256"
}

verify() {
    want=$(cut -d' ' -f1 "$work/$archive.sha256")
    if command -v sha256sum >/dev/null 2>&1; then
        got=$(sha256sum "$work/$archive" | cut -d' ' -f1)
    elif command -v openssl >/dev/null 2>&1; then
        got=$(openssl dgst -sha256 "$work/$archive" | sed 's/.* //')
    else
        echo "sha256sum or openssl is needed to check the download"
        return 1
    fi
    if [ "${#want}" -ne 64 ] || [ "$want" != "$got" ]; then
        echo "the download is damaged: its SHA-256 is $got, not $want"
        return 1
    fi
}

# Replaces an older drain in one step, even while it runs.
install_binary() {
    tar -xzf "$work/$archive" -C "$work" &&
        mkdir -p "$dir" &&
        cp "$work/$name/drain" "$staged" &&
        chmod 755 "$staged" &&
        "$staged" --version &&
        mv -f "$staged" "$dir/drain"
}

main() {
    printf ' 👋 Welcome to the drain installer!\n\n'

    [ "$(uname -s)" = Linux ] ||
        fail "there are binaries for Linux only. Elsewhere, try: cargo install drain-cli"
    case $(uname -m) in
    x86_64 | amd64) target=x86_64-unknown-linux-musl ;;
    aarch64 | arm64) target=aarch64-unknown-linux-musl ;;
    *) fail "there is no binary for $(uname -m). Try: cargo install drain-cli" ;;
    esac

    if [ -n "${DRAIN_INSTALL_DIR:-}" ]; then
        dir=$DRAIN_INSTALL_DIR
    elif [ "$(id -u)" = 0 ]; then
        dir=/usr/local/bin
    else
        dir=${HOME:?}/.local/bin
    fi

    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    work=$(mktemp -d) || fail "could not create a temporary directory"

    version=${DRAIN_VERSION:-}
    if [ -z "$version" ]; then
        task "Looking for the latest version" fetch "$base/dl/latest" "$work/latest"
        version=$(cat "$work/latest")
    fi
    version=${version#v}
    case $version in
    '' | *[!0-9A-Za-z.+-]*) fail "\"$version\" is not a version" ;;
    esac

    name=drain-$version-$target
    archive=$name.tar.gz
    url=$base/dl/v$version/$archive
    staged=$dir/.drain-install.$$

    task "Downloading drain $version" download
    task "Checking its SHA-256" verify
    task "Installing to $dir" install_binary

    printf '\n 🥳 drain %s is installed. Try: drain --help\n' "$version"
    found=$(command -v drain 2>/dev/null || true)
    if [ -z "$found" ]; then
        printf '\n    %s is not in your PATH. Add it with:\n' "$dir"
        printf "      echo 'export PATH=\"%s:\$PATH\"' >> ~/.profile\n" "$dir"
    elif [ "$found" != "$dir/drain" ]; then
        printf '\n    Note: "drain" currently runs %s, which comes first in your PATH.\n' "$found"
    fi
}

# Called on the last line, so that an incomplete download does nothing.
main
