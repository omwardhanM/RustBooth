#!/usr/bin/env bash
set -euo pipefail

# Strict AppImage validation adapted from AppImage/appimage.github.io
# (appdir-lint.sh, check-libc.sh, worker.sh) and rustyardorg/rustyard (size & startup budgets).
#
# Usage: scripts/test-appimage.sh <APPIMAGE> <APPDIR> <ARCH: x86_64|aarch64>
# Env overrides:
#   MAX_GLIBC=2.36         Max allowed undefined GLIBC symbol version (set higher on non-Bookworm CI)
#   MAX_BIN_MIB=55         Max uncompressed binary size budget (MiB)
#   MAX_APPIMAGE_MIB=25    Max compressed AppImage size budget (MiB)
#   MAX_COLDSTART_MS=150   Max mean `--version` latency (ms)
#   SKIP_PERF=1            Skip cold-start latency budget
#   REQUIRE_APPSTREAM=1    Fail if appstreamcli is missing
#   REQUIRE_XVFB=1         Fail if xvfb-run/xprop are missing
#   REQUIRE_PIPEWIRE=1     Fail if --smoke-test cannot connect to PipeWire

APPIMAGE="$(readlink -f "${1:?AppImage path required}")"
APPDIR="$(readlink -f "${2:?AppDir path required}")"
ARCH="${3:-$(uname -m)}"
MAX_GLIBC="${MAX_GLIBC:-2.36}"
MAX_BIN_MIB="${MAX_BIN_MIB:-55}"
MAX_APPIMAGE_MIB="${MAX_APPIMAGE_MIB:-25}"
MAX_COLDSTART_MS="${MAX_COLDSTART_MS:-150}"

fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "PASS: $*"; }
warn() { echo "WARN: $*" >&2; }

[[ -f "${APPIMAGE}" ]] || fail "AppImage missing: ${APPIMAGE}"
[[ -x "${APPIMAGE}" ]] || fail "AppImage not executable: ${APPIMAGE}"
[[ -d "${APPDIR}" ]] || fail "AppDir missing: ${APPDIR}"

# 1. AppImage Type 2 magic bytes ("AI\x02" at offset 8)
MAGIC="$(od -An -tx1 -j 8 -N 3 "${APPIMAGE}" | tr -d ' \n')"
[[ "${MAGIC}" == "414902" ]] || fail "Expected AppImage Type 2 magic 414902, got '${MAGIC}'"
pass "AppImage Type 2 magic verified (${MAGIC})"

# 2. ELF architecture check
BIN="${APPDIR}/usr/bin/rustbooth"
[[ -x "${BIN}" ]] || fail "Binary missing or not executable: ${BIN}"
ELF_HDR="$(readelf -h "${BIN}")"
echo "${ELF_HDR}" | grep -q 'ELF64' || fail "Binary is not ELF64"
case "${ARCH}" in
  x86_64)  echo "${ELF_HDR}" | grep -q 'Advanced Micro Devices X86-64' || fail "Expected x86_64 ELF" ;;
  aarch64) echo "${ELF_HDR}" | grep -q 'AArch64' || fail "Expected aarch64 ELF" ;;
  *)       fail "Unsupported arch: ${ARCH}" ;;
esac
pass "ELF64 architecture matches ${ARCH}"

# 3. appdir-lint.sh checks (AppRun, .DirIcon, single .desktop, desktop-file-validate, AppStream, icons)
[[ -x "${APPDIR}/AppRun" ]] || fail "AppRun missing or not executable"
[[ -e "${APPDIR}/.DirIcon" ]] || fail ".DirIcon missing"
DIRICON_REAL="$(readlink -f "${APPDIR}/.DirIcon")"
file -b "${DIRICON_REAL}" | grep -qi 'PNG image data' || fail ".DirIcon must resolve to PNG (got: $(file -b "${DIRICON_REAL}"))"

DESKTOP_COUNT="$(find "${APPDIR}" -maxdepth 1 -name '*.desktop' | wc -l)"
[[ "${DESKTOP_COUNT}" -eq 1 ]] || fail "Expected exactly 1 top-level .desktop file, found ${DESKTOP_COUNT}"
DESKTOP_FILE="$(find "${APPDIR}" -maxdepth 1 -name '*.desktop' | head -n 1)"

