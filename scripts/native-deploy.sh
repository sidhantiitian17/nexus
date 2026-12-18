#!/usr/bin/env bash
set -euo pipefail
umask 022

readonly SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
readonly PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd -P)"

readonly HOST_DIR="/opt/nexus-host"
readonly SYSTEMD_DIR="/etc/systemd/system"
readonly EXPECTED_ARCHIVE_SHA="caf2402baabe79f185aba513e19e5fa308c1e28eddd074a8f3a766476d8dd87f"
readonly ARCHIVE_PATH="${PROJECT_ROOT}/.nexus/runtime/release/nexus-host.tar.gz"

readonly BIN_NEXUS="${PROJECT_ROOT}/.nexus/runtime/target/release/nexus"
readonly BIN_SUPERVISOR="${PROJECT_ROOT}/.nexus/runtime/target/release/nexus-supervisor"
readonly UNIT_SRC_DIR="${PROJECT_ROOT}/native/deploy"

readonly RESTORE_DIR="${PROJECT_ROOT}/.nexus/runtime/restore/js-units"
readonly LOG_DIR="${PROJECT_ROOT}/.nexus/runtime/logs"
readonly DEPLOY_LOG="${LOG_DIR}/native-deploy-status.jsonl"

readonly OPS=("sandboxProbe" "fixtureReplay" "benchmark" "browserStages")

if [[ "$(id -u)" -eq 0 ]]; then
  echo "ERROR: Run as unprivileged project user; script uses explicit sudo -n install/systemctl only." >&2
  exit 1
fi

# 1. Verify existing /opt/nexus-host is root-owned (0:0) and not a symlink
if [[ -L "${HOST_DIR}" || ! -d "${HOST_DIR}" ]]; then
  echo "ERROR: ${HOST_DIR} must exist as a real directory." >&2
  exit 1
fi
if [[ "$(stat -c '%u:%g' "${HOST_DIR}")" != "0:0" ]]; then
  echo "ERROR: ${HOST_DIR} is not owned by root:root." >&2
  exit 1
fi

# 2. Verify reviewed archive SHA before any sudo install
if [[ -L "${ARCHIVE_PATH}" || ! -f "${ARCHIVE_PATH}" ]]; then
  echo "ERROR: Reviewed archive missing or invalid: ${ARCHIVE_PATH}" >&2
  exit 1
fi
printf '%s  %s\n' "${EXPECTED_ARCHIVE_SHA}" "${ARCHIVE_PATH}" | sha256sum -c -

# 3. Verify reviewed Rust executables exist as regular files
for bin in "${BIN_NEXUS}" "${BIN_SUPERVISOR}"; do
  if [[ -L "${bin}" || ! -f "${bin}" ]]; then
    echo "ERROR: Missing or symlinked Rust executable: ${bin}" >&2
    exit 1
  fi
done

# 4. Verify fixed native unit files exist, are owned by project owner, and have no [Install]
readonly PROJECT_UID="$(stat -c '%u' "${PROJECT_ROOT}")"
for op in "${OPS[@]}"; do
  unit_src="${UNIT_SRC_DIR}/nexus-host-${op}.service"
  if [[ -L "${unit_src}" || ! -f "${unit_src}" ]]; then
    echo "ERROR: Missing or symlinked unit file: ${unit_src}" >&2
    exit 1
  fi
  if [[ "$(stat -c '%u' "${unit_src}")" != "${PROJECT_UID}" ]]; then
    echo "ERROR: Unit file not owned by project user: ${unit_src}" >&2
    exit 1
  fi
  if grep -qE '^[[:space:]]*\[Install\]' "${unit_src}"; then
    echo "ERROR: Autostart [Install] section forbidden in ${unit_src}" >&2
    exit 1
  fi
done

