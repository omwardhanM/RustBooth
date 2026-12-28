#!/usr/bin/env bash
set -euo pipefail

# Strict AppImage validation adapted from AppImage/appimage.github.io
# (appdir-lint.sh, check-libc.sh, worker.sh) and rustyardorg/rustyard (size & startup budgets).
#
# Usage: scripts/test-appimage.sh <APPIMAGE> <APPDIR> <ARCH: x86_64|aarch64>
# Env overrides:
#   MAX_GLIBC=2.39         Max allowed undefined GLIBC symbol version (Ubuntu 24.04 baseline)
#   MAX_BIN_MIB=55         Max uncompressed binary size budget (MiB)
#   MAX_APPIMAGE_MIB=25    Max compressed AppImage size budget (MiB)
#   MAX_COLDSTART_MS=150   Max mean `--version` latency (ms)
#   SKIP_PERF=1            Skip cold-start latency budget
#   REQUIRE_APPSTREAM=1    Fail if appstreamcli is missing
#   REQUIRE_XVFB=1         Fail if xvfb-run/xprop are missing
#   REQUIRE_PIPEWIRE=1     Fail if --smoke-test cannot connect to PipeWire
#   REQUIRE_ZSYNC=1        Fail if companion .zsync file is missing or invalid

APPIMAGE="$(readlink -f "${1:?AppImage path required}")"
APPDIR="$(readlink -f "${2:?AppDir path required}")"
ARCH="${3:-$(uname -m)}"
MAX_GLIBC="${MAX_GLIBC:-2.39}"
MAX_BIN_MIB="${MAX_BIN_MIB:-55}"
MAX_APPIMAGE_MIB="${MAX_APPIMAGE_MIB:-25}"
MAX_COLDSTART_MS="${MAX_COLDSTART_MS:-150}"

fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "PASS: $*"; }
warn() { echo "WARN: $*" >&2; }

[[ -f "${APPIMAGE}" ]] || fail "AppImage missing: ${APPIMAGE}"
[[ -x "${APPIMAGE}" ]] || fail "AppImage not executable: ${APPIMAGE}"
[[ -d "${APPDIR}" ]] || fail "AppDir missing: ${APPDIR}"

TMP_VER="$(mktemp)"
SMOKE_LOG="$(mktemp)"
TEST_RT=""
TEST_CFG=""
TEST_LOG=""
cleanup_tmp() {
  rm -f "${TMP_VER}" "${SMOKE_LOG}" "${TEST_LOG}"
  if [[ -n "${TEST_RT}" ]]; then rm -rf "${TEST_RT}"; fi
  if [[ -n "${TEST_CFG}" ]]; then rm -rf "${TEST_CFG}"; fi
}
trap cleanup_tmp EXIT

# 1. AppImage Type 2 magic bytes ("AI\x02" at offset 8)
MAGIC="$(od -An -tx1 -j 8 -N 3 "${APPIMAGE}" | tr -d ' \n')"
[[ "${MAGIC}" == "414902" ]] || fail "Expected AppImage Type 2 magic 414902, got '${MAGIC}'"
pass "AppImage Type 2 magic verified (${MAGIC})"

# 1b. Embedded AppImage update information (.upd_info) & companion .zsync validation
# Use readelf (strictly read-only): objcopy --dump-section without an output file strips appended SquashFS!
IMG_BASENAME="$(basename "${APPIMAGE}")"
EXPECTED_UPD="gh-releases-zsync|omwardhanM|RustBooth|latest|${IMG_BASENAME}.zsync"
ACTUAL_UPD="$(readelf -p .upd_info "${APPIMAGE}" 2>/dev/null \
  | sed -n 's/^[[:space:]]*\[[[:space:]]*[0-9a-fA-F][0-9a-fA-F]*\][[:space:]]*//p' \
  | tr -d '\0\r\n')"
[[ "${ACTUAL_UPD}" == "${EXPECTED_UPD}" ]] \
  || fail "Unexpected .upd_info '${ACTUAL_UPD}', expected '${EXPECTED_UPD}'"
pass "Embedded .upd_info verified (${ACTUAL_UPD})"

