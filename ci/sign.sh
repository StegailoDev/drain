#!/usr/bin/env bash
# Signs a file for `drain update`. Needs OpenSSL 3.
#
#   ci/sign.sh public KEY     prints the public key in hexadecimal
#   ci/sign.sh sign KEY FILE  writes FILE.sig, if drain knows the key
set -euo pipefail
public() { openssl pkey -in "$1" -pubout -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n'; }

case $1 in
public) public "$2" && echo ;;
sign)
    keys=$(dirname "$0")/../crates/cli/release-keys.txt
    grep -qx "$(public "$2")" "${RELEASE_KEYS:-$keys}" ||
        { echo "crates/cli/release-keys.txt does not have the public key" >&2 && exit 1; }
    openssl pkeyutl -sign -rawin -inkey "$2" -in "$3" -out "$3.sig"
    ;;
*) echo "unknown command $1" >&2 && exit 2 ;;
esac