command -v desktop-file-validate >/dev/null || fail "desktop-file-validate missing"
desktop-file-validate "${DESKTOP_FILE}" || fail "desktop-file-validate failed on ${DESKTOP_FILE}"

key_count() {
  awk -v key="$1" '
    /^[[:space:]]*\[/ { in_main = ($0 ~ /^[[:space:]]*\[Desktop Entry\][[:space:]]*$/); next }
    in_main { split($0, kv, "="); gsub(/[[:space:]]+$/, "", kv[1]); if (kv[1] == key) n++ }
    END { print n + 0 }' "${DESKTOP_FILE}"
}
[[ "$(key_count Icon)" -eq 1 ]] || fail "Icon key must appear exactly once in [Desktop Entry]"
[[ "$(key_count Categories)" -eq 1 ]] || fail "Categories key must appear exactly once in [Desktop Entry]"
grep -qx 'StartupWMClass=rustbooth' "${DESKTOP_FILE}" || fail "StartupWMClass=rustbooth missing from .desktop"
grep -qx 'Icon=rustbooth' "${DESKTOP_FILE}" || fail "Icon=rustbooth missing from .desktop"
pass "AppDir layout & desktop-file-validate passed"

# Icon lookup completeness (matches appimage.github.io worker.sh order + Gear Lever)
for rel in \
  "usr/share/icons/hicolor/scalable/apps/rustbooth.svg" \
  "usr/share/icons/hicolor/64x64/apps/rustbooth.png" \
  "usr/share/icons/hicolor/128x128/apps/rustbooth.png" \
  "usr/share/icons/hicolor/256x256/apps/rustbooth.png" \
  "usr/share/icons/hicolor/512x512/apps/rustbooth.png"; do
  [[ -s "${APPDIR}/${rel}" ]] || fail "Missing icon: ${rel}"
done
pass "All hicolor icon sizes (scalable, 64, 128, 256, 512) present"

# AppStream validation
APPDATA="$(find "${APPDIR}/usr/share/metainfo" -maxdepth 1 -name '*appdata.xml' 2>/dev/null | head -n 1 || true)"
[[ -n "${APPDATA}" ]] || fail "Missing AppStream *appdata.xml under usr/share/metainfo"
if command -v appstreamcli >/dev/null; then
  appstreamcli validate-tree "${APPDIR}" || fail "appstreamcli validate-tree failed"
  pass "AppStream metadata validated cleanly"
elif [[ "${REQUIRE_APPSTREAM:-0}" == "1" ]]; then
  fail "appstreamcli required but not installed"
else
  warn "Skipping appstreamcli validate-tree (not installed)"
fi

# 4. Forbidden bundled library audit + check-libc.sh undefined GLIBC version check
if find "${APPDIR}" -type f \( \
  -name 'libc.so*' -o -name 'libvulkan*' -o -name 'libGL*.so*' -o -name 'libEGL*.so*' \
  -o -name 'libpipewire*' -o -name 'libspa*' -o -name 'libdbus*' -o -name 'libgtk*' -o -name 'libX11*' \
  \) | grep -q .; then
  fail "Forbidden host library found bundled inside AppDir"
fi

# Check every ELF inside AppDir for *UND* GLIBC_* versions
TMP_VER="$(mktemp)"
trap 'rm -f "${TMP_VER}"' EXIT
while IFS= read -r -d '' f; do
  [[ "$(od -An -tx1 -N4 "${f}" 2>/dev/null | tr -d ' \n')" == "7f454c46" ]] || continue
  objdump -T "${f}" 2>/dev/null | grep '\*UND\*' | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' | sed 's/GLIBC_//' >> "${TMP_VER}" || true
done < <(find "${APPDIR}" -type f -print0)

HIGHEST_GLIBC="$(sort -uV "${TMP_VER}" | tail -n 1)"
[[ -n "${HIGHEST_GLIBC}" ]] || fail "Could not determine required GLIBC version"
if [[ "$(printf '%s\n%s\n' "${HIGHEST_GLIBC}" "${MAX_GLIBC}" | sort -V | tail -n 1)" != "${MAX_GLIBC}" ]]; then
  fail "GLIBC_${HIGHEST_GLIBC} exceeds budget GLIBC_${MAX_GLIBC}"
fi
pass "check-libc clean: X-AppImage-Libc=host, max GLIBC_${HIGHEST_GLIBC} (<= ${MAX_GLIBC}), no forbidden libs"

# 5. Size & cold-start latency budgets (rustyard-style)
BIN_BYTES="$(wc -c < "${BIN}")"
IMG_BYTES="$(wc -c < "${APPIMAGE}")"
MAX_BIN_BYTES="$((MAX_BIN_MIB * 1024 * 1024))"
MAX_IMG_BYTES="$((MAX_APPIMAGE_MIB * 1024 * 1024))"
echo "INFO: binary=${BIN_BYTES} bytes, appimage=${IMG_BYTES} bytes"
(( BIN_BYTES <= MAX_BIN_BYTES )) || fail "Binary exceeds ${MAX_BIN_MIB} MiB budget (${BIN_BYTES} bytes)"
(( IMG_BYTES <= MAX_IMG_BYTES )) || fail "AppImage exceeds ${MAX_APPIMAGE_MIB} MiB budget (${IMG_BYTES} bytes)"
pass "Size budgets passed (bin <= ${MAX_BIN_MIB} MiB, appimage <= ${MAX_APPIMAGE_MIB} MiB)"

if [[ "${SKIP_PERF:-0}" != "1" ]]; then
  # Warm up extraction/page cache once, then average 10 invocations of the binary directly.
  "${BIN}" --version >/dev/null
  START_NS="$(date +%s%N)"
  for _ in $(seq 10); do "${BIN}" --version >/dev/null; done
  END_NS="$(date +%s%N)"
  AVG_MS="$(((END_NS - START_NS) / 10000000))"
  echo "INFO: mean '--version' cold start: ${AVG_MS} ms"
  (( AVG_MS <= MAX_COLDSTART_MS )) || fail "Cold start ${AVG_MS} ms exceeds ${MAX_COLDSTART_MS} ms budget"
  pass "Cold-start latency budget passed (${AVG_MS} ms <= ${MAX_COLDSTART_MS} ms)"
fi

# Export APPIMAGE_EXTRACT_AND_RUN=1 so CI runners without libfuse2/FUSE work cleanly.
export APPIMAGE_EXTRACT_AND_RUN=1

# 6. CLI contract tests (executed from /tmp to catch cwd assumptions)
EXPECTED_VER="$(awk -F'"' '/^version = / { print $2; exit }' "$(dirname "${APPDIR}")/../../Cargo.toml" 2>/dev/null || true)"
for flag in --version -V -v; do
  OUT="$(cd /tmp && "${APPIMAGE}" "${flag}")"
  if [[ -n "${EXPECTED_VER}" ]]; then
    [[ "${OUT}" == "rustbooth ${EXPECTED_VER}" ]] || fail "${flag} printed '${OUT}', expected 'rustbooth ${EXPECTED_VER}'"
  else
    [[ "${OUT}" =~ ^rustbooth\ [0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "${flag} printed unexpected '${OUT}'"
  fi
done
for flag in --help -h; do
  OUT="$(cd /tmp && "${APPIMAGE}" "${flag}")"
  echo "${OUT}" | grep -qi 'rustbooth' || fail "${flag} did not print usage text"
done
for bad in "--bogus" "--blur 101" "--bg-color zzz" "--bg-preset mars" "--device --headless"; do
  # shellcheck disable=SC2086
  if (cd /tmp && "${APPIMAGE}" ${bad} >/dev/null 2>&1); then
    fail "Invalid CLI args '${bad}' unexpectedly succeeded"
  fi
done
pass "CLI contract & negative flag checks passed"

# 7. PipeWire smoke test (from /tmp)
if (cd /tmp && "${APPIMAGE}" --smoke-test >/tmp/rb-smoke.log 2>&1); then
  grep -q 'smoke_test pipewire=' /tmp/rb-smoke.log || fail "Missing smoke_test line in output"
  pass "PipeWire smoke test passed: $(grep 'smoke_test' /tmp/rb-smoke.log)"
elif [[ "${REQUIRE_PIPEWIRE:-0}" == "1" ]]; then
  cat /tmp/rb-smoke.log >&2
  fail "PipeWire smoke test failed with REQUIRE_PIPEWIRE=1"
else
  warn "Skipping required PipeWire smoke test (no daemon reachable in this environment)"
fi
rm -f /tmp/rb-smoke.log

# 8. Headless X11 GUI & dock-icon metadata check (xvfb-run + xprop)
if command -v xvfb-run >/dev/null && command -v xprop >/dev/null; then
  TEST_RT="$(mktemp -d)"
  TEST_CFG="$(mktemp -d)"
  TEST_LOG="$(mktemp)"
  XDG_RUNTIME_DIR="${TEST_RT}" XDG_CONFIG_HOME="${TEST_CFG}" \
    LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11 APPIMAGE_EXTRACT_AND_RUN=1 \
    xvfb-run -a -s "-screen 0 1280x800x24" bash -c '
      set -euo pipefail
      APP_PID=""
      cleanup() {
        if [[ -n "${APP_PID}" ]]; then
          kill -TERM "${APP_PID}" 2>/dev/null || true
          wait "${APP_PID}" 2>/dev/null || true
        fi
      }
      trap cleanup EXIT
      "'"${APPIMAGE}"'" >"'"${TEST_LOG}"'" 2>&1 &
      APP_PID=$!

      WIN_ID=""
      for _ in $(seq 1 60); do
        if ! kill -0 "${APP_PID}" 2>/dev/null; then
          cat "'"${TEST_LOG}"'" >&2
          exit 1
        fi
        WIN_ID="$(xprop -root _NET_CLIENT_LIST 2>/dev/null | grep -oE "0x[0-9a-f]+" | head -n 1 || true)"
        if [[ -z "${WIN_ID}" ]] && command -v xwininfo >/dev/null; then
          WIN_ID="$(xwininfo -root -tree 2>/dev/null | grep -i "rustbooth" | head -n 1 | grep -oE "0x[0-9a-f]+" || true)"
        fi
        [[ -n "${WIN_ID}" ]] && break
        sleep 0.25
      done
      [[ -n "${WIN_ID}" ]] || { echo "No mapped X11 window found" >&2; cat "'"${TEST_LOG}"'" >&2; exit 1; }
      PROPS="$(xprop -id "${WIN_ID}" WM_CLASS _NET_WM_NAME _NET_WM_ICON 2>&1)"
      echo "${PROPS}"
      echo "${PROPS}" | grep -q "WM_CLASS(STRING) = \"rustbooth\", \"rustbooth\"" || { echo "Bad WM_CLASS: ${PROPS}" >&2; exit 1; }
      echo "${PROPS}" | grep -qi "_NET_WM_ICON" || { echo "Missing _NET_WM_ICON" >&2; exit 1; }
      kill -TERM "${APP_PID}"
      wait "${APP_PID}" || true
      APP_PID=""
    '
  SOCK="${TEST_RT}/io.github.omwardhanm.rustbooth.instance.sock"
  [[ ! -e "${SOCK}" ]] || warn "Instance socket left behind after SIGTERM: ${SOCK}"
  rm -rf "${TEST_RT}" "${TEST_CFG}" "${TEST_LOG}"
  pass "Xvfb X11 window, WM_CLASS=('rustbooth','rustbooth'), and _NET_WM_ICON verified"
elif [[ "${REQUIRE_XVFB:-0}" == "1" ]]; then
  fail "xvfb-run/xprop required but not installed"
else
  warn "Skipping Xvfb GUI/WM_CLASS check (xvfb-run or xprop not installed)"
fi

echo "ALL APPIMAGE CHECKS PASSED (${ARCH})"
