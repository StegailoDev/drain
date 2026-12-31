#!/usr/bin/env bash
# Builds one release archive into dist/.
#
#   ci/package.sh cli TARGET    the drain command
#   ci/package.sh c TARGET      the C library: header, shared and static
set -euo pipefail
cd "$(dirname "$0")/.."

kind=$1
target=$2
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
out=${CARGO_TARGET_DIR:-target}/$target

case $kind in
cli)
    name=drain-$version-$target
    cargo build --locked --release --target "$target" -p drain-cli
    ;;
c)
    name=libdrain-$version-$target
    cargo build --locked --profile release-ffi --target "$target" -p drain-ffi
    ;;
*)
    echo "unknown kind $kind" >&2
    exit 2
    ;;
esac

dir=dist/$name
rm -rf "$dir"
mkdir -p "$dir"
cp LICENSE CHANGELOG.md "$dir/"
python3 ci/licenses.py "$target" >"$dir/THIRD-PARTY-LICENSES.txt"

if [ "$kind" = cli ]; then
    cp README.md "$out/release/drain" "$dir/"
else
    mkdir "$dir/include" "$dir/lib"
    cp crates/ffi/include/drain.h "$dir/include/"
    cp docs/c.md crates/ffi/examples/backup.c "$dir/"
    cp "$out/release-ffi/libdrain_c.so" "$out/release-ffi/libdrain_c.a" "$dir/lib/"
fi

tar -czf "dist/$name.tar.gz" -C dist "$name"
ls -l "dist/$name.tar.gz"
