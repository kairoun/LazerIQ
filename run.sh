#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

BIN="./target/release/lazeriq"
NEED_BUILD=0
if [[ ! -x "${BIN}" ]]; then
  NEED_BUILD=1
elif [[ -n "$(find src Cargo.toml Cargo.lock -newer "${BIN}" -print -quit 2>/dev/null || true)" ]]; then
  NEED_BUILD=1
fi

if [[ "${NEED_BUILD}" -eq 1 ]]; then
  echo "Building updated LAZERIQ release binary..."
  cargo build --release
fi

exec "${BIN}" "$@"
