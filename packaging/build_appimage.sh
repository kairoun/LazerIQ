#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="${1:-dev}"
ARCH="x86_64"

BUILD_DIR="${ROOT_DIR}/build/appimage"
APPDIR="${BUILD_DIR}/LAZERIQ.AppDir"
CACHE_DIR="${ROOT_DIR}/build/cache"
DIST_DIR="${ROOT_DIR}/dist"

APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"

echo "==> Building native Rust LAZERIQ AppImage (${VERSION})"
rm -rf "${APPDIR}"
mkdir -p \
  "${APPDIR}/usr/bin" \
  "${APPDIR}/usr/share/lazeriq" \
  "${APPDIR}/usr/lib/realm_bridge" \
  "${CACHE_DIR}" \
  "${DIST_DIR}"

# 1. Build native Rust release binary (frontend/ and locales/ are embedded via rust-embed)
echo "==> Compiling LAZERIQ Rust release binary..."
(
  cd "${ROOT_DIR}"
  LAZERIQ_BUILD_VERSION="${VERSION}" cargo build --release
)
cp "${ROOT_DIR}/target/release/lazeriq" "${APPDIR}/usr/bin/lazeriq"
chmod +x "${APPDIR}/usr/bin/lazeriq"

# 2. Publish self-contained RealmBridge (.NET linux-x64, zero .NET runtime required on target machine)
echo "==> Publishing self-contained RealmBridge (linux-x64)..."
(
  cd "${ROOT_DIR}/realm_bridge"
  dotnet publish -c Release -r linux-x64 --self-contained true \
    -o "${APPDIR}/usr/lib/realm_bridge" \
    /p:DebugType=None /p:DebugSymbols=false
)
chmod +x "${APPDIR}/usr/lib/realm_bridge/RealmBridge"

# 3. Copy VERSION & icon metadata (frontend/locales are already compiled into the binary)
printf '%s\n' "${VERSION}" > "${APPDIR}/usr/share/lazeriq/VERSION"
if [[ -f "${ROOT_DIR}/frontend/logo.png" ]]; then
  mkdir -p "${APPDIR}/usr/share/lazeriq/frontend"
  cp "${ROOT_DIR}/frontend/logo.png" "${APPDIR}/usr/share/lazeriq/frontend/logo.png"
fi

# 4. Desktop entry, icon & AppRun launcher
cp "${ROOT_DIR}/packaging/lazeriq.desktop" "${APPDIR}/lazeriq.desktop"
cp "${ROOT_DIR}/frontend/logo.svg" "${APPDIR}/lazeriq.svg"
ln -sf "lazeriq.svg" "${APPDIR}/.DirIcon"
mkdir -p "${APPDIR}/usr/share/icons/hicolor/scalable/apps"
cp "${ROOT_DIR}/frontend/logo.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/lazeriq.svg"
cp "${ROOT_DIR}/packaging/AppRun" "${APPDIR}/AppRun"
chmod +x "${APPDIR}/AppRun"
chmod -R a+rX "${APPDIR}"

# 5. Fetch appimagetool and package AppImage (works without FUSE via --appimage-extract-and-run)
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
