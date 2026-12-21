#!/usr/bin/env bash
# Builds a slim, source-only Nexus archive with hard gates:
#   - size budget (default 50 MB, override with SIZE_BUDGET_MB)
#   - no runtime/machine state (.nexus, node_modules, caches, .aws, .git)
#   - no secret-looking filenames in the archive
# A gate failure aborts packaging. Reproducibility comes from
# rust-toolchain.toml + Cargo.lock + package-lock.json + scripts/bootstrap.sh.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
OUT="${1:-${ROOT_DIR}/nexus-slim.tar.gz}"
SIZE_BUDGET_MB="${SIZE_BUDGET_MB:-50}"

cd -- "${ROOT_DIR}"

EXCLUDES=(
  --exclude='./.nexus'
  --exclude='./node_modules'
  --exclude='./.npm-cache'
  --exclude='./.aws'
  --exclude='./.git'
  --exclude='./.agents'
  --exclude='./.codex'
  --exclude='./native/target'
  --exclude='./nexus-slim.tar.gz'
  --exclude='*.log'
)

tar --owner=0 --group=0 --numeric-owner -czf "${OUT}" "${EXCLUDES[@]}" .

# Gate 1: size budget
SIZE_BYTES="$(stat -c%s "${OUT}")"
BUDGET_BYTES=$((SIZE_BUDGET_MB * 1024 * 1024))
if [[ "${SIZE_BYTES}" -gt "${BUDGET_BYTES}" ]]; then
  echo "FAIL: archive ${SIZE_BYTES} bytes exceeds budget ${BUDGET_BYTES} bytes" >&2
  exit 1
fi

# Gate 2: no machine state or secret-looking filenames
LISTING="$(tar -tzf "${OUT}")"
if echo "${LISTING}" | grep -qE '^\./(\.nexus|node_modules|\.aws|\.git)/'; then
  echo "FAIL: machine state leaked into archive" >&2
  exit 1
fi
if echo "${LISTING}" | grep -qiE '(^|/)(\.env($|\.)|credentials$|.*\.pem$|.*\.key$|id_rsa)'; then
  echo "FAIL: secret-looking filename in archive" >&2
  echo "${LISTING}" | grep -iE '(^|/)(\.env($|\.)|credentials$|.*\.pem$|.*\.key$|id_rsa)' >&2
  exit 1
fi

echo "OK: ${OUT} (${SIZE_BYTES} bytes, budget ${SIZE_BUDGET_MB} MB)"
sha256sum "${OUT}"
