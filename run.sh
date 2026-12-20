#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

BIN="./target/release/lazeriq"
if [[ ! -x "${BIN}" ]]; then
  echo "Release binary not found; building LAZERIQ..."
  cargo build --release
fi

exec "${BIN}" "$@"