# 5. Verify any existing units match reviewed worker/deploy or native/deploy exactly, and back up prior JS units
readonly WORKER_UNIT_SRC_DIR="${PROJECT_ROOT}/worker/deploy"
mkdir -p "${RESTORE_DIR}" "${LOG_DIR}"
for op in "${OPS[@]}"; do
  existing_unit="${SYSTEMD_DIR}/nexus-host-${op}.service"
  worker_unit="${WORKER_UNIT_SRC_DIR}/nexus-host-${op}.service"
  native_unit="${UNIT_SRC_DIR}/nexus-host-${op}.service"
  backup_unit="${RESTORE_DIR}/nexus-host-${op}.service"
  if [[ -L "${existing_unit}" ]]; then
    echo "ERROR: Existing unit must not be a symlink: ${existing_unit}" >&2
    exit 1
  fi
  if [[ -e "${existing_unit}" ]]; then
    if [[ ! -f "${existing_unit}" ]]; then
      echo "ERROR: Existing unit is not a regular file: ${existing_unit}" >&2
      exit 1
    fi
    if [[ -f "${worker_unit}" ]] && cmp -s "${existing_unit}" "${worker_unit}"; then
      if [[ ! -e "${backup_unit}" ]]; then
        cp -p "${existing_unit}" "${backup_unit}"
      fi
    elif ! cmp -s "${existing_unit}" "${native_unit}"; then
      echo "ERROR: Existing unit does not match reviewed worker/deploy or native/deploy: ${existing_unit}" >&2
      exit 1
    fi
  fi
done

# 6. Install reviewed Rust binaries and fixed units via explicit sudo -n install
sudo -n install -o root -g root -m 0755 "${BIN_NEXUS}" "${HOST_DIR}/nexus"
sudo -n install -o root -g root -m 0755 "${BIN_SUPERVISOR}" "${HOST_DIR}/nexus-supervisor"

INSTALLED_UNITS=()
for op in "${OPS[@]}"; do
  src="${UNIT_SRC_DIR}/nexus-host-${op}.service"
  dst="${SYSTEMD_DIR}/nexus-host-${op}.service"
  sudo -n install -o root -g root -m 0644 "${src}" "${dst}"
  INSTALLED_UNITS+=("${dst}")
done

# 7. Validate unit syntax and reload systemd (no autostart)
sudo -n systemd-analyze verify "${INSTALLED_UNITS[@]}"
sudo -n systemctl daemon-reload

# 8. Start sandboxProbe first, then remaining ops sequentially; stop on any failure
: > "${DEPLOY_LOG}"

run_and_verify_unit() {
  local op="$1"
  local unit="nexus-host-${op}.service"
  local start_ts
  start_ts="$(date '+%Y-%m-%d %H:%M:%S')"

  if ! sudo -n systemctl start "${unit}"; then
    echo "ERROR: ${unit} failed to start." >&2
    sudo -n journalctl -u "${unit}" --since "${start_ts}" -n 20 --no-pager -o cat \
      | grep -E '^\{.*"op":"'"${op}"'".*\}$' | tail -n 1 | head -c 65536 || true
    return 1
  fi

  local status_line
  status_line="$(
    sudo -n journalctl -u "${unit}" --since "${start_ts}" -n 20 --no-pager -o cat \
      | grep -E '^\{.*"op":"'"${op}"'".*\}$' \
      | tail -n 1 \
      | head -c 65536
  )"

  if [[ -z "${status_line}" ]]; then
    echo "ERROR: ${unit} produced no filtered JSON status in journal." >&2
    return 1
  fi

  printf '%s\n' "${status_line}" | tee -a "${DEPLOY_LOG}"

  if ! printf '%s\n' "${status_line}" | grep -q '"ok":true'; then
    echo "ERROR: ${unit} reported non-ok status." >&2
    return 1
  fi
}

run_and_verify_unit "sandboxProbe"
run_and_verify_unit "fixtureReplay"
run_and_verify_unit "benchmark"
run_and_verify_unit "browserStages"
