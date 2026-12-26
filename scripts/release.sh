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
#   scripts/release.sh try-install <dist>
#       Tries <dist>/install.sh, as packed, with this system's archive in <dist>, served from a local web server:
#       new installs for each kind of shell, a second install, a damaged, a missing and an unlisted download, the
#       script cut short, another xspace on PATH and the systems it turns away. Every install gets a home folder of
#       its own, so the real one is left alone. Prints a line for the run's summary.
#   scripts/release.sh formula <version> <sums> [<url>]
#       Prints the Homebrew formula for the archives that <sums> lists, as SHA256SUMS does, which are found at <url>:
#       the release's downloads on GitHub unless it's given. <sums> must list macOS's and both Linux archives.
#   scripts/release.sh try-formula <dist>
#       Installs the formula for <dist>, with file:// links to its archives, from a tap made for the purpose, then
#       tests it, audits the formula as it will be published, and uninstalls it. It changes Homebrew, so it runs
#       on CI only. Prints a line for the run's summary.
set -euo pipefail
export LC_ALL=C

root=$(git rev-parse --show-toplevel)
cd "$root"
scratch=$(mktemp -d)
# Programs started in the background, such as try-install's web server.
pids=()
cleanup() {
    if ((${#pids[@]} > 0)); then kill "${pids[@]}" 2> /dev/null || true; fi
    rm -rf "$scratch"
}
trap cleanup EXIT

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
    check_server_start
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

sha256() {
    if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | awk '{ print $1 }'
}

start_server() {
    python3 -u -m http.server --bind 127.0.0.1 --directory "$1" 0 >> "$scratch/server.log" 2>&1 &
    pids+=($!)
}

# Serves <dir> on a free port of 127.0.0.1 until the script ends, at the address it puts in base.
serve() {
    local port='' i
    # The first poll can run before the background shell opens its output.
    : > "$scratch/server.log"
    start_server "$1"
    for ((i = 0; i < 100; i++)); do
        port=$(sed -n 's/.* port \([0-9][0-9]*\) .*/\1/p' "$scratch/server.log")
        [[ -n $port ]] && break
        sleep 0.1
    done
    [[ -n $port ]] || die "The local web server didn't start."
    base=http://127.0.0.1:$port
}

# Exercise the first poll before the child runs, regardless of how the host schedules it.
check_server_start() (
    start_server() { :; }
    sleep() { echo 'Serving HTTP on 127.0.0.1 port 12345 ...' >> "$scratch/server.log"; }
    serve "$scratch"
    [[ $base == http://127.0.0.1:12345 ]] || die "Didn't pick up the server's port after the first poll."
)

# Pipes install.sh from the server's <where> folder into <sh>, as the README says, for the home folder <home>. More
# arguments are variables for its environment, such as SHELL=/bin/zsh, overriding the defaults. What it says goes
# to $scratch/said.
installs() {
    local home=$1 sh=$2 where=$3
    shift 3
    curl -fsSL "$base/$where/install.sh" |
        env -i HOME="$home" PATH="$system_path" SHELL=/bin/sh TMPDIR="$scratch/tmp" XSPACE_INSTALL_URL="$base/$where" \
            "$@" "$sh" > "$scratch/said" 2>&1
}

# Whether the installer cleared away the temporary folder it made.
cleared() {
    [[ -z $(ls -A "$scratch/tmp") ]]
}

# Stops with what the installer said when the command fails.
expect() {
    local about=$1
    shift
    checks=$((checks + 1))
    if ! "$@" 2> /dev/null; then
        sed 's/^/    /' "$scratch/said" >&2
        die "try-install: $about"
    fi
}

not() {
    ! "$@"
}

# How many lines of <file> are the installer's PATH line.
path_lines() {
    grep -c -x -F "$path_line" "$1" 2> /dev/null || true
}

version_of() {
    XSPACE_CONFIG_DIR=$scratch/settings "$1" --version 2> /dev/null | head -n 1
}

# A uname and sysctl on PATH that describe another system.
pretend() {
    mkdir -p "$scratch/pretend"
    # shellcheck disable=SC2016 # $1 is the shim's own.
    printf '#!/bin/sh\ncase $1 in -s) echo %s ;; -m) echo %s ;; esac\n' "$1" "$2" > "$scratch/pretend/uname"
    printf '#!/bin/sh\necho %s\n' "${3:-}" > "$scratch/pretend/sysctl"
    chmod 755 "$scratch/pretend/uname" "$scratch/pretend/sysctl"
}

try_install() {
    local dist version target archive home where size cut sleeper before rc_bash item shell rc
    dist=$(cd "$1" && pwd)
    version=$(written_version "$dist")
    case $(uname -s)/$(uname -m) in
    Darwin/arm64) target=aarch64-apple-darwin rc_bash=.bash_profile ;;
    Linux/x86_64) target=x86_64-unknown-linux-musl rc_bash=.bashrc ;;
    Linux/aarch64) target=aarch64-unknown-linux-musl rc_bash=.bashrc ;;
    *) die "There's no archive to try on $(uname -s) $(uname -m)." ;;
    esac
    archive=xspace-$version-$target.tar.gz
    [[ -s $dist/$archive ]] || die "There's no $archive in $dist."
    checks=0
    system_path=/usr/bin:/bin:/usr/sbin:/sbin
    # shellcheck disable=SC2016 # As the startup file holds it.
    path_line='export PATH="$HOME/.local/bin:$PATH"'

    # The release as packed, and the same with the archive damaged, missing or missing from SHA256SUMS.
    mkdir -p "$scratch/web/good" "$scratch/web/damaged" "$scratch/web/missing" "$scratch/web/unlisted"
    cp "$dist/install.sh" "$dist/SHA256SUMS" "$dist/$archive" "$scratch/web/good/"
    cp "$scratch/web/good/"* "$scratch/web/damaged/"
    printf x >> "$scratch/web/damaged/$archive"
    cp "$dist/install.sh" "$dist/SHA256SUMS" "$scratch/web/missing/"
    cp "$dist/install.sh" "$dist/$archive" "$scratch/web/unlisted/"
    grep -v -F "$archive" "$dist/SHA256SUMS" > "$scratch/web/unlisted/SHA256SUMS" || true
    serve "$scratch/web"
    mkdir "$scratch/tmp"

    # A new install for each kind of login shell. fish isn't one the script writes to.
    for item in zsh:.zshrc bash:$rc_bash sh:.profile fish:; do
        shell=${item%%:*} rc=${item#*:} home=$scratch/home-$shell
        mkdir "$home"
        expect "$shell: installs" installs "$home" sh good SHELL="/bin/$shell"
        expect "$shell: runs" test "$(version_of "$home/.local/bin/xspace")" = "xspace $version"
        for name in LICENSE NOTICE.md TRADEMARKS.md README.md THIRD_PARTY_LICENSES.html; do
            expect "$shell: $name" test -s "$home/.local/share/doc/xspace/$name"
        done
        expect "$shell: only xspace in ~/.local/bin" test "$(ls -A "$home/.local/bin")" = xspace
        if [[ -n $rc ]]; then
            expect "$shell: one PATH line in $rc" test "$(path_lines "$home/$rc")" = 1
            expect "$shell: names $rc" grep -q "Added ~/.local/bin to PATH in ~/$rc" "$scratch/said"
        else
            expect "$shell: no startup file" test "$(ls -A "$home")" = .local
            expect "$shell: says to add it" grep -q "Add ~/.local/bin to your PATH" "$scratch/said"
        fi
        expect "$shell: cleared its temporary folder" cleared
    done

    # Other shells running the script.
    for shell in bash dash; do
        command -v "$shell" > /dev/null || continue
        home=$scratch/home-run-by-$shell
        mkdir "$home"
        expect "run by $shell: installs" installs "$home" "$shell" good SHELL=/bin/zsh
        expect "run by $shell: runs" test "$(version_of "$home/.local/bin/xspace")" = "xspace $version"
    done

    home=$scratch/home-zdotdir
    mkdir -p "$home/zsh"
    expect "ZDOTDIR: installs" installs "$home" sh good SHELL=/bin/zsh ZDOTDIR="$home/zsh"
    expect "ZDOTDIR: its .zshrc" test "$(path_lines "$home/zsh/.zshrc")" = 1
    expect "ZDOTDIR: not ~/.zshrc" test ! -e "$home/.zshrc"

    if [[ $target == *-apple-darwin ]]; then
        # bash reads the first of .bash_profile, .bash_login and .profile: a new .bash_profile would hide .profile.
        home=$scratch/home-bash-profile
        mkdir "$home"
        echo '# Theirs' > "$home/.profile"
        expect "bash with ~/.profile: installs" installs "$home" sh good SHELL=/bin/bash
        expect "bash with ~/.profile: uses it" test "$(path_lines "$home/.profile")" = 1
        expect "bash with ~/.profile: no .bash_profile" test ! -e "$home/.bash_profile"
    fi

    home=$scratch/home-on-path
    mkdir "$home"
    expect "on PATH: installs" installs "$home" sh good SHELL=/bin/zsh PATH="$home/.local/bin:$system_path"
    expect "on PATH: no startup file" test "$(ls -A "$home")" = .local
    expect "on PATH: says run" grep -qx "Run: xspace" "$scratch/said"

    # Installing again replaces the program, and leaves PATH alone.
    home=$scratch/home-zsh
    echo 'not a program' > "$home/.local/bin/xspace"
    expect "again: installs" installs "$home" sh good SHELL=/bin/zsh
    expect "again: replaced" test "$(version_of "$home/.local/bin/xspace")" = "xspace $version"
    expect "again: still one PATH line" test "$(path_lines "$home/.zshrc")" = 1
    expect "again: says open a terminal" grep -qx "Open a new terminal, then run: xspace" "$scratch/said"
    if [[ $target == *-apple-darwin ]]; then
        expect "again: Keychain" grep -q "choose Always Allow" "$scratch/said"
        # The same program again doesn't bring the Keychain's question back.
        expect "same again: installs" installs "$home" sh good SHELL=/bin/zsh
        expect "same again: no Keychain" not grep -q "Always Allow" "$scratch/said"
    fi

    home=$scratch/home-read-only
    mkdir "$home"
    touch "$home/.zshrc"
    chmod 444 "$home/.zshrc"
    expect "read-only .zshrc: installs" installs "$home" sh good SHELL=/bin/zsh
    expect "read-only .zshrc: says so" grep -q "Couldn't write to ~/.zshrc. Add ~/.local/bin to your" "$scratch/said"
    expect "read-only .zshrc: no shell error" not grep -q "Permission denied" "$scratch/said"

    # A download that fails changes nothing.
    home=$scratch/home-zsh
    before=$(sha256 "$home/.local/bin/xspace")
    for item in "damaged:is damaged" "missing:Couldn't download" "unlisted:doesn't list"; do
        where=${item%%:*}
        expect "$where: fails" not installs "$home" sh "$where" SHELL=/bin/zsh
        expect "$where: says why" grep -q "${item#*:}" "$scratch/said"
        expect "$where: keeps xspace" test "$(sha256 "$home/.local/bin/xspace")" = "$before"
        expect "$where: leaves nothing" test "$(ls -A "$home/.local/bin")" = xspace
        expect "$where: one PATH line" test "$(path_lines "$home/.zshrc")" = 1
        expect "$where: cleared its temporary folder" cleared
    done

    # A download cut short runs nothing, wherever it breaks off.
    size=$(wc -c < "$dist/install.sh")
    for cut in 10 20 30 40 50 60 70 80 90 99; do
        home=$scratch/home-cut-$cut
        mkdir "$home"
        head -c $((size * cut / 100)) "$dist/install.sh" |
            env -i HOME="$home" PATH="$system_path" SHELL=/bin/zsh XSPACE_INSTALL_URL="$base/good" sh \
                > "$scratch/said" 2>&1 || true
        expect "cut at $cut%: changes nothing" test -z "$(ls -A "$home")"
    done
    home=$scratch/home-cut-last-line
    mkdir "$home"
    sed '$d' "$dist/install.sh" |
        env -i HOME="$home" PATH="$system_path" SHELL=/bin/zsh XSPACE_INSTALL_URL="$base/good" sh \
            > "$scratch/said" 2>&1 || true
    expect "all but the last line: changes nothing" test -z "$(ls -A "$home")"

    home=$scratch/home-other
    mkdir -p "$home" "$scratch/other"
    printf '#!/bin/sh\n' > "$scratch/other/xspace"
    chmod 755 "$scratch/other/xspace"
    expect "another xspace: installs" installs "$home" sh good SHELL=/bin/zsh PATH="$scratch/other:$system_path"
    expect "another xspace: says so" grep -q "Another xspace is at $scratch/other/xspace" "$scratch/said"

    if [[ $target == *-linux-* ]]; then
        # Linux refuses to write to a program while it runs. dash stands in for xspace: it runs whatever its name, and
        # with a command after sleep it waits for sleep rather than becoming it.
        home=$scratch/home-running
        mkdir -p "$home/.local/bin"
        cp "$(command -v dash)" "$home/.local/bin/xspace"
        "$home/.local/bin/xspace" -c 'sleep 60; :' &
        sleeper=$!
        pids+=("$sleeper")
        expect "while it runs: installs" installs "$home" sh good SHELL=/bin/zsh
        expect "while it runs: it ran throughout" kill -0 "$sleeper"
        kill "$sleeper" 2> /dev/null || true
        expect "while it runs: replaced" test "$(version_of "$home/.local/bin/xspace")" = "xspace $version"
    fi

    # Under sudo the installer stops, since the user's home would get files only root can change. Plain root, as in
    # a container, installs.
    mkdir -p "$scratch/root"
    printf '#!/bin/sh\necho 0\n' > "$scratch/root/id"
    chmod 755 "$scratch/root/id"
    home=$scratch/home-sudo
    mkdir "$home"
    expect "sudo: refused" not installs "$home" sh good PATH="$scratch/root:$system_path" SUDO_USER=someone
    expect "sudo: says why" grep -q "without sudo" "$scratch/said"
    expect "sudo: changes nothing" test -z "$(ls -A "$home")"
    home=$scratch/home-root
    mkdir "$home"
    expect "root: installs" installs "$home" sh good SHELL=/bin/sh PATH="$scratch/root:$system_path"

    # Systems it turns away, before downloading anything.
    for item in "Darwin x86_64 0:Apple silicon" "Linux riscv64 :Linux on riscv64" \
        "MINGW64_NT-10.0 x86_64 :from PowerShell" "FreeBSD amd64 :for FreeBSD"; do
        # shellcheck disable=SC2086 # Three words: uname -s, uname -m and sysctl's answer.
        pretend ${item%%:*}
        home=$scratch/home-turned-away
        rm -rf "$home"
        mkdir "$home"
        expect "${item%%:*}: turned away" not installs "$home" sh good PATH="$scratch/pretend:$system_path"
        expect "${item%%:*}: says why" grep -q "${item#*:}" "$scratch/said"
        expect "${item%%:*}: changes nothing" test -z "$(ls -A "$home")"
    done
    if [[ $target == *-apple-darwin ]]; then
        # A shell under Rosetta on Apple silicon.
        pretend Darwin x86_64 1
        home=$scratch/home-rosetta
        mkdir "$home"
        expect "Rosetta: installs" installs "$home" sh good PATH="$scratch/pretend:$system_path"
        expect "Rosetta: Apple silicon build" test "$(version_of "$home/.local/bin/xspace")" = "xspace $version"
    fi

    echo "- install.sh on $target: $checks checks passed"
}

# The version written into <dist>/install.sh.
written_version() {
    local version
    version=$(sed -n "s/^version='\(.*\)'\$/\1/p" "$1/install.sh")
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "$1/install.sh has no version written in."
    echo "$version"
}

formula() {
    local version=$1 sums=$2 url=${3:-https://github.com/Opustock/XSpace/releases/download/v$1} mac x64 arm
    [[ -s $sums ]] || die "There's no $sums."
    mac=$(awk -v name="xspace-$version-aarch64-apple-darwin.tar.gz" '$2 == name { print $1 }' "$sums")
    x64=$(awk -v name="xspace-$version-x86_64-unknown-linux-musl.tar.gz" '$2 == name { print $1 }' "$sums")
    arm=$(awk -v name="xspace-$version-aarch64-unknown-linux-musl.tar.gz" '$2 == name { print $1 }' "$sums")
    [[ -n $mac && -n $x64 && -n $arm ]] || die "$sums lacks macOS's or a Linux archive."
    # The macOS archive is the formula's own url, which on_linux replaces. Homebrew's style checks keep url out of a
    # top-level on_macos block; an on_arm block inside one would leave Intel Macs with "formula requires at least a
    # URL" instead of depends_on's message; and OS.mac? reads the real system, so a Linux Homebrew that loads the
    # formula as macOS, as it does when checking a tap, would find no url at all.
    cat << EOF
# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see https://github.com/Opustock/XSpace/blob/main/NOTICE.md.
# Written for each release by scripts/release.sh in https://github.com/Opustock/XSpace.

class Xspace < Formula
  desc "Terminal workspace for microstock contributors"
  homepage "https://github.com/Opustock/XSpace"
  url "$url/xspace-$version-aarch64-apple-darwin.tar.gz"
  sha256 "$mac"
  license "GPL-3.0-only"

  on_macos do
    depends_on arch: :arm64
  end

  on_linux do
    on_arm do
      url "$url/xspace-$version-aarch64-unknown-linux-musl.tar.gz"
      sha256 "$arm"
    end

    on_intel do
      url "$url/xspace-$version-x86_64-unknown-linux-musl.tar.gz"
      sha256 "$x64"
    end
  end
EOF
    cat << 'EOF'

  def install
    bin.install "xspace"
    # Homebrew keeps LICENSE, NOTICE.md and README.md by itself.
    prefix.install "TRADEMARKS.md", "THIRD_PARTY_LICENSES.html"
  end

  def caveats
    return unless OS.mac?

    <<~EOS
      macOS asks before each new version of XSpace first reads a saved password:
      enter your login keychain password (usually your Mac's password) and choose Always Allow.
    EOS
  end

  test do
    assert_match "xspace #{version}", shell_output("#{bin}/xspace --version")
  end
end
EOF
}

try_formula() {
    local dist version brew target tapped installed took line candidate each
    [[ ${CI:-} == true ]] || die "try-formula changes Homebrew, so it runs on CI only."
    dist=$(cd "$1" && pwd)
    version=$(written_version "$dist")
    brew=$(command -v brew || true)
    for candidate in /opt/homebrew/bin/brew /home/linuxbrew/.linuxbrew/bin/brew; do
        if [[ -z $brew && -x $candidate ]]; then brew=$candidate; fi
    done
    [[ -n $brew ]] || die "There's no Homebrew on this runner."
    export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_INSTALL_CLEANUP=1
    case $(uname -s)/$(uname -m) in
    Darwin/arm64) target=aarch64-apple-darwin ;;
    Linux/x86_64) target=x86_64-unknown-linux-musl ;;
    Linux/aarch64) target=aarch64-unknown-linux-musl ;;
    *) die "There's no archive to try on $(uname -s) $(uname -m)." ;;
    esac
    mkdir -p "$scratch/archive"
    tar -xzf "$dist/xspace-$version-$target.tar.gz" -C "$scratch/archive"
    # A formula names every target, and a run may build only some. Homebrew reads the other targets' lines without
    # downloading them, so their archives get a stand-in checksum.
    for each in aarch64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
        line=$(awk -v name="xspace-$version-$each.tar.gz" '$2 == name' "$dist/SHA256SUMS")
        echo "${line:-$(printf '%064d' 0)  xspace-$version-$each.tar.gz}"
    done > "$scratch/every-target"

    mkdir -p "$scratch/homebrew-tap/Formula"
    formula "$version" "$scratch/every-target" "file://$dist" > "$scratch/homebrew-tap/Formula/xspace.rb"
    git -C "$scratch/homebrew-tap" init -q
    git -C "$scratch/homebrew-tap" add Formula
    git -C "$scratch/homebrew-tap" -c user.name=XSpace -c user.email=ci@example.com commit -q -m "xspace $version"
    SECONDS=0
    "$brew" tap opustock/tap "$scratch/homebrew-tap" >&2
    "$brew" install opustock/tap/xspace >&2
    installed=$("$brew" --prefix)/bin/xspace
    [[ $(XSPACE_CONFIG_DIR=$scratch/settings "$installed" --version | head -n 1) == "xspace $version" ]] ||
        die "The xspace that Homebrew installed doesn't say xspace $version."
    # The shell tells a Homebrew install by the Cellar folder, to say how to update.
    [[ $(readlink -f "$installed") == */Cellar/xspace/$version/bin/xspace ]] ||
        die "Homebrew's xspace isn't in its Cellar."
    cmp -s "$installed" "$scratch/archive/xspace-$version-$target/xspace" ||
        die "Homebrew changed the program it installed."
    for name in LICENSE NOTICE.md TRADEMARKS.md README.md THIRD_PARTY_LICENSES.html; do
        [[ -s $("$brew" --prefix xspace)/$name ]] || die "Homebrew didn't keep $name."
    done
    "$brew" test opustock/tap/xspace >&2
    took=$SECONDS

    # The formula as it will be published, linking to the release on GitHub.
    tapped=$("$brew" --repository opustock/tap)
    formula "$version" "$scratch/every-target" > "$tapped/Formula/xspace.rb"
    SECONDS=0
    "$brew" audit --strict --formula opustock/tap/xspace >&2
    "$brew" uninstall xspace >&2
    "$brew" untap opustock/tap >&2
    echo "- Homebrew formula on $target: installed and tested in $took s, audited in $SECONDS s"
}

case ${1:-} in
check) [[ $# -eq 5 ]] || usage && check "${@:2}" ;;
smoke) [[ $# -eq 4 ]] || usage && smoke "${@:2}" ;;
package) [[ $# -eq 5 ]] || usage && package "${@:2}" ;;
try-install) [[ $# -eq 2 ]] || usage && try_install "${@:2}" ;;
formula) [[ $# -eq 3 || $# -eq 4 ]] || usage && formula "${@:2}" ;;
try-formula) [[ $# -eq 2 ]] || usage && try_formula "${@:2}" ;;
*) usage ;;
esac
