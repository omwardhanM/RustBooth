#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ARCH="${ARCH:-$(uname -m)}"
case "${ARCH}" in
  x86_64|aarch64) ;;
  *) echo "ERROR: unsupported ARCH='${ARCH}' (expected x86_64 or aarch64)" >&2; exit 1 ;;
esac

TOOLING_DIR="${ROOT_DIR}/.tooling"
APPDIR="${APPDIR:-${ROOT_DIR}/packaging/appimage/AppDir}"
OUT_DIR="${OUT_DIR:-${ROOT_DIR}/dist}"
APPIMAGETOOL="${APPIMAGETOOL:-${TOOLING_DIR}/appimagetool-${ARCH}.AppImage}"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage"
MAX_GLIBC="${MAX_GLIBC:-2.39}"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${ROOT_DIR}/Cargo.toml")"

# Prefer project-local cargo/rustup/sysroot if present without modifying global tooling.
if [[ -f "${TOOLING_DIR}/env.sh" ]]; then
  # shellcheck disable=SC1091
  source "${TOOLING_DIR}/env.sh"
elif [[ -x "${TOOLING_DIR}/cargo/bin/cargo" ]]; then
  export CARGO_HOME="${CARGO_HOME:-${TOOLING_DIR}/cargo}"
  export RUSTUP_HOME="${RUSTUP_HOME:-${TOOLING_DIR}/rustup}"
  export PATH="${TOOLING_DIR}/cargo/bin:${PATH}"
fi

mkdir -p "${OUT_DIR}" "$(dirname "${APPIMAGETOOL}")"

if [[ "${SKIP_BUILD:-0}" != "1" ]]; then
  echo "[1/4] Ensuring pinned embedded RVM FP16 model exists..."
  "${ROOT_DIR}/scripts/download-models.sh"

  echo "[2/4] Running workspace tests and release build (${ARCH})..."
  cargo test --workspace --locked
  cargo build --release --workspace --locked
fi

echo "[3/4] Assembling AppDir (${ARCH}, v${VERSION})..."
rm -rf "${APPDIR}"
mkdir -p \
  "${APPDIR}/usr/bin" \
  "${APPDIR}/usr/share/applications" \
  "${APPDIR}/usr/share/metainfo" \
  "${APPDIR}/usr/share/icons/hicolor/scalable/apps" \
  "${APPDIR}/usr/share/icons/hicolor/512x512/apps" \
  "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
  "${APPDIR}/usr/share/icons/hicolor/128x128/apps" \
  "${APPDIR}/usr/share/icons/hicolor/64x64/apps"

cp "${ROOT_DIR}/target/release/rustbooth" "${APPDIR}/usr/bin/rustbooth"
chmod 755 "${APPDIR}/usr/bin/rustbooth"

# Inject X-AppImage-Version cleanly into packaged desktop file without mutating source asset.
sed '/^X-AppImage-Version=/d' "${ROOT_DIR}/assets/rustbooth.desktop" > "${APPDIR}/rustbooth.desktop"
printf 'X-AppImage-Version=%s\n' "${VERSION}" >> "${APPDIR}/rustbooth.desktop"
cp "${APPDIR}/rustbooth.desktop" "${APPDIR}/usr/share/applications/rustbooth.desktop"
cp "${ROOT_DIR}/assets/rustbooth.appdata.xml" "${APPDIR}/usr/share/metainfo/io.github.omwardhanm.rustbooth.appdata.xml"

cp "${ROOT_DIR}/assets/icons/rustbooth.svg" "${APPDIR}/rustbooth.svg"
cp "${ROOT_DIR}/assets/icons/rustbooth.svg" "${APPDIR}/usr/share/icons/hicolor/scalable/apps/rustbooth.svg"
cp "${ROOT_DIR}/assets/icons/rustbooth.png" "${APPDIR}/rustbooth.png"
cp "${ROOT_DIR}/assets/icons/rustbooth.png" "${APPDIR}/usr/share/icons/hicolor/512x512/apps/rustbooth.png"
cp "${ROOT_DIR}/assets/icons/rustbooth-256.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/rustbooth.png"
cp "${ROOT_DIR}/assets/icons/rustbooth-128.png" "${APPDIR}/usr/share/icons/hicolor/128x128/apps/rustbooth.png"
cp "${ROOT_DIR}/assets/icons/rustbooth-64.png" "${APPDIR}/usr/share/icons/hicolor/64x64/apps/rustbooth.png"
ln -sf "rustbooth.png" "$APPDIR/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/rustbooth" "$@"
EOF
chmod 755 "${APPDIR}/AppRun"

echo "--- Dynamic libraries linked by rustbooth (host-provided by design) ---"
ldd "${APPDIR}/usr/bin/rustbooth"

echo "[4/4] Packaging & validating RustBooth-${ARCH}.AppImage..."
if [[ ! -x "${APPIMAGETOOL}" ]]; then
  curl -fsSL -o "${APPIMAGETOOL}" "${APPIMAGETOOL_URL}"
  chmod 755 "${APPIMAGETOOL}"
fi

OUT_IMG="${OUT_DIR}/RustBooth-${ARCH}.AppImage"
rm -f "${OUT_IMG}" "${OUT_IMG}.sha256"
ARCH="${ARCH}" "${APPIMAGETOOL}" --appimage-extract-and-run "${APPDIR}" "${OUT_IMG}"
chmod 755 "${OUT_IMG}"
(cd "${OUT_DIR}" && sha256sum "$(basename "${OUT_IMG}")" > "$(basename "${OUT_IMG}").sha256")

env -u LD_LIBRARY_PATH MAX_GLIBC="${MAX_GLIBC}" "${ROOT_DIR}/scripts/test-appimage.sh" "${OUT_IMG}" "${APPDIR}" "${ARCH}"
ls -lh "${OUT_IMG}" "${OUT_IMG}.sha256"
