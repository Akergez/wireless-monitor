#!/usr/bin/env bash
# Bootstrap & build script for wireless-monitor (Luch + biri/niri + PipeWire)
#
# Usage:
#   ./build.sh client              Clone luch-linux, apply patch, build luch-recv
#   ./build.sh server              Clone luch-linux & biri, apply patch, build luchd, luchctl, biri
#   ./build.sh gui                 Build all-in-one fiber GUI (wireless-monitor-gui)
#   ./build.sh all                 Build server, client, and GUI binaries
#
# Options:
#   --skip-biri                    Skip cloning/building biri on server
#   --install                      Also install biri + uinput rule (uses sudo) on server
#
# Environment overrides:
#   LUCH_REPO   Git URL for luch-linux (default: https://github.com/Luch-stream/luch-linux.git)
#   BIRI_REPO   Git URL for biri       (default: https://github.com/barrulus/biri.git)
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PATCH_FILE="$ROOT_DIR/wireless-monitor/luch-linux-wireless-monitor.patch"
LUCH_DIR="$ROOT_DIR/luch-linux"
BIRI_DIR="$ROOT_DIR/biri"

LUCH_REPO="${LUCH_REPO:-https://github.com/Luch-stream/luch-linux.git}"
BIRI_REPO="${BIRI_REPO:-https://github.com/barrulus/biri.git}"

MODE="${1:-}"
shift || true

SKIP_BIRI=0
DO_INSTALL=0
for arg in "$@"; do
    case "$arg" in
        --skip-biri) SKIP_BIRI=1 ;;
        --install)   DO_INSTALL=1 ;;
        -h|--help)   MODE="help" ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 2
            ;;
    esac
done

usage() {
    cat <<EOF
Usage: $0 {client|server|gui|all} [--skip-biri] [--install]

Targets:
  client   Clone luch-linux, apply minimal patch, build luch-recv (receiver for 2nd PC)
  server   Clone luch-linux & biri, apply minimal patch, build luchd, luchctl, and biri
  gui      Build all-in-one fiber GUI (wireless-monitor-gui)
  all      Build server, client, and GUI binaries

Options:
  --skip-biri   Do not clone/build biri (if already installed)
  --install     Install biri to /usr/local/bin/niri (+ niri-virtual) and uinput udev rule (sudo)
EOF
}

clone_and_patch_luch() {
    if [[ ! -d "$LUCH_DIR/.git" ]]; then
        echo "[build] Cloning luch-linux from $LUCH_REPO ..."
        git clone --depth 1 "$LUCH_REPO" "$LUCH_DIR"
    else
        echo "[build] Using existing luch-linux checkout at $LUCH_DIR"
    fi

    if [[ ! -f "$PATCH_FILE" ]]; then
        echo "[build] ERROR: patch file not found: $PATCH_FILE" >&2
        exit 1
    fi

    if git -C "$LUCH_DIR" apply --reverse --check "$PATCH_FILE" 2>/dev/null; then
        echo "[build] Patch already applied to luch-linux."
    else
        echo "[build] Resetting luch-linux working tree and applying $PATCH_FILE ..."
        git -C "$LUCH_DIR" checkout -- .
        git -C "$LUCH_DIR" clean -fd luch-recv/src/wayland_host.rs 2>/dev/null || true
        git -C "$LUCH_DIR" apply "$PATCH_FILE"
    fi
}

build_client() {
    clone_and_patch_luch
    echo "[build] Building luch-recv (release)..."
    cargo build --release --locked -p luch-recv --manifest-path "$LUCH_DIR/Cargo.toml"
    echo "[build] Client ready: $LUCH_DIR/target/release/luch-recv"
    echo "        Run on client PC:"
    echo "        LUCH_RECV_BIN=\"$LUCH_DIR/target/release/luch-recv\" \"$ROOT_DIR/wireless-monitor/client/wireless-monitor-client.sh\" start <SERVER_IP>"
}

build_server() {
    clone_and_patch_luch
    echo "[build] Building luchd and luchctl (release)..."
    cargo build --release --locked -p luchd -p luchctl --manifest-path "$LUCH_DIR/Cargo.toml"
    echo "[build] Server Luch binaries ready: $LUCH_DIR/target/release/{luchd,luchctl}"

    if [[ "$SKIP_BIRI" -eq 0 ]]; then
        if [[ ! -d "$BIRI_DIR/.git" ]]; then
            echo "[build] Cloning biri from $BIRI_REPO ..."
            git clone --depth 1 "$BIRI_REPO" "$BIRI_DIR"
        else
            echo "[build] Using existing biri checkout at $BIRI_DIR"
        fi
        echo "[build] Building biri (release)..."
        cargo build --release --locked --manifest-path "$BIRI_DIR/Cargo.toml"
        echo "[build] biri ready: $BIRI_DIR/target/release/niri"
    fi

    if [[ "$DO_INSTALL" -eq 1 ]]; then
        if [[ "$SKIP_BIRI" -eq 0 && -x "$BIRI_DIR/target/release/niri" ]]; then
            echo "[build] Installing biri to /usr/local/bin/niri and /usr/local/bin/niri-virtual..."
            sudo install -m 755 "$BIRI_DIR/target/release/niri" /usr/local/bin/niri
            sudo ln -sf /usr/local/bin/niri /usr/local/bin/niri-virtual
        fi
        echo "[build] Installing uinput udev rule..."
        sudo cp "$ROOT_DIR/wireless-monitor/server/99-luch-uinput.rules" /etc/udev/rules.d/
        sudo usermod -aG input "$USER"
        sudo modprobe uinput || true
        sudo udevadm control --reload-rules
        sudo udevadm trigger --name-match=uinput || true
        if command -v firewall-cmd >/dev/null 2>&1; then
            echo "[build] Opening UDP 47900 in firewalld for PipeWire RTP mic..."
            sudo firewall-cmd --add-port=47900/udp --permanent || true
            sudo firewall-cmd --reload || true
        fi
        echo "[build] System setup complete. Re-login into Niri/biri session to apply."
    else
        echo "[build] Next (one-time on server):"
        echo "        $0 server --install   # or see wireless-monitor/README.md"
    fi
}

build_gui() {
    echo "[build] Building wireless-monitor-gui (fiber, release)..."
    cargo build --release --manifest-path "$ROOT_DIR/wireless-monitor-gui/Cargo.toml"
    echo "[build] GUI ready: $ROOT_DIR/wireless-monitor-gui/target/release/wireless-monitor-gui"
}

case "$MODE" in
    client) build_client ;;
    server) build_server ;;
    gui)    build_gui ;;
    all)
        build_server
        build_client
        build_gui
        ;;
    ""|help|-h|--help)
        usage
        ;;
    *)
        echo "Unknown target: $MODE" >&2
        usage
        exit 2
        ;;
esac
