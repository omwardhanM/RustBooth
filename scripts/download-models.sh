#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MODELS_DIR="${ROOT_DIR}/crates/rb-segment/models"
DEST="${MODELS_DIR}/rvm_mobilenetv3_fp16.onnx"
URL="https://github.com/PeterL1n/RobustVideoMatting/releases/download/v1.0.0/rvm_mobilenetv3_fp16.onnx"
EXPECTED_SHA256="6a0d5ce6cc17702613be548559879b4521ed424cfe14ddc48d1acaa44d616f64"

mkdir -p "${MODELS_DIR}"

verify_sha() {
  local file="$1"
  local actual
  actual="$(sha256sum "${file}" | awk '{print $1}')"
  if [[ "${actual}" != "${EXPECTED_SHA256}" ]]; then
    echo "ERROR: SHA-256 mismatch for ${file}" >&2
    echo "  expected: ${EXPECTED_SHA256}" >&2
    echo "  actual:   ${actual}" >&2
    return 1
  fi
}

if [[ -s "${DEST}" ]]; then
  if verify_sha "${DEST}"; then
    echo "SKIP (verified SHA-256): ${DEST} ($(du -h "${DEST}" | cut -f1))"
    exit 0
  fi
  echo "Re-downloading corrupted model..." >&2
  rm -f "${DEST}"
fi

echo "DOWNLOAD: rvm_mobilenetv3_fp16.onnx"
curl -fsSL -L -A "rustbooth-dev/0.1" -o "${DEST}.tmp" "${URL}"
verify_sha "${DEST}.tmp"
mv "${DEST}.tmp" "${DEST}"
echo "  OK (verified SHA-256): ${DEST} ($(du -h "${DEST}" | cut -f1))"
