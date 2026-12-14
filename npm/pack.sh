#!/bin/sh
# Stage only four release executables and reviewed package files.
set -eu
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd)
src=${1:?pass a directory of release binaries}
out=${2:-"$root/target/npm"}
mkdir -p "$out"
out=$(cd "$out" && pwd)
version=$(node -p 'require(process.argv[1]).version' "$root/npm/package.json")
grep -Fxq "version = \"$version\"" "$root/Cargo.toml"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp "$root/npm/package.json" "$root/npm/README.md" "$root/LICENSE" "$stage/"
mkdir "$stage/bin"
install -m 755 "$root/npm/run" "$stage/bin/run"
for target in darwin-arm64 darwin-x64 linux-arm64 linux-x64; do
    bin="$src/$target/totemcli"
    test -x "$bin" && test ! -L "$bin" || exit 1
    LC_ALL=C grep -aFq "totemcli $version" "$bin" || { echo "Wrong build for $target" >&2; exit 1; }
    mkdir "$stage/bin/$target"
    install -m 755 "$bin" "$stage/bin/$target/totemcli"
done
(cd "$stage" && npm pack --ignore-scripts --pack-destination "$out")
