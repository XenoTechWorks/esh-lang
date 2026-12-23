#!/bin/sh
# Install the ESH toolchain on Linux or macOS. Needs Rust (cargo) and a C compiler.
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
# Build the compiler now so the first `esh` command is instant.
"$toolchain/bin/esh" --version >/dev/null
# Quote paths for shell startup files, including spaces and apostrophes.
shell_quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
bin_quoted=$(shell_quote "$ESH_HOME/bin")
cat > "$ESH_HOME/env" <<EOF
# Added by the esh installer.
case ":\$PATH:" in
    *:$bin_quoted:*) ;;
    *) export PATH=$bin_quoted:"\$PATH" ;;
esac
EOF
env_quoted=$(shell_quote "$ESH_HOME/env")
startup_line=". $env_quoted"
for profile in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
    if ! grep -Fqx "$startup_line" "$profile" 2>/dev/null; then
        printf '\n# esh toolchain\n%s\n' "$startup_line" >> "$profile"
    fi
done
# Bash login shells prefer these files over .profile when they exist.
for profile in "$HOME/.bash_profile" "$HOME/.bash_login"; do
    if [ -f "$profile" ] && ! grep -Fqx "$startup_line" "$profile"; then
        printf '\n# esh toolchain\n%s\n' "$startup_line" >> "$profile"
    fi
done
# Fish reads conf.d snippets rather than POSIX shell profiles.
fish_config=${XDG_CONFIG_HOME:-"$HOME/.config"}/fish/conf.d
mkdir -p "$fish_config"
cat > "$ESH_HOME/env.fish" <<EOF
# Added by the esh installer.
if not contains -- $bin_quoted \$PATH
    set -gx PATH $bin_quoted \$PATH
end
EOF
fish_env_quoted=$(shell_quote "$ESH_HOME/env.fish")
printf '# esh toolchain\nsource %s\n' "$fish_env_quoted" > "$fish_config/esh.fish"
case "${SHELL:-}" in
    */fish) startup_line="source $fish_env_quoted" ;;
esac
echo "Installed esh -> $ESH_HOME/bin/esh (toolchain: $toolchain)"
case ":$PATH:" in
    *":$ESH_HOME/bin:"*) ;;
    *) printf 'Open a new terminal, or enable esh now with:\n  %s\n' "$startup_line" ;;
esac
"$ESH_HOME/bin/esh" doctor || true
