#!/bin/sh
# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
#
# Installs XSpace on macOS and Linux:
#
#   curl -LsSf https://github.com/Opustock/XSpace/releases/latest/download/install.sh | sh
#
# The copy attached to a release installs that release: xspace into ~/.local/bin and its license files into
# ~/.local/share/doc/xspace. When ~/.local/bin isn't on PATH, a line in the shell's startup file adds it.
# XSPACE_INSTALL_URL takes the files from somewhere else, such as a local server in a test.
#
# Nothing runs until the last line calls main, so a download cut short changes nothing.
set -eu

# Written in by scripts/release.sh package.
version='@VERSION@'
site=https://github.com/Opustock/XSpace

say() {
    printf '%s\n' "$*"
}

fail() {
    printf 'xspace install: %s\n' "$*" >&2
    exit 1
}

need() {
    command -v "$1" > /dev/null 2>&1 || fail "Installing XSpace needs $1."
}

# A path as the user would type it, with ~ for their home folder.
show() {
    case $1 in
    "$HOME"/*) printf '~%s\n' "${1#"$HOME"}" ;;
    *) printf '%s\n' "$1" ;;
    esac
}

# The release's name for this system.
detect_target() {
    case $(uname -s) in
    Darwin)
        # A shell under Rosetta says x86_64 on Apple silicon too.
        if [ "$(uname -m)" = arm64 ] || [ "$(sysctl -n hw.optional.arm64 2> /dev/null)" = 1 ]; then
            echo aarch64-apple-darwin
        else
            fail "XSpace needs a Mac with Apple silicon."
        fi
        ;;
    Linux)
        case $(uname -m) in
        x86_64 | amd64) echo x86_64-unknown-linux-musl ;;
        aarch64 | arm64) echo aarch64-unknown-linux-musl ;;
        *) fail "There's no XSpace for Linux on $(uname -m) yet. See $site#build-from-source" ;;
        esac
        ;;
    MINGW* | MSYS* | CYGWIN*) fail "On Windows, install XSpace from PowerShell: see $site#install" ;;
    *) fail "There's no XSpace for $(uname -s) yet. See $site#build-from-source" ;;
    esac
}

fetch() {
    if [ -n "${XSPACE_INSTALL_URL:-}" ]; then
        curl -fsSL -o "$2" "$1"
    else
        # HTTPS only, through GitHub's redirect to its download servers as well.
        curl --proto =https --proto-redir =https --tlsv1.2 --retry 3 -fsSL -o "$2" "$1"
    fi || fail "Couldn't download $1"
}

checksum() {
    if command -v sha256sum > /dev/null 2>&1; then
        sha256sum "$1"
    else
        shasum -a 256 "$1"
    fi | awk '{ print $1 }'
}

# The file a new terminal's shell reads its settings from, or nothing for a shell this script doesn't know.
startup_file() {
    shell=${SHELL:-}
    case ${shell##*/} in
    zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
    bash)
        if [ "$(uname -s)" = Darwin ]; then
            # Terminal starts login shells, which read the first of these that exists.
            for name in .bash_profile .bash_login .profile; do
                if [ -f "$HOME/$name" ]; then
                    echo "$HOME/$name"
                    return
                fi
            done
            echo "$HOME/.bash_profile"
        else
            echo "$HOME/.bashrc"
        fi
        ;;
    sh | dash | ksh | mksh | ash) echo "$HOME/.profile" ;;
    esac
}

main() {
    case $version in
    *@*) fail "This copy of the script isn't from a release. Use the command at $site#install" ;;
    esac
    [ -n "${HOME:-}" ] || fail "HOME isn't set."
    # Under sudo, files in the user's home would end up root's, and later updates couldn't replace them.
    if [ "$(id -u)" = 0 ] && [ -n "${SUDO_USER:-}" ]; then
        fail "Run it without sudo: XSpace installs into your own home folder."
    fi
    need curl
    need tar
    if ! command -v sha256sum > /dev/null 2>&1 && ! command -v shasum > /dev/null 2>&1; then
        fail "Installing XSpace needs sha256sum or shasum."
    fi
    target=$(detect_target) || exit 1
    url=${XSPACE_INSTALL_URL:-$site/releases/download/v$version}
    archive=xspace-$version-$target.tar.gz
    bin=$HOME/.local/bin
    doc=$HOME/.local/share/doc/xspace

    # With a template, since macOS's mktemp ignores TMPDIR without one.
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/xspace.XXXXXX") || fail "Couldn't make a temporary folder."
    trap 'rm -rf "$tmp" "$bin/.xspace.new"' EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM

    say "Downloading XSpace $version for $target..."
    fetch "$url/$archive" "$tmp/$archive"
    fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS"
    want=$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1; exit }' "$tmp/SHA256SUMS")
    [ -n "$want" ] || fail "SHA256SUMS doesn't list $archive. Nothing was changed."
    [ "$(checksum "$tmp/$archive")" = "$want" ] ||
        fail "The download of $archive is damaged: its checksum doesn't match SHA256SUMS. Nothing was changed."
    tar -xzf "$tmp/$archive" -C "$tmp" || fail "Couldn't unpack $archive."
    src=$tmp/xspace-$version-$target
    [ -f "$src/xspace" ] || fail "$archive has no xspace in it."

    # A different program than the one installed: on macOS, the Keychain asks again before it reads a password.
    changed=false
    if [ -e "$bin/xspace" ] && ! cmp -s "$src/xspace" "$bin/xspace"; then changed=true; fi
    mkdir -p "$bin" "$doc" || fail "Couldn't make $bin and $doc."
    for name in LICENSE NOTICE.md TRADEMARKS.md README.md THIRD_PARTY_LICENSES.html; do
        cp "$src/$name" "$doc/$name" || fail "Couldn't copy $name into $doc."
    done
    # Renamed over the old one: Linux won't let anything write to a program while it runs, and a copy that breaks off
    # leaves no half-written program behind.
    {
        cp "$src/xspace" "$bin/.xspace.new" && chmod 755 "$bin/.xspace.new" &&
            mv -f "$bin/.xspace.new" "$bin/xspace"
    } || fail "Couldn't install xspace in $bin."
    say "Installed XSpace $version: $(show "$bin/xspace")"

    # shellcheck disable=SC2016 # The startup file expands it.
    line='export PATH="$HOME/.local/bin:$PATH"'
    case ":${PATH:-}:" in
    *":$bin:"*) next="Run: xspace" ;;
    *)
        rc=$(startup_file)
        if [ -z "$rc" ]; then
            next="Add $(show "$bin") to your PATH, then run: xspace"
        elif grep -qxF "$line" "$rc" 2> /dev/null; then
            next="Open a new terminal, then run: xspace"
        elif { printf '\n# Added by the XSpace installer\n%s\n' "$line" >> "$rc"; } 2> /dev/null; then
            next="Added $(show "$bin") to PATH in $(show "$rc"). Open a new terminal, then run: xspace"
        else
            next="Couldn't write to $(show "$rc"). Add $(show "$bin") to your PATH, then run: xspace"
        fi
        ;;
    esac

    other=$(command -v xspace 2> /dev/null || true)
    if [ -n "$other" ] && [ "$other" != "$bin/xspace" ]; then
        say "Another xspace is at $other. Remove one of them, so you know which one runs."
    fi
    if [ "$changed" = true ] && [ "$(uname -s)" = Darwin ]; then
        say "macOS asks before this version first reads each saved password: enter your login keychain password"
        say "(usually your Mac's password) and choose Always Allow."
    fi
    say "$next"
}

main
