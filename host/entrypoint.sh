#!/usr/bin/env bash
set -euo pipefail

EGRESS_MODE="${EGRESS_MODE:-quicktunnel}"
HTTP_LISTEN="${HTTP_LISTEN:-127.0.0.1:8080}"
ORIGIN_LOCAL_URL="http://${HTTP_LISTEN}"
TUNNEL_PID=""
HOST_PID=""
TUNNEL_LOG=""

cleanup() {
  trap - SIGINT SIGTERM EXIT
  if [[ -n "${HOST_PID}" ]] && kill -0 "${HOST_PID}" 2>/dev/null; then
    kill -TERM "${HOST_PID}" 2>/dev/null || true
    wait "${HOST_PID}" 2>/dev/null || true
  fi
  if [[ -n "${TUNNEL_PID}" ]] && kill -0 "${TUNNEL_PID}" 2>/dev/null; then
    kill -TERM "${TUNNEL_PID}" 2>/dev/null || true
    wait "${TUNNEL_PID}" 2>/dev/null || true
  fi
  if [[ -n "${TUNNEL_LOG}" && -f "${TUNNEL_LOG}" ]]; then
    rm -f "${TUNNEL_LOG}"
  fi
}

trap cleanup SIGINT SIGTERM EXIT

# Ensure HOME, XDG_CONFIG_HOME, and zrok state directory are writable even when
# the root filesystem is mounted read-only (e.g., compose read_only: true).
ensure_writable_home() {
  local base_home="${HOME:-/home/streampeer}"
  if ! mkdir -p "${base_home}/.zrok" "${base_home}/.zrok2" 2>/dev/null || [[ ! -w "${base_home}/.zrok" || ! -w "${base_home}/.zrok2" ]]; then
    base_home="/tmp/streampeer-home"
    mkdir -p "${base_home}/.zrok" "${base_home}/.zrok2"
  fi
  export HOME="${base_home}"

  local xdg_config="${XDG_CONFIG_HOME:-${HOME}/.config}"
  if ! mkdir -p "${xdg_config}" 2>/dev/null || [[ ! -w "${xdg_config}" ]]; then
    xdg_config="/tmp/streampeer-home/.config"
    mkdir -p "${xdg_config}"
  fi
  export XDG_CONFIG_HOME="${xdg_config}"

  if [[ -n "${ZROK_ROOT:-}" ]]; then
    if ! mkdir -p "${ZROK_ROOT}" 2>/dev/null || [[ ! -w "${ZROK_ROOT}" ]]; then
      export ZROK_ROOT="${HOME}/.zrok"
    fi
  fi
  if [[ -n "${ZROK2_ROOT:-}" ]]; then
    if ! mkdir -p "${ZROK2_ROOT}" 2>/dev/null || [[ ! -w "${ZROK2_ROOT}" ]]; then
      export ZROK2_ROOT="${HOME}/.zrok2"
    fi
  fi
}

ensure_writable_home

wait_for_url() {
  local logfile="$1"
  local pattern="$2"
  local timeout_sec="${3:-30}"
  local elapsed=0
  local found=""

  while (( elapsed < timeout_sec )); do
    if [[ -n "${TUNNEL_PID}" ]] && ! kill -0 "${TUNNEL_PID}" 2>/dev/null; then
      echo "[entrypoint] tunnel process exited unexpectedly:" >&2
      cat "${logfile}" >&2 || true
      return 1
    fi
    found="$(grep -Eo "${pattern}" "${logfile}" 2>/dev/null | head -n 1 || true)"
    if [[ -n "${found}" ]]; then
      printf '%s\n' "${found}"
      return 0
    fi
    sleep 1
    elapsed=$((elapsed + 1))
  done

  echo "[entrypoint] timed out after ${timeout_sec}s waiting for tunnel URL" >&2
  cat "${logfile}" >&2 || true
  return 1
}

case "${EGRESS_MODE}" in
  quicktunnel)
    TUNNEL_LOG="$(mktemp /tmp/cloudflared.XXXXXX.log)"
    echo "[entrypoint] starting Cloudflare Quick Tunnel -> ${ORIGIN_LOCAL_URL}"
    cloudflared tunnel --no-autoupdate --url "${ORIGIN_LOCAL_URL}" >"${TUNNEL_LOG}" 2>&1 &
    TUNNEL_PID=$!

    PUBLIC_BASE_URL="$(wait_for_url "${TUNNEL_LOG}" 'https://[a-zA-Z0-9-]+\.trycloudflare\.com' 30)"
    export PUBLIC_BASE_URL
    echo "[entrypoint] Cloudflare Quick Tunnel ready"
    ;;

  zrok)
    zrok_dir="${ZROK2_ROOT:-${ZROK_ROOT:-${HOME}/.zrok2}}"
    mkdir -p "${zrok_dir}"
    if [[ -n "${ZROK_ENABLE_TOKEN:-}" ]]; then
      if [[ ! -f "${zrok_dir}/environment.json" ]]; then
        echo "[entrypoint] enabling zrok environment..."
        zrok enable "${ZROK_ENABLE_TOKEN}" --headless
      fi
    fi

    TUNNEL_LOG="$(mktemp /tmp/zrok.XXXXXX.log)"
    echo "[entrypoint] starting zrok public share -> ${ORIGIN_LOCAL_URL}"
    zrok share public --headless "${ORIGIN_LOCAL_URL}" >"${TUNNEL_LOG}" 2>&1 &
    TUNNEL_PID=$!

    PUBLIC_BASE_URL="$(wait_for_url "${TUNNEL_LOG}" 'https://[a-zA-Z0-9.-]+\.share\.zrok\.io' 30)"
    export PUBLIC_BASE_URL
    echo "[entrypoint] zrok public share ready"
    ;;

  custom)
    if [[ -z "${PUBLIC_BASE_URL:-}" ]]; then
      echo "[entrypoint] ERROR: EGRESS_MODE=custom requires PUBLIC_BASE_URL to be set" >&2
      exit 1
    fi
    echo "[entrypoint] using custom PUBLIC_BASE_URL egress"
    exec streampeer-host "$@"
    ;;

  *)
    echo "[entrypoint] ERROR: unsupported EGRESS_MODE='${EGRESS_MODE}' (expected: quicktunnel, zrok, or custom)" >&2
    exit 1
    ;;
esac

streampeer-host "$@" &
HOST_PID=$!
wait "${HOST_PID}"
