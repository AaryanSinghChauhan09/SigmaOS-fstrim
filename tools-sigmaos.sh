#!/usr/bin/env bash
# SigmaOS component interconnect — fstrim
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$DIR/target/release/sigmaos-fstrim"

case "${1:-}" in
  build)  cargo build --release --manifest-path "$DIR/Cargo.toml" ;;
  test)   cargo test --manifest-path "$DIR/Cargo.toml" ;;
  run)    shift; exec "$BIN" "$@" ;;
  check)  cargo clippy --manifest-path "$DIR/Cargo.toml" -- -D warnings ;;
  *) echo "usage: $0 {build|test|run|check} [args]" >&2; exit 2 ;;
esac
