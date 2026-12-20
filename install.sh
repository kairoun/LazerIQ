#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

echo "[1/2] Building LAZERIQ native Rust backend (release)..."
cargo build --release

echo "[2/2] Building RealmBridge (.NET 10)..."
(cd realm_bridge && dotnet build -c Release)

echo "Done! Start LAZERIQ with:"
echo "  ./run.sh"