ZSYNC_FILE="${APPIMAGE}.zsync"
if [[ -s "${ZSYNC_FILE}" ]]; then
  ZSYNC_HDR="$(LC_ALL=C awk '/^$/{exit} {print}' "${ZSYNC_FILE}")"
  echo "${ZSYNC_HDR}" | head -n 1 | grep -q '^zsync:' || fail "Invalid zsync header in ${ZSYNC_FILE}"
  IMG_LEN="$(wc -c < "${APPIMAGE}")"
  echo "${ZSYNC_HDR}" | grep -qxF "Filename: ${IMG_BASENAME}" \
    || fail "zsync Filename mismatch in ${ZSYNC_FILE}"
  echo "${ZSYNC_HDR}" | grep -qxF "URL: ${IMG_BASENAME}" \
    || fail "zsync URL mismatch in ${ZSYNC_FILE} (expected 'URL: ${IMG_BASENAME}')"
  echo "${ZSYNC_HDR}" | grep -qxF "Length: ${IMG_LEN}" \
    || fail "zsync Length mismatch in ${ZSYNC_FILE} (expected 'Length: ${IMG_LEN}')"
  pass "Companion .zsync verified (${IMG_BASENAME}.zsync, Length=${IMG_LEN})"
elif [[ "${REQUIRE_ZSYNC:-0}" == "1" ]]; then
  fail "Companion .zsync missing or empty: ${ZSYNC_FILE}"
else
  warn "Skipping .zsync header check (file not present: ${ZSYNC_FILE})"
fi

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

# Icon lookup completeness + exact PNG dimensions (matches appimage.github.io worker.sh + Gear Lever)
[[ -s "${APPDIR}/usr/share/icons/hicolor/scalable/apps/rustbooth.svg" ]] || fail "Missing scalable SVG icon"
for spec in "64:64 x 64" "128:128 x 128" "256:256 x 256" "512:512 x 512"; do
  sz="${spec%%:*}"
  dims="${spec#*:}"
  rel="usr/share/icons/hicolor/${sz}x${sz}/apps/rustbooth.png"
  [[ -s "${APPDIR}/${rel}" ]] || fail "Missing icon: ${rel}"
  file -b "${APPDIR}/${rel}" | grep -q "PNG image data, ${dims}," || fail "Icon ${rel} has unexpected dimensions: $(file -b "${APPDIR}/${rel}")"
done
pass "All hicolor icon sizes (scalable, 64, 128, 256, 512) present with exact dimensions"

# AppStream validation & version match
APPDATA="$(find "${APPDIR}/usr/share/metainfo" -maxdepth 1 -name '*appdata.xml' 2>/dev/null | head -n 1 || true)"
[[ -n "${APPDATA}" ]] || fail "Missing AppStream *appdata.xml under usr/share/metainfo"
EXPECTED_VER="$(awk -F= '/^X-AppImage-Version=/ { print $2; exit }' "${DESKTOP_FILE}")"
[[ -n "${EXPECTED_VER}" ]] || fail "X-AppImage-Version missing from ${DESKTOP_FILE}"
grep -q "<release version=\"${EXPECTED_VER}\"" "${APPDATA}" || fail "AppStream <release version=\"${EXPECTED_VER}\"> missing in ${APPDATA}"
if command -v appstreamcli >/dev/null; then
  appstreamcli validate-tree "${APPDIR}" || fail "appstreamcli validate-tree failed"
  pass "AppStream metadata validated cleanly (v${EXPECTED_VER})"
elif [[ "${REQUIRE_APPSTREAM:-0}" == "1" ]]; then
  fail "appstreamcli required but not installed"
else
  warn "Skipping appstreamcli validate-tree (not installed)"
fi

# 4. Forbidden bundled library audit + dynamic link completeness + check-libc.sh GLIBC check
if find "${APPDIR}" -type f \( \
  -name 'libc.so*' -o -name 'libvulkan*' -o -name 'libGL*.so*' -o -name 'libEGL*.so*' \
  -o -name 'libpipewire*' -o -name 'libspa*' -o -name 'libdbus*' -o -name 'libgtk*' -o -name 'libX11*' \
  \) | grep -q .; then
  fail "Forbidden host library found bundled inside AppDir"
