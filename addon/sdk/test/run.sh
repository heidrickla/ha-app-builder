#!/usr/bin/env bash
# Runs the whole SDK suite in headless Chromium through the harness crate (WSL Debian or Linux).
# Exit 0 only if every check passes. Results and screenshots go to addon/sdk/test/out.
#   bash addon/sdk/test/run.sh                 tests and screenshots
#   bash addon/sdk/test/run.sh --write-widgets regenerate addon/sdk/widgets.json from the runtime schema, then test
set -eu
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec cargo run --quiet --manifest-path "$HERE/../../Cargo.toml" -p harness --bin harness-suite -- --root "$HERE/../../.." --out "$HERE/out" "$@"
