#!/bin/sh
# Fetches axe-core for the harness tests and checks the tarball against the pinned SHA-256,
# the same pin as the Dockerfile and crates/harness/src/assets.rs. Writes axe.min.js to
# the directory given as $1 (default sdk/test/.axe next to this script).
set -eu
VERSION=4.14.0
SHA256=2277b0a3ef47af9b52497faa3e71598e86e0a0e5e6eb295207a5657ede4709af
URL="https://registry.npmjs.org/axe-core/-/axe-core-${VERSION}.tgz"
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here/.axe}
mkdir -p "$out"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fsSL "$URL" -o "$tmp/axe.tgz"
got=$(sha256sum "$tmp/axe.tgz" | cut -d' ' -f1)
if [ "$got" != "$SHA256" ]; then
  echo "axe-core tarball SHA-256 is $got, expected $SHA256" >&2
  exit 1
fi
tar -xzf "$tmp/axe.tgz" -C "$tmp" package/axe.min.js
cp "$tmp/package/axe.min.js" "$out/axe.min.js"
echo "axe-core $VERSION written to $out/axe.min.js"
