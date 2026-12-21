#!/bin/sh
# Stage the exact four release binaries into one self-contained npm tarball.
set -eu
ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
ASSETS=${1:?usage: npm/pack.sh ASSET_DIRECTORY OUTPUT_DIRECTORY}
OUTPUT=${2:?usage: npm/pack.sh ASSET_DIRECTORY OUTPUT_DIRECTORY}
mkdir -p "$OUTPUT"
OUTPUT=$(CDPATH='' cd -- "$OUTPUT" && pwd)
STAGE=$(mktemp -d)
trap 'rm -rf -- "$STAGE"' EXIT
mkdir -p "$STAGE/bin" "$STAGE/native"
cp "$ROOT/npm/package.json" "$ROOT/npm/platform.js" "$ROOT/npm/install.js" "$ROOT/README.md" "$ROOT/LICENSE" "$STAGE/"
install -m 755 "$ROOT/npm/bin/llmtop.js" "$STAGE/bin/llmtop.js"
for target in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-apple-darwin aarch64-apple-darwin; do
    test -s "$ASSETS/llmtop-$target"
    install -m 755 "$ASSETS/llmtop-$target" "$STAGE/native/llmtop-$target"
done
cd "$STAGE"
npm pack --ignore-scripts --pack-destination "$OUTPUT"
