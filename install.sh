#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

echo "[1/3] Creating Python virtual environment..."
python3 -m venv .venv
.venv/bin/pip install --upgrade pip -q
.venv/bin/pip install -r requirements.txt

echo "[2/3] Building RealmBridge (.NET)..."
(cd realm_bridge && dotnet build -c Release)

echo "[3/3] Done! Start LAZERIQ with:"
echo "  ./run.sh"
echo "Then open http://127.0.0.1:8765 in your browser."
