#!/usr/bin/env bash
# Wireless Monitor Server (niri / biri + luchd + PipeWire RTP virtual microphone)
#
# Usage:
#   ./wireless-monitor-server.sh start [RECEIVER_2K] [RECEIVER_FHD]
#   ./wireless-monitor-server.sh stop  [RECEIVER_2K] [RECEIVER_FHD]
#   ./wireless-monitor-server.sh status
#
# Environment variables:
#   LUCH_BIN_DIR   Path to compiled luchd/luchctl (default: ../luch-linux/target/release)
#   LUCH_MAX_FPS   Max virtual monitor refresh rate on server (default: 60; e.g. 75/120/240 on VA-API)
#   MIC_PORT       UDP port for PipeWire RTP microphone receive (default: 47900)
#   SERVER_LOCAL_IP Optional local bind IP for RTP mic (default: 0.0.0.0)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
LUCH_BIN_DIR="${LUCH_BIN_DIR:-$ROOT_DIR/../luch-linux/target/release}"
export PATH="$ROOT_DIR/bin:$LUCH_BIN_DIR:$PATH"

REC_PRIMARY="${2:-Client-2K}"
REC_SECONDARY="${3:-Client-FHD}"
MIC_PORT="${MIC_PORT:-47900}"
SERVER_LOCAL_IP="${SERVER_LOCAL_IP:-0.0.0.0}"
export LUCH_MAX_FPS="${LUCH_MAX_FPS:-60}"

STATE_DIR="${XDG_RUNTIME_DIR:-/tmp}/wireless-monitor-server"
mkdir -p "$STATE_DIR"

start_mic_rx() {
    if [[ -f "$STATE_DIR/mic-rx.pid" ]] && kill -0 "$(cat "$STATE_DIR/mic-rx.pid")" 2>/dev/null; then
        echo "[server] Virtual mic RTP receiver already running (pid $(cat "$STATE_DIR/mic-rx.pid"))"
        return
    fi
    local conf="$STATE_DIR/mic-rx.conf"
    cat >"$conf" <<EOF
context.properties = {
    log.level = 1
}
context.spa-libs = {
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}
context.modules = [
    { name = libpipewire-module-rt
        args = { nice.level = -11 }
        flags = [ ifexists nofail ]
    }
    { name = libpipewire-module-protocol-native }
    { name = libpipewire-module-client-node }
    { name = libpipewire-module-adapter }
    { name = libpipewire-module-rtp-source
        args = {
            local.ifname = ""
            source.ip = "${SERVER_LOCAL_IP}"
            source.port = ${MIC_PORT}
            sess.latency.msec = 15
            sess.ignore-ssrc = true
            audio.format = "S16BE"
            audio.rate = 48000
            audio.channels = 1
            audio.position = [ MONO ]
            stream.props = {
                node.name = "wireless-monitor-mic"
                node.description = "Wireless Monitor Microphone"
                media.class = "Audio/Source"
                node.virtual = true
            }
        }
    }
]
EOF
    pipewire -c "$conf" >"$STATE_DIR/mic-rx.log" 2>&1 &
    echo $! >"$STATE_DIR/mic-rx.pid"
    echo "[server] Virtual mic 'Wireless Monitor Microphone' listening on UDP ${SERVER_LOCAL_IP}:${MIC_PORT} (pid $!)"
}

stop_mic_rx() {
    if [[ -f "$STATE_DIR/mic-rx.pid" ]]; then
        local pid
        pid="$(cat "$STATE_DIR/mic-rx.pid")"
        kill "$pid" 2>/dev/null || true
        rm -f "$STATE_DIR/mic-rx.pid"
        echo "[server] Stopped virtual mic RTP receiver"
    fi
}

ensure_luchd() {
    if ! pgrep -x luchd >/dev/null 2>&1; then
        echo "[server] Starting luchd (LUCH_MAX_FPS=$LUCH_MAX_FPS)..."
        luchd >"$STATE_DIR/luchd.log" 2>&1 &
        echo $! >"$STATE_DIR/luchd.pid"
        sleep 1
    else
        echo "[server] luchd is already running"
    fi
}

cmd_start() {
    if [[ ! -w /dev/uinput ]]; then
        echo "[server] WARNING: /dev/uinput is not writable — keyboard/mouse from client will be refused."
        echo "         Install server/99-luch-uinput.rules and add yourself to the 'input' group."
    fi
    if ! command -v niri-virtual >/dev/null 2>&1; then
        echo "[server] ERROR: niri-virtual shim not found in PATH" >&2
        exit 1
    fi

    ensure_luchd
    start_mic_rx

    echo "[server] Muting local server speakers while mirroring..."
    luchctl local-audio off 2>/dev/null || true

    echo "[server] Starting virtual monitor 1 -> ${REC_PRIMARY}..."
    luchctl mirror "$REC_PRIMARY" virtual &
    local p1=$!

    if [[ -n "$REC_SECONDARY" && "$REC_SECONDARY" != "-" ]]; then
        sleep 1
        echo "[server] Starting virtual monitor 2 -> ${REC_SECONDARY}..."
        luchctl mirror "$REC_SECONDARY" virtual &
        local p2=$!
        wait "$p1" "$p2" || true
    else
        wait "$p1" || true
    fi

    echo "[server] Active niri outputs:"
    niri msg outputs 2>/dev/null | grep -E "^Output|Current mode|Logical position" || true
    echo "[server] Done! Use 'niri msg output <NAME> position set <X> <Y>' to arrange monitors if needed."
}

cmd_stop() {
    echo "[server] Stopping mirrors..."
    luchctl stop "$REC_PRIMARY" 2>/dev/null || true
    if [[ -n "$REC_SECONDARY" && "$REC_SECONDARY" != "-" ]]; then
        luchctl stop "$REC_SECONDARY" 2>/dev/null || true
    fi
    luchctl local-audio on 2>/dev/null || true
    stop_mic_rx
}

cmd_status() {
    echo "=== luchctl list ==="
    luchctl list 2>/dev/null || echo "(luchd not running)"
    echo "=== niri outputs ==="
    niri msg outputs 2>/dev/null | grep -E "^Output|Current mode|Logical position" || echo "(niri not running)"
    echo "=== virtual mic ==="
    if [[ -f "$STATE_DIR/mic-rx.pid" ]] && kill -0 "$(cat "$STATE_DIR/mic-rx.pid")" 2>/dev/null; then
        echo "running (pid $(cat "$STATE_DIR/mic-rx.pid"), UDP port $MIC_PORT)"
    else
        echo "stopped"
    fi
}

case "${1:-help}" in
    start)  cmd_start ;;
    stop)   cmd_stop ;;
    status) cmd_status ;;
    *)
        echo "Usage: $0 {start|stop|status} [RECEIVER_2K] [RECEIVER_FHD]"
        exit 1
        ;;
esac
