#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
ROOT_DIR="$(pwd)"

if ! pkg-config --exists webkit2gtk-4.1 gtk+-3.0 2>/dev/null; then
  echo "ERROR: Native desktop window requires GTK 3 and WebKitGTK 4.1 development libraries." >&2
  echo "Install them for your distro:" >&2
  echo "  Arch Linux:    sudo pacman -S webkit2gtk-4.1 gtk3" >&2
  echo "  Ubuntu/Debian: sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev" >&2
  echo "  Fedora:        sudo dnf install webkit2gtk4.1-devel gtk3-devel" >&2
  exit 1
fi

echo "[1/3] Building LAZERIQ native Rust desktop app (release)..."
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
GenericName=osu!lazer Coach
Comment=osu!lazer Coach & Real-Time Analytics
Exec="${ROOT_DIR}/target/release/lazeriq"
Path=${ROOT_DIR}
Icon=${ROOT_DIR}/frontend/logo.png
Terminal=false
Categories=Game;Utility;
StartupNotify=true
StartupWMClass=lazeriq
EOF

echo "Done! Launch LAZERIQ from your application menu or run:"
echo "  ./run.sh"
