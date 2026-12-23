#!/bin/sh
# Exercise install.sh without touching the real shell configuration: it runs
# against a throwaway HOME (with quotes and dollars in its path) and checks
# that every startup file activates `esh` exactly once, including Fish.
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
fail() { echo "installer test failed: $*" >&2; exit 1; }

# POSIX shells.
home="$scratch/home with 'quotes' \$dollars"
mkdir -p "$home"
echo '# existing config' > "$home/.bash_profile"
for _ in 1 2; do
    env -u ESH_REPO HOME="$home" ESH_HOME="$home/tool chain" XDG_CONFIG_HOME="$home/.config" \
        "$root/install.sh" > "$scratch/out" 2>&1 || { cat "$scratch/out"; fail "install.sh exited non-zero"; }
done
for name in .profile .bashrc .zshrc .bash_profile; do
    count=$(grep -c '# esh toolchain' "$home/$name")
    [ "$count" = 1 ] || fail "$name has $count esh blocks"
    version=$(cd "$scratch" && env HOME="$home" ESH_HOME="$home/tool chain" PATH=/usr/bin:/bin:"$(dirname "$(command -v cargo 2>/dev/null || echo /usr/bin/cargo)")" \
        sh -c '. "$1"; . "$1"; esh --version' sh "$home/$name") || fail "activation through $name"
    case "$version" in "esh "*) ;; *) fail "unexpected version output from $name: $version" ;; esac
done

# Fish.
if command -v fish >/dev/null 2>&1; then
    fhome="$scratch/fish 'home' \$test"
    mkdir -p "$fhome"
    config="$fhome/custom config"
    for _ in 1 2; do
        env -u ESH_REPO HOME="$fhome" ESH_HOME="$fhome/.esh" XDG_CONFIG_HOME="$config" SHELL="$(command -v fish)" \
            "$root/install.sh" > "$scratch/fish-out" 2>&1 || { cat "$scratch/fish-out"; fail "install.sh (fish) exited non-zero"; }
    done
    activation=$(sed -n 's/^  \(source .*\)$/\1/p' "$scratch/fish-out" | head -n 1)
    [ -n "$activation" ] || fail "no fish activation line printed"
    export HOME="$fhome" ESH_HOME="$fhome/.esh" XDG_CONFIG_HOME="$config"
    version=$(cd "$scratch" && fish --no-config -c "$activation; $activation; esh --version") || fail "fish activation"
    case "$version" in "esh "*) ;; *) fail "fish activation output: $version" ;; esac
    version=$(cd "$scratch" && fish -c 'esh --version') || fail "fish startup"
    case "$version" in "esh "*) ;; *) fail "fish startup output: $version" ;; esac
    [ "$(grep -c 'source ' "$config/fish/conf.d/esh.fish")" = 1 ] || fail "esh.fish duplicated"
fi
echo "installer tests passed"
