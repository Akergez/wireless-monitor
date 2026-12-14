#!/usr/bin/env bash
# Wireless Monitor Client (2 monitors: 2K@240 + FHD@75 + PipeWire RTP microphone sender)
#
# Usage:
#   ./wireless-monitor-client.sh start <SERVER_IP>
#   ./wireless-monitor-client.sh stop
#   ./wireless-monitor-client.sh status
#
# Environment overrides:
#   LUCH_RECV_BIN  Path to patched luch-recv binary (default: luch-recv on PATH)
#   MON1_NAME      Receiver name for primary monitor (default: Client-2K)
#   MON1_MODE      Display mode for primary monitor (default: 2560x1440@240)
#   MON2_NAME      Receiver name for secondary monitor (default: Client-FHD)
#   MON2_MODE      Display mode for secondary monitor (default: 1920x1080@75)
#   MIC_PORT       UDP port on server for PipeWire RTP mic (default: 47900)
#   AUDIO_MODE     Set to "--prefer-pcm" for uncompressed PCM audio on LAN (default: Opus)
set -euo pipefail

LUCH_RECV_BIN="${LUCH_RECV_BIN:-luch-recv}"
MON1_NAME="${MON1_NAME:-Client-2K}"
MON1_MODE="${MON1_MODE:-2560x1440@240}"
MON2_NAME="${MON2_NAME:-Client-FHD}"
MON2_MODE="${MON2_MODE:-1920x1080@75}"
MIC_PORT="${MIC_PORT:-47900}"
AUDIO_MODE="${AUDIO_MODE:-}"

CFG_BASE="${XDG_CONFIG_HOME:-$HOME/.config}/wireless-monitor"
STATE_DIR="${XDG_RUNTIME_DIR:-/tmp}/wireless-monitor-client"
mkdir -p "$CFG_BASE/mon-2k" "$CFG_BASE/mon-fhd" "$STATE_DIR"

start_mic_tx() {
    local server_ip="$1"
    if [[ -z "$server_ip" ]]; then
        echo "[client] No SERVER_IP passed — skipping PipeWire mic sender."
        return
    fi
    local conf="$STATE_DIR/mic-tx.conf"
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
    { name = libpipewire-module-rtp-sink
        args = {
            destination.ip = "${server_ip}"
            destination.port = ${MIC_PORT}
            net.mtu = 1280
            sess.min-ptime = 5
            sess.max-ptime = 10
            audio.format = "S16BE"
            audio.rate = 48000
            audio.channels = 1
            audio.position = [ MONO ]
            stream.props = {
                node.name = "wireless-monitor-mic-tx"
                node.description = "Wireless Monitor Mic Sender"
                media.class = "Stream/Input/Audio"
                stream.capture.sink = false
            }
        }
    }
]
EOF
    pipewire -c "$conf" >"$STATE_DIR/mic-tx.log" 2>&1 &
    echo $! >"$STATE_DIR/mic-tx.pid"
    echo "[client] Streaming default microphone -> ${server_ip}:${MIC_PORT} (pid $!)"
}

cmd_start() {
    local server_ip="${1:-}"
    if ! command -v "$LUCH_RECV_BIN" >/dev/null 2>&1; then
        echo "[client] ERROR: $LUCH_RECV_BIN not found. Build luch-recv or set LUCH_RECV_BIN." >&2
        exit 1
    fi

    # Monitor 1 (2K 240Hz) — carries audio output + video + input
    # Using `exec -a luch-recv-2k` gives the process/window a distinct app_id/title for niri/KWin rules.
    (
        export XDG_CONFIG_HOME="$CFG_BASE/mon-2k"
        # shellcheck disable=SC2086
        exec -a luch-recv-2k "$LUCH_RECV_BIN" \
            --allow \
            --name "$MON1_NAME" \
            --display "$MON1_MODE" \
            --window native \
            $AUDIO_MODE
    ) >"$STATE_DIR/mon-2k.log" 2>&1 &
    echo $! >"$STATE_DIR/mon-2k.pid"
    echo "[client] Started ${MON1_NAME} (${MON1_MODE}, with audio) pid=$!"

    sleep 0.5

    # Monitor 2 (FHD 75Hz) — video + input only (audio -> fakesink so sound isn't doubled)
    (
        export XDG_CONFIG_HOME="$CFG_BASE/mon-fhd"
        export LUCH_RECV_AUDIO_SINK="fakesink"
        exec -a luch-recv-fhd "$LUCH_RECV_BIN" \
            --allow \
            --name "$MON2_NAME" \
            --display "$MON2_MODE" \
            --window native
    ) >"$STATE_DIR/mon-fhd.log" 2>&1 &
    echo $! >"$STATE_DIR/mon-fhd.pid"
    echo "[client] Started ${MON2_NAME} (${MON2_MODE}, video+input only) pid=$!"

    start_mic_tx "$server_ip"

    echo "[client] Logs in $STATE_DIR/*.log (check for 6-digit pairing codes on first run)."
}

cmd_stop() {
    for name in mon-2k mon-fhd mic-tx; do
        if [[ -f "$STATE_DIR/$name.pid" ]]; then
            kill "$(cat "$STATE_DIR/$name.pid")" 2>/dev/null || true
            rm -f "$STATE_DIR/$name.pid"
            echo "[client] Stopped $name"
        fi
    done
}

cmd_status() {
    for name in mon-2k mon-fhd mic-tx; do
        if [[ -f "$STATE_DIR/$name.pid" ]] && kill -0 "$(cat "$STATE_DIR/$name.pid")" 2>/dev/null; then
            echo "$name: running (pid $(cat "$STATE_DIR/$name.pid"))"
        else
            echo "$name: stopped"
        fi
    done
}

case "${1:-help}" in
    start)  cmd_start "${2:-}" ;;
    stop)   cmd_stop ;;
    status) cmd_status ;;
    *)
        echo "Usage: $0 {start <SERVER_IP>|stop|status}"
        exit 1
        ;;
esac
