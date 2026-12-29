#!/usr/bin/env bash
# Runs `cargo clippy --no-deps --all-targets -- -D warnings` across the whole workspace.
# Extra cargo arguments pass through; rust/clippy arguments go after `--`.
# Usage: scripts/clippy.sh [cargo args...] [-- clippy args...]
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd "$ROOT"

cargo_args=()
rustc_args=()
in_rustc=0

while [ "$#" -gt 0 ]; do
  if [ "$in_rustc" -eq 1 ]; then
    rustc_args+=("$1")
    shift
    continue
  fi
  case "$1" in
    -h|--help)
      sed -n '2,4s/^# \{0,1\}//p' "$ROOT/scripts/clippy.sh"
      exit 0
      ;;
    --)
      in_rustc=1
      shift
      ;;
    *)
      cargo_args+=("$1")
      shift
      ;;
  esac
done

cargo clippy --no-deps --all-targets --workspace ${cargo_args[@]+"${cargo_args[@]}"} -- -D warnings ${rustc_args[@]+"${rustc_args[@]}"}
echo "clippy: ok"
