#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
ROOT_DIR="$(pwd)"

echo "[1/3] Building LAZERIQ native Rust backend (release)..."
cargo build --release

echo "[2/3] Building RealmBridge (.NET 10)..."
(cd realm_bridge && dotnet build -c Release)

echo "[3/3] Installing desktop application launcher..."
APP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "${APP_DIR}"
cat > "${APP_DIR}/lazeriq.desktop" <<EOF
[Desktop Entry]
Type=Application
Version=1.0
Name=LAZERIQ
Comment=osu!lazer Coach & Real-Time Analytics
Exec="${ROOT_DIR}/target/release/lazeriq"
Path=${ROOT_DIR}
Icon=${ROOT_DIR}/frontend/logo.png
Terminal=false
Categories=Game;Utility;
StartupNotify=false
EOF

echo "Done! Launch LAZERIQ from your application menu or run:"
echo "  ./run.sh"
