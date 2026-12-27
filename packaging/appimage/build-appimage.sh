#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ARCH="${ARCH:-$(uname -m)}"
case "${ARCH}" in
  x86_64|aarch64) ;;
  *) echo "ERROR: unsupported ARCH='${ARCH}' (expected x86_64 or aarch64)" >&2; exit 1 ;;
esac

TOOLING_DIR="${ROOT_DIR}/.tooling"
PODMAN_ROOT="${PODMAN_ROOT:-${TOOLING_DIR}/podman-root}"
PODMAN_RUN="${PODMAN_RUN:-${TOOLING_DIR}/podman-run}"
if (( ${#PODMAN_RUN} > 50 )); then
  PODMAN_RUN="/tmp/rb-pr-$(id -u)"
  echo "INFO: PODMAN_RUN exceeded Podman's 50-char limit; using ${PODMAN_RUN}"
fi
CARGO_DIR="${TOOLING_DIR}/cargo"
RUSTUP_DIR="${TOOLING_DIR}/rustup"
APPDIR="${ROOT_DIR}/packaging/appimage/AppDir"
DIST_DIR="${ROOT_DIR}/dist"
IMAGE_TAG="localhost/rustbooth-builder:bookworm-${ARCH}"
APPIMAGETOOL="${TOOLING_DIR}/appimagetool-${ARCH}.AppImage"
APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${ARCH}.AppImage"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${ROOT_DIR}/Cargo.toml")"

mkdir -p "${PODMAN_ROOT}" "${PODMAN_RUN}" "${CARGO_DIR}" "${RUSTUP_DIR}" "${TOOLING_DIR}/home" "${TOOLING_DIR}/tmp" "${DIST_DIR}"

PODMAN=(podman --root "${PODMAN_ROOT}" --runroot "${PODMAN_RUN}")
if [[ -n "${PODMAN_CGROUP_MANAGER:-}" ]]; then
  PODMAN+=(--cgroup-manager "${PODMAN_CGROUP_MANAGER}")
fi
RUN_ARGS=(
  --rm
  --security-opt label=disable
  --userns=keep-id
  -v "${ROOT_DIR}:/workspace"
  -e HOME=/workspace/.tooling/home
  -e CARGO_HOME=/workspace/.tooling/cargo
  -e RUSTUP_HOME=/workspace/.tooling/rustup
  -e CARGO_TERM_COLOR=always
)

if ! "${PODMAN[@]}" image exists "${IMAGE_TAG}"; then
  echo "[1/6] Building Debian Bookworm (${ARCH}, glibc 2.36) builder image in project .tooling/..."
  TMPDIR="${TOOLING_DIR}/tmp" "${PODMAN[@]}" build \
    -t "${IMAGE_TAG}" \
    -f "${ROOT_DIR}/packaging/appimage/Containerfile" \
    "${ROOT_DIR}/packaging/appimage"
else
  echo "[1/6] Reusing cached builder image ${IMAGE_TAG}"
fi

echo "[2/6] Ensuring project-local Rust toolchain exists under .tooling/..."
if [[ ! -s "${RUSTUP_DIR}/settings.toml" ]] || [[ ! -x "${CARGO_DIR}/bin/rustc" ]]; then
  TMPDIR="${TOOLING_DIR}/tmp" "${PODMAN[@]}" run "${RUN_ARGS[@]}" \
    "${IMAGE_TAG}" \
    bash -lc 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --no-modify-path --default-toolchain stable --profile minimal'
fi

echo "[3/6] Ensuring pinned embedded RVM FP16 model exists..."
"${ROOT_DIR}/scripts/download-models.sh"

echo "[4/6] Running unit tests and release build inside Debian Bookworm container..."
TMPDIR="${TOOLING_DIR}/tmp" "${PODMAN[@]}" run "${RUN_ARGS[@]}" \
  "${IMAGE_TAG}" \
  bash -c 'export PATH="/workspace/.tooling/cargo/bin:${PATH}"; cargo test --workspace --locked && cargo build --release --workspace --locked'

echo "[5/6] Assembling AppDir (${ARCH}, v${VERSION})..."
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
ln -sf "rustbooth.png" "${APPDIR}/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/usr/bin/env sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/rustbooth" "$@"
EOF
chmod 755 "${APPDIR}/AppRun"

echo "--- Dynamic libraries linked by rustbooth (host-provided by design) ---"
ldd "${APPDIR}/usr/bin/rustbooth"

echo "[6/6] Packaging & validating RustBooth-${ARCH}.AppImage..."
if [[ ! -x "${APPIMAGETOOL}" ]]; then
  curl -fsSL -o "${APPIMAGETOOL}" "${APPIMAGETOOL_URL}"
  chmod 755 "${APPIMAGETOOL}"
fi

OUT_IMG="${DIST_DIR}/RustBooth-${ARCH}.AppImage"
rm -f "${OUT_IMG}" "${OUT_IMG}.sha256"
ARCH="${ARCH}" "${APPIMAGETOOL}" --appimage-extract-and-run "${APPDIR}" "${OUT_IMG}"
chmod 755 "${OUT_IMG}"
(cd "${DIST_DIR}" && sha256sum "$(basename "${OUT_IMG}")" > "$(basename "${OUT_IMG}").sha256")

"${ROOT_DIR}/scripts/test-appimage.sh" "${OUT_IMG}" "${APPDIR}" "${ARCH}"
ls -lh "${OUT_IMG}" "${OUT_IMG}.sha256"
