#!/usr/bin/env bash
# Makes the key that releases are signed with: ci/release-key.sh FILE
#
# The private key goes into FILE, which has to be outside of the repository, and into the
# secret RELEASE_KEY of the repository on GitHub. The public one is added to
# crates/cli/release-keys.txt. Needs OpenSSL 3 and gh.
#
# Keep FILE: GitHub does not give it back, and programs that are installed only accept
# releases with a signature by a key that they know.
set -euo pipefail
file=$(realpath -m "$1")
cd "$(dirname "$0")/.."
case $file in "$PWD"/*) echo "$file is in the repository" >&2 && exit 2 ;; esac
[ ! -e "$file" ] || { echo "$file exists already" >&2 && exit 1; }

(umask 077 && openssl genpkey -algorithm ed25519 -out "$file")
ci/sign.sh public "$file" >>crates/cli/release-keys.txt
gh secret set RELEASE_KEY <"$file"
echo "Now commit crates/cli/release-keys.txt, and keep $file in a safe place."
