#!/usr/bin/env bash
# Builds the Docker image for this kind of computer: ci/image.sh DRAIN TAG
# DRAIN is a static drain, or a release archive with one.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
context=$(mktemp -d)
trap 'rm -rf "$context"' EXIT
case $1 in
*.tar.gz) tar -xzf "$1" -C "$context" --strip-components 1 ;;
*) cp "$1" "$context/drain" ;;
esac
docker build --pull -f "$root/Dockerfile" -t "$2" "$context"
