#!/usr/bin/env bash
set -euo pipefail

export DISPLAY="${DISPLAY:-:99}"
NOVNC_PORT="${NOVNC_PORT:-6080}"
VNC_PORT="${VNC_PORT:-5900}"
XVFB_RESOLUTION="${XVFB_RESOLUTION:-1366x900x24}"

mkdir -p "${PROFILES_DIR:-/data/profiles}" "${PDF_OUTPUT_DIR:-/data/pdfs}"

# Clean up any stale Xvfb lock files from abrupt container restarts
rm -f /tmp/.X99-lock /tmp/.X11-unix/X99

echo "[entrypoint] Starting Xvfb on ${DISPLAY} (${XVFB_RESOLUTION})..."
Xvfb "${DISPLAY}" -screen 0 "${XVFB_RESOLUTION}" -ac +extension GLX +render -noreset &
XVFB_PID=$!

# Wait briefly for Xvfb socket to become ready
for _ in $(seq 1 20); do
  if [ -S "/tmp/.X11-unix/X${DISPLAY#:}" ]; then
    break
  fi
  sleep 0.2
done

echo "[entrypoint] Starting fluxbox window manager..."
fluxbox >/tmp/fluxbox.log 2>&1 &

echo "[entrypoint] Starting x11vnc on RFB port ${VNC_PORT}..."
x11vnc -display "${DISPLAY}" -nopw -forever -shared -rfbport "${VNC_PORT}" -quiet >/tmp/x11vnc.log 2>&1 &

echo "[entrypoint] Starting noVNC websockify on port ${NOVNC_PORT} -> localhost:${VNC_PORT}..."
websockify --web /usr/share/novnc "${NOVNC_PORT}" "localhost:${VNC_PORT}" >/tmp/websockify.log 2>&1 &

# Ensure Xvfb is still alive
if ! kill -0 "${XVFB_PID}" 2>/dev/null; then
  echo "[entrypoint] ERROR: Xvfb failed to start" >&2
  exit 1
fi

echo "[entrypoint] Launching career-ops-worker HTTP server on port ${WORKER_PORT:-3100}..."
exec node /app/server.mjs
