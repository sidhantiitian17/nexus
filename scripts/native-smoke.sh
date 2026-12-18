#!/usr/bin/env bash
set -euo pipefail
umask 077

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
readonly PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd -P)"

readonly HOST_DIR="/opt/nexus-host"
readonly SUPERVISOR_BIN="${HOST_DIR}/nexus-supervisor"
readonly WORKER_BIN="${HOST_DIR}/nexus"

readonly LOG_DIR="${PROJECT_ROOT}/.nexus/runtime/logs"
readonly SMOKE_LOG="${LOG_DIR}/native-smoke.jsonl"

readonly OPS=("sandboxProbe" "fixtureReplay" "benchmark" "browserStages")

if [[ "$(id -u)" -eq 0 ]]; then
  echo "ERROR: native-smoke.sh must run as an unprivileged user, not root." >&2
  exit 1
fi

if [[ -L "${HOST_DIR}" || ! -d "${HOST_DIR}" ]]; then
  echo "ERROR: ${HOST_DIR} must exist as a real directory." >&2
  exit 1
fi

if [[ "$(stat -c '%u:%g' "${HOST_DIR}")" != "0:0" ]]; then
  echo "ERROR: ${HOST_DIR} must be owned by root:root." >&2
  exit 1
fi

if [[ ! -x "${SUPERVISOR_BIN}" || ! -x "${WORKER_BIN}" ]]; then
  echo "ERROR: Installed native binaries missing or not executable under ${HOST_DIR}." >&2
  exit 1
fi

mkdir -p "${LOG_DIR}"
: > "${SMOKE_LOG}"

for op in "${OPS[@]}"; do
  payload="$(printf '{"id":"host","op":"%s"}' "${op}")"
  set +e
  result="$(
    printf '%s' "${payload}" \
      | /usr/bin/env -i \
          PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
          LANG=C.UTF-8 \
          HOME=/tmp \
          TMPDIR=/tmp \
          "${SUPERVISOR_BIN}" --grant "${op}" \
      | head -c 65536
  )"
  rc=$?
  set -e

  line="$(printf '%s\n' "${result}" | grep -E '^\{.*"op":"'"${op}"'".*\}$' | tail -n 1 | head -c 65536 || true)"
  if [[ -z "${line}" ]]; then
    echo "ERROR: ${op} returned no bounded JSON result." >&2
    exit 1
  fi

  printf '%s\n' "${line}" | tee -a "${SMOKE_LOG}"

  if [[ "${rc}" -ne 0 ]]; then
    echo "ERROR: ${op} exited with status ${rc}." >&2
    exit 1
  fi

  if ! printf '%s\n' "${line}" | grep -qE '"ok"[[:space:]]*:[[:space:]]*true'; then
    echo "ERROR: ${op} reported non-ok status." >&2
    exit 1
  fi

  if printf '%s\n' "${line}" | grep -qE '"passed"[[:space:]]*:[[:space:]]*false'; then
    echo "ERROR: ${op} reported passed:false." >&2
    exit 1
  fi
done
