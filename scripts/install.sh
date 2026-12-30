#!/bin/sh
# Minimal Watchtower installer.
# Copies a built binary to "$PREFIX/bin/watchtower" (default "$HOME/.local")
# and optionally writes the default config. It
# never touches Docker, firewall, SSH or any other service.
set -eu

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
REPO_DIR=$(CDPATH= cd -- "$SCRIPT_DIR/.." && pwd)
PREFIX=${PREFIX:-"$HOME/.local"}
DEST="$PREFIX/bin/watchtower"

if [ -n "${WATCHTOWER_BIN:-}" ]; then
    BIN=$WATCHTOWER_BIN
elif [ -f "$REPO_DIR/target/x86_64-unknown-linux-musl/release/watchtower" ]; then
    BIN="$REPO_DIR/target/x86_64-unknown-linux-musl/release/watchtower"
elif [ -f "$REPO_DIR/target/release/watchtower" ]; then
    BIN="$REPO_DIR/target/release/watchtower"
else
    echo "watchtower: no release binary found under $REPO_DIR/target" >&2
    echo "build one first: cargo build --release --target x86_64-unknown-linux-musl" >&2
    exit 1
fi

if [ ! -x "$BIN" ]; then
    echo "watchtower: $BIN is not an executable file" >&2
    exit 1
fi

mkdir -p "$PREFIX/bin"
install -m 0755 "$BIN" "$DEST"
echo "installed $DEST ($("$DEST" --version))"

case ":${PATH:-}:" in
    *":$PREFIX/bin:"*) ;;
    *)
        echo "note: $PREFIX/bin is not on PATH in this shell."
        echo "      add it, for example: export PATH=\"$PREFIX/bin:\$PATH\""
        ;;
esac

if [ "${WATCHTOWER_SKIP_CONFIG:-0}" = "1" ]; then
    exit 0
fi

CONFIG_PATH=$("$DEST" config path)
if [ -f "$CONFIG_PATH" ]; then
    echo "config kept: $CONFIG_PATH"
    echo "edit it to set thresholds, collectors, backup path and action allowlist."
    exit 0
fi

if [ -t 0 ]; then
    printf 'Write the default config to %s? [Y/n] ' "$CONFIG_PATH"
    read -r answer || answer=y
    case "$answer" in
        n|N|no|NO)
            echo "config skipped. Run 'watchtower config init' when ready."
            exit 0
            ;;
    esac
    if "$DEST" config init; then
        echo "next: edit $CONFIG_PATH, then run 'watchtower snapshot' or just 'watchtower'."
    else
        echo "watchtower: config init did not complete; run 'watchtower config init' manually." >&2
    fi
else
    echo "config not written (non-interactive). Run 'watchtower config init' to create $CONFIG_PATH."
fi
