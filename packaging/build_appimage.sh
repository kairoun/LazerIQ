#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="${1:-dev}"
ARCH="x86_64"

BUILD_DIR="${ROOT_DIR}/build/appimage"
APPDIR="${BUILD_DIR}/LAZERIQ.AppDir"
CACHE_DIR="${ROOT_DIR}/build/cache"
DIST_DIR="${ROOT_DIR}/dist"

# Pinned relocatable standalone Python 3.12 (astral-sh/python-build-standalone)
PY_TAG="20250212"
PY_TAR="cpython-3.12.9+${PY_TAG}-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz"
PY_URL="https://github.com/astral-sh/python-build-standalone/releases/download/${PY_TAG}/${PY_TAR}"

APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"

echo "==> Building LAZERIQ AppImage (${VERSION})"
rm -rf "${APPDIR}"
mkdir -p "${APPDIR}/usr/share/lazeriq" "${APPDIR}/usr/lib/realm_bridge" "${CACHE_DIR}" "${DIST_DIR}"

# 1. Fetch & unpack standalone relocatable Python
if [[ ! -f "${CACHE_DIR}/${PY_TAR}" ]]; then
  echo "==> Downloading standalone Python (${PY_TAR})..."
  curl -fL --retry 3 -o "${CACHE_DIR}/${PY_TAR}" "${PY_URL}"
fi

echo "==> Extracting Python into AppDir..."
tar -xzf "${CACHE_DIR}/${PY_TAR}" -C "${APPDIR}/usr"
PY_BIN="${APPDIR}/usr/python/bin/python3"

# 2. Install runtime Python dependencies cleanly (no pytest/dev bloat)
echo "==> Installing Python runtime dependencies..."
"${PY_BIN}" -m pip install --no-cache-dir --upgrade pip -q
"${PY_BIN}" -m pip install --no-cache-dir \
  "fastapi>=0.115.0" \
  "uvicorn[standard]>=0.32.0" \
  "websockets>=14.0" \
  "numpy>=2.0.0" \
  "rosu-pp-py>=4.0.0" \
  "pystray>=0.19.5" \
  "pillow>=10.0.0" \
  "dbus-next>=0.2.3"

# Trim caches & test suites inside bundled Python to keep AppImage lean
find "${APPDIR}/usr/python" -type d -name "__pycache__" -exec rm -rf {} + 2>/dev/null || true
rm -rf "${APPDIR}/usr/python/lib/python3.12/test" "${APPDIR}/usr/python/lib/python3.12/idlelib" "${APPDIR}/usr/python/lib/python3.12/tkinter"

# 3. Publish self-contained RealmBridge (.NET linux-x64, zero .NET runtime required on target machine)
echo "==> Publishing self-contained RealmBridge (linux-x64)..."
(
  cd "${ROOT_DIR}/realm_bridge"
  dotnet publish -c Release -r linux-x64 --self-contained true \
    -o "${APPDIR}/usr/lib/realm_bridge" \
    /p:DebugType=None /p:DebugSymbols=false
)
chmod +x "${APPDIR}/usr/lib/realm_bridge/RealmBridge"

# 4. Copy LAZERIQ application code, frontend assets & locales
echo "==> Copying backend, frontend & locales..."
cp -a "${ROOT_DIR}/backend" "${APPDIR}/usr/share/lazeriq/"
cp -a "${ROOT_DIR}/frontend" "${APPDIR}/usr/share/lazeriq/"
cp -a "${ROOT_DIR}/locales" "${APPDIR}/usr/share/lazeriq/"
printf '%s\n' "${VERSION}" > "${APPDIR}/usr/share/lazeriq/VERSION"
find "${APPDIR}/usr/share/lazeriq" -type d -name "__pycache__" -exec rm -rf {} + 2>/dev/null || true

# 5. Desktop entry, icon & AppRun launcher
cp "${ROOT_DIR}/packaging/lazeriq.desktop" "${APPDIR}/lazeriq.desktop"
cp "${ROOT_DIR}/frontend/logo.svg" "${APPDIR}/lazeriq.svg"
ln -sf "lazeriq.svg" "${APPDIR}/.DirIcon"
mkdir -p "${APPDIR}/usr/share/icons/hicolor/scalable/apps"
cp "${ROOT_DIR}/frontend/logo.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/lazeriq.svg"
cp "${ROOT_DIR}/packaging/AppRun" "${APPDIR}/AppRun"
chmod +x "${APPDIR}/AppRun"
chmod -R a+rX "${APPDIR}"

# 6. Fetch appimagetool and package AppImage (works without FUSE via --appimage-extract-and-run)
if [[ ! -x "${CACHE_DIR}/appimagetool-x86_64.AppImage" ]]; then
  echo "==> Downloading appimagetool..."
  curl -fL --retry 3 -o "${CACHE_DIR}/appimagetool-x86_64.AppImage" "${APPIMAGETOOL_URL}"
  chmod +x "${CACHE_DIR}/appimagetool-x86_64.AppImage"
fi

OUT_NAME="LAZERIQ-${VERSION}-${ARCH}.AppImage"
OUT_PATH="${DIST_DIR}/${OUT_NAME}"
rm -f "${OUT_PATH}"

echo "==> Packaging ${OUT_NAME}..."
ARCH="${ARCH}" "${CACHE_DIR}/appimagetool-x86_64.AppImage" --appimage-extract-and-run "${APPDIR}" "${OUT_PATH}"
chmod +x "${OUT_PATH}"

(cd "${DIST_DIR}" && sha256sum "${OUT_NAME}" > SHA256SUMS.txt)

echo "==> Built successfully:"
ls -lh "${OUT_PATH}" "${DIST_DIR}/SHA256SUMS.txt"
