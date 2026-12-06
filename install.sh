#!/bin/sh
# Install the ʃ# toolchain on Linux or macOS.
#   ./install.sh                 install this checkout (symlink, so `esh update` works)
#   ESH_REPO=<git url> sh install.sh   clone a fresh toolchain into ~/.esh/toolchain
set -eu
ESH_HOME=${ESH_HOME:-"$HOME/.esh"}
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
mkdir -p "$ESH_HOME/bin"
if [ -n "${ESH_REPO:-}" ]; then
    toolchain="$ESH_HOME/toolchain"
    if [ -d "$toolchain/.git" ]; then
        git -C "$toolchain" pull --ff-only
    else
        git clone --branch "${ESH_CHANNEL:-nightly}" "$ESH_REPO" "$toolchain"
    fi
else
    toolchain="$here"
fi
ln -sf "$toolchain/bin/esh" "$ESH_HOME/bin/esh"
echo "Installed esh -> $ESH_HOME/bin/esh (toolchain: $toolchain)"
case ":$PATH:" in
    *":$ESH_HOME/bin:"*) ;;
    *) echo "Add this to your shell profile:  export PATH=\"$ESH_HOME/bin:\$PATH\"" ;;
esac
"$ESH_HOME/bin/esh" doctor || true
