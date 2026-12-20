#!/usr/bin/env bash
# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
# Installs a pinned release of cargo-about or cargo-deny on a Linux x64 CI runner, after checking its checksum.
#
#   scripts/ci-install-tool.sh cargo-about|cargo-deny
#
# Dependabot doesn't update these: bump a version together with its checksum, taken from the release's .sha256 file
# and checked against the download.
set -euo pipefail
case ${1:-} in
cargo-about)
    version=0.9.3
    sha256=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4
    ;;
cargo-deny)
    version=0.22.3
    sha256=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
    ;;
*)
    echo "usage: $0 cargo-about|cargo-deny" >&2
    exit 2
    ;;
esac
tool=$1
name=$tool-$version-x86_64-unknown-linux-musl
url=https://github.com/EmbarkStudios/$tool/releases/download/$version/$name.tar.gz
tmp=$(mktemp -d)
# github.com's release downloads can fail with a 504 for a while when GitHub's API still serves the file, and gh
# downloads through the API. The checksum below checks either download.
if ! curl -sSfL --max-time 60 -o "$tmp/$name.tar.gz" "$url"; then
    echo "::warning::Downloading $tool from github.com failed; trying GitHub's API."
    gh release download "$version" --repo "EmbarkStudios/$tool" --pattern "$name.tar.gz" --dir "$tmp" --clobber
fi
echo "$sha256  $tmp/$name.tar.gz" | sha256sum --check --quiet
tar -xzf "$tmp/$name.tar.gz" -C "$tmp" "$name/$tool"
sudo install "$tmp/$name/$tool" "/usr/local/bin/$tool"
rm -rf "$tmp"
"$tool" --version