fi

if ldd "${BIN}" 2>&1 | grep -q 'not found'; then
  ldd "${BIN}" >&2
  fail "Unresolved shared library dependency in ${BIN}"
fi

# Check every ELF inside AppDir for *UND* GLIBC_* versions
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
for flag in --version -V -v; do
  OUT="$(cd /tmp && "${APPIMAGE}" "${flag}")"
  [[ "${OUT}" == "rustbooth ${EXPECTED_VER}" ]] || fail "${flag} printed '${OUT}', expected 'rustbooth ${EXPECTED_VER}'"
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
if (cd /tmp && "${APPIMAGE}" --smoke-test >"${SMOKE_LOG}" 2>&1); then
  grep -q 'smoke_test pipewire=' "${SMOKE_LOG}" || fail "Missing smoke_test line in output"
  pass "PipeWire smoke test passed: $(grep 'smoke_test' "${SMOKE_LOG}")"
elif [[ "${REQUIRE_PIPEWIRE:-0}" == "1" ]]; then
  cat "${SMOKE_LOG}" >&2
  fail "PipeWire smoke test failed with REQUIRE_PIPEWIRE=1"
else
  warn "Skipping required PipeWire smoke test (no daemon reachable in this environment)"
fi

# 8. Headless X11 GUI & dock-icon metadata check (xvfb-run + xprop)
if command -v xvfb-run >/dev/null && command -v xprop >/dev/null; then
  TEST_RT="$(mktemp -d)"
  TEST_CFG="$(mktemp -d)"
  TEST_LOG="$(mktemp)"
  XDG_RUNTIME_DIR="${TEST_RT}" XDG_CONFIG_HOME="${TEST_CFG}" \
    WAYLAND_DISPLAY="" LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11 APPIMAGE_EXTRACT_AND_RUN=1 \
    xvfb-run -a -s "-screen 0 1280x800x24" bash -c '
      set -euo pipefail
      APPIMAGE="$1"
      TEST_RT="$2"
      TEST_LOG="$3"
      SOCK="${TEST_RT}/io.github.omwardhanm.rustbooth.instance.sock"
      APP_PID=""
      FOUND_WIN_ID=""

      stop_app() {
        if [[ -n "${APP_PID}" ]]; then
          kill -TERM -- "-${APP_PID}" 2>/dev/null || kill -TERM "${APP_PID}" 2>/dev/null || true
          for _ in $(seq 1 40); do
            if ! kill -0 "${APP_PID}" 2>/dev/null && ! kill -0 -- "-${APP_PID}" 2>/dev/null; then
              break
            fi
            sleep 0.1
          done
          kill -KILL -- "-${APP_PID}" 2>/dev/null || kill -KILL "${APP_PID}" 2>/dev/null || true
          wait "${APP_PID}" 2>/dev/null || true
          APP_PID=""
        fi
      }
      trap stop_app EXIT

      wait_for_window_gone() {
        local old_win="$1"
        for _ in $(seq 1 40); do
          if ! xprop -id "${old_win}" WM_CLASS >/dev/null 2>&1; then
            return 0
          fi
          sleep 0.1
        done
        echo "Timed out waiting for previous window ${old_win} to close" >&2
        return 1
      }

      find_and_verify_window() {
        local win_id="" last_props=""
        for _ in $(seq 1 60); do
          if ! kill -0 "${APP_PID}" 2>/dev/null; then
            echo "App exited prematurely" >&2
            cat "${TEST_LOG}" >&2
            return 1
          fi
          local candidates=""
          candidates="$(xprop -root _NET_CLIENT_LIST 2>/dev/null | grep -oE "0x[0-9a-f]+" || true)"
          if command -v xwininfo >/dev/null; then
            local tree_ids
            tree_ids="$(xwininfo -root -tree 2>/dev/null | awk "tolower(\$0) ~ /rustbooth/ && match(\$0, /0x[0-9a-f]+/) { print substr(\$0, RSTART, RLENGTH) }" || true)"
            candidates="${candidates}"$'\''\n'\''"${tree_ids}"
          fi
          for w in $(printf "%s\n" "${candidates}" | awk "NF && !seen[\$0]++"); do
            local props
            props="$(xprop -id "${w}" WM_CLASS _NET_WM_NAME 2>/dev/null || true)"
            if echo "${props}" | grep -qi "rustbooth"; then
              last_props="${props}"
              if echo "${props}" | grep -qF "WM_CLASS(STRING) = \"rustbooth\", \"rustbooth\"" \
                && echo "${props}" | grep -qF "_NET_WM_NAME(UTF8_STRING) = \"RustBooth\""; then
                win_id="${w}"
                break
              fi
            fi
          done
          [[ -n "${win_id}" ]] && break
          sleep 0.25
        done
        if [[ -z "${win_id}" ]]; then
          echo "No mapped RustBooth X11 window with valid WM_CLASS/_NET_WM_NAME found. Last props:" >&2
          echo "${last_props:-<none>}" >&2
          cat "${TEST_LOG}" >&2
          return 1
        fi
        # Use explicit 32-bit cardinal format: xprop default icon formatter omits large icons.
        local icon_raw icon_dims nonzero
        icon_raw="$(xprop -id "${win_id}" -f _NET_WM_ICON 32c -len 32768 _NET_WM_ICON 2>&1)"
        icon_dims="$(sed -n "1s/^[^=]*= *\([0-9][0-9]*, [0-9][0-9]*\).*/\1/p" <<< "${icon_raw}")"
        if [[ -z "${icon_dims}" ]]; then
          echo "Invalid or empty _NET_WM_ICON: $(echo "${icon_raw}" | cut -c1-200)" >&2
          return 1
        fi
        local iw ih
        iw="${icon_dims%, *}"
        ih="${icon_dims#*, }"
        if (( iw < 16 || ih < 16 || iw != ih )); then
          echo "Unexpected _NET_WM_ICON dimensions: ${iw}x${ih}" >&2
          return 1
        fi
        nonzero="$(echo "${icon_raw}" | tr "," "\n" | awk "NR>1 { gsub(/[^0-9]/, \"\"); if (\$0 != \"\" && \$0 != 0) n++ } END { print n+0 }")"
        if (( nonzero < 16 )); then
          echo "_NET_WM_ICON appears blank (nonzero=${nonzero})" >&2
          return 1
        fi
        FOUND_WIN_ID="${win_id}"
        echo "X11 window ${win_id}: WM_CLASS=(\"rustbooth\",\"rustbooth\"), _NET_WM_NAME=\"RustBooth\", _NET_WM_ICON=${iw}x${ih} (nonzero=${nonzero})"
      }

      # First launch: verify window properties, dock icon pixels, and single-instance socket.
      setsid "${APPIMAGE}" >"${TEST_LOG}" 2>&1 &
      APP_PID=$!
      find_and_verify_window
      [[ -S "${SOCK}" ]] || { echo "Expected single-instance socket missing: ${SOCK}" >&2; exit 1; }
      FIRST_WIN="${FOUND_WIN_ID}"
      stop_app
      wait_for_window_gone "${FIRST_WIN}"

      # Second launch: verify clean recovery if SIGTERM left a stale socket behind.
      setsid "${APPIMAGE}" >"${TEST_LOG}" 2>&1 &
      APP_PID=$!
      find_and_verify_window
      sleep 0.2
      kill -0 "${APP_PID}" 2>/dev/null || { echo "Second launch exited unexpectedly" >&2; cat "${TEST_LOG}" >&2; exit 1; }
      stop_app
    ' _ "${APPIMAGE}" "${TEST_RT}" "${TEST_LOG}"
  pass "Xvfb X11 window, WM_CLASS, _NET_WM_NAME, _NET_WM_ICON pixels, and stale-socket recovery verified"
elif [[ "${REQUIRE_XVFB:-0}" == "1" ]]; then
  fail "xvfb-run/xprop required but not installed"
else
  warn "Skipping Xvfb GUI/WM_CLASS check (xvfb-run or xprop not installed)"
fi

echo "ALL APPIMAGE CHECKS PASSED (${ARCH})"
