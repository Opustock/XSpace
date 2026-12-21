#!/usr/bin/env bash
# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
# The steps of .github/workflows/release.yml that are worth trying by hand as well.
#
#   scripts/release.sh check <ref> <targets> <private> <notes>
#       Prints version=<version> and matrix=<JSON> for GITHUB_OUTPUT. <targets> is linux, for Linux x64 alone, or
#       all, which takes in Linux arm64 only when <private> is false.
#       For a tag, the repository must be public, <ref> must be refs/tags/v<version>, on main, and CHANGELOG.md
#       must have a section for the version, which is written to the <notes> file. A pre-release may use the
#       Unreleased section instead.
#   scripts/release.sh smoke <binary> <target> <version>
#       Runs a built binary and checks what it links to. Prints a line for the run's summary.
#   scripts/release.sh package <version> <binaries> <licenses> <out>
#       Packs each <binaries>/bin-<target>/xspace (xspace.exe for Windows) with the license files and the
#       <licenses> page into <out>/xspace-<version>-<target>.tar.gz, or .zip for Windows, writes the version into
#       copies of install/install.sh and install.ps1 there, then lists the checksums of them all in <out>/SHA256SUMS.
#       The same files give the same archives. Needs GNU tar and touch.
set -euo pipefail
export LC_ALL=C

root=$(git rev-parse --show-toplevel)
cd "$root"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

die() {
    echo "::error::$*" >&2
    exit 1
}

usage() {
    awk 'NR > 5 { if (!/^#/) exit; print }' "$0" >&2
    exit 2
}

# The lines under CHANGELOG.md's "## [<name>]" heading, up to the next heading of that level.
section() {
    awk -v head="## [$1]" '
        index($0, "## ") == 1 { if (inside) exit; inside = index($0, head) == 1; next }
        inside { print }
    ' CHANGELOG.md
}

check() {
    local ref=$1 targets=$2 private=$3 notes=$4 version tag include
    case $private in
    true | false) ;;
    *) die "private must be true or false, not '$private'" ;;
    esac
    version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "Cargo.toml has no version"
    if [[ $ref == refs/tags/* ]]; then
        tag=${ref#refs/tags/}
        # Before the matrix spends its minutes: the release job attests the archives, which GitHub's Free plan
        # allows for public repositories only.
        [[ $private == false ]] || die "The repository is private: tag a release once it's public."
        [[ $tag == "v$version" ]] || die "The tag $tag doesn't match the version in Cargo.toml, $version."
        git merge-base --is-ancestor HEAD refs/remotes/origin/main || die "The tag $tag isn't on main."
        section "$version" > "$notes"
        if ! grep -q '[^[:space:]]' "$notes" && [[ $version == *-* ]]; then
            section Unreleased > "$notes"
        fi
        grep -q '[^[:space:]]' "$notes" || die "CHANGELOG.md has nothing under [$version]."
    fi
    include='{"target":"x86_64-unknown-linux-musl","os":"ubuntu-26.04"}'
    case $targets in
    linux) ;;
    all)
        include+=',{"target":"aarch64-apple-darwin","os":"xcode-27"}'
        include+=',{"target":"x86_64-pc-windows-msvc","os":"windows-2025"}'
        if [[ $private == false ]]; then
            include+=',{"target":"aarch64-unknown-linux-musl","os":"ubuntu-26.04-arm"}'
        fi
        ;;
    *) die "targets must be linux or all, not '$targets'" ;;
    esac
    echo "version=$version"
    echo "matrix={\"include\":[$include]}"
}

smoke() {
    local bin=$1 target=$2 version=$3 settings=$scratch/settings said links
    [[ -s $bin ]] || die "There's no binary at $bin."
    # Settings and logs of their own, so a try on someone's computer leaves theirs alone. A Windows program needs
    # a Windows path.
    if command -v cygpath > /dev/null; then settings=$(cygpath -w "$settings"); fi
    export XSPACE_CONFIG_DIR=$settings
    "$bin" --version > "$scratch/version"
    said=$(head -n 1 "$scratch/version")
    [[ $said == "xspace $version" ]] || die "--version begins '$said', not 'xspace $version'."
    "$bin" about > "$scratch/about"
    # NOTICE.md term 1: the legal notices stay in the program.
    for said in version about; do
        grep -q 'Copyright © 2026 Debi Kurnia' "$scratch/$said" || die "$said has lost the copyright line."
    done
    case $target in
    *-linux-*)
        links=$(readelf -d "$bin")
        [[ $links != *NEEDED* ]] || die "It links to shared libraries."
        ;;
    *-apple-darwin)
        # The first line names the binary itself.
        links=$(otool -L "$bin" | tail -n +2 | awk '{ print $1 }')
        if grep -v -E '^/(usr/lib|System/Library)/' <<< "$links"; then
            die "It links to libraries outside the system."
        fi
        codesign -dv "$bin" 2>&1 | grep -E '^(Identifier|CodeDirectory|Signature)' >&2
        ;;
    *-windows-*)
        if grep -q -i vcruntime140 "$bin"; then die "It needs the Visual C++ runtime."; fi
        ;;
    esac
    echo "- $target: $(wc -c < "$bin" | tr -d ' ') bytes"
}

package() {
    local version=$1 bins=$2 licenses=$3 out=$4 stage=$scratch/stage epoch dir target exe name count=0
    [[ -s $licenses ]] || die "There's no license page at $licenses."
    epoch=$(git log -1 --format=%ct)
    mkdir -p "$out" "$stage"
    out=$(cd "$out" && pwd)
    for dir in "$bins"/bin-*; do
        [[ -d $dir ]] || continue
        target=${dir##*/bin-}
        case $target in
        *-windows-*) exe=xspace.exe ;;
        *) exe=xspace ;;
        esac
        [[ -s $dir/$exe ]] || die "There's no $exe in $dir."
        name=xspace-$version-$target
        mkdir "$stage/$name"
        install -m 755 "$dir/$exe" "$stage/$name/$exe"
        install -m 644 LICENSE NOTICE.md TRADEMARKS.md README.md "$licenses" "$stage/$name/"
        touch -d "@$epoch" "$stage/$name" "$stage/$name"/*
        case $target in
        *-windows-*)
            (cd "$stage" && find "$name" | sort | zip -X -9 -q -@ "$out/$name.zip")
            ;;
        *)
            tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$epoch" -C "$stage" -cf - "$name" |
                gzip -9 -n > "$out/$name.tar.gz"
            ;;
        esac
        count=$((count + 1))
    done
    ((count > 0)) || die "There are no binaries in $bins."
    # Each release's install scripts install that release.
    for name in install.sh install.ps1; do
        [[ $(grep -c '@VERSION@' "install/$name") == 1 ]] || die "install/$name should say @VERSION@ once."
        sed "s/@VERSION@/$version/" "install/$name" > "$out/$name"
    done
    (cd "$out" && sha256sum xspace-* install.sh install.ps1 > SHA256SUMS)
    ls -l "$out"
}

case ${1:-} in
check) [[ $# -eq 5 ]] || usage && check "${@:2}" ;;
smoke) [[ $# -eq 4 ]] || usage && smoke "${@:2}" ;;
package) [[ $# -eq 5 ]] || usage && package "${@:2}" ;;
*) usage ;;
esac
