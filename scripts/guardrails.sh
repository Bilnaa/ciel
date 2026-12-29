#!/usr/bin/env bash
# Cheap repository guardrails for hermes-desk: formatting first (instant), then clippy with
# warnings denied. Nothing here builds a bundle or touches the network beyond crates.io.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"

cargo fmt --all --check
echo "fmt: ok"
bash scripts/clippy.sh "$@"
echo "guardrails: ok"
