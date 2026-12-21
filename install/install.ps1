# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
#
# Installs XSpace on Windows, from PowerShell:
#
#   irm https://github.com/Opustock/XSpace/releases/latest/download/install.ps1 | iex
#
# The copy attached to a release installs that release, with its license files, into %LOCALAPPDATA%\Programs\XSpace,
# and adds that folder to the user's PATH. XSPACE_INSTALL_URL takes the files from somewhere else, such as a local
# server in a test.
#
# It runs in the user's own session, so everything stays inside the script block below, which a download cut short
# can't parse. A failure throws: exit would close the user's window.
& {
    $ErrorActionPreference = 'Stop'
    # Windows PowerShell's progress bar slows downloads down.
    $ProgressPreference = 'SilentlyContinue'

    # Written in by scripts/release.sh package.
    $version = '@VERSION@'
    $site = 'https://github.com/Opustock/XSpace'

    if ($version.Contains('@')) {
        throw "This copy of the script isn't from a release. Use the command at $site#install"
    }
    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'XSpace needs 64-bit Windows.'
    }
    # Windows on Arm runs the x64 build.
    $target = 'x86_64-pc-windows-msvc'
    $url = if ($env:XSPACE_INSTALL_URL) { $env:XSPACE_INSTALL_URL } else { "$site/releases/download/v$version" }
    $archive = "xspace-$version-$target.zip"
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\XSpace'
    $exe = Join-Path $dir 'xspace.exe'

    # Older systems' Windows PowerShell may not offer TLS 1.2 on its own.
    [Net.ServicePointManager]::SecurityProtocol =
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('xspace-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host "Downloading XSpace $version for $target..."
        foreach ($name in $archive, 'SHA256SUMS') {
            try {
                Invoke-WebRequest -UseBasicParsing -Uri "$url/$name" -OutFile (Join-Path $tmp $name)
            } catch {
                throw "Couldn't download $url/$name"
            }
        }
        $want = $null
        foreach ($line in Get-Content -Path (Join-Path $tmp 'SHA256SUMS')) {
            $hash, $file = -split $line
            if ($file -eq $archive -or $file -eq "*$archive") {
                $want = $hash.ToLowerInvariant()
                break
            }
        }
        if (-not $want) {
            throw "SHA256SUMS doesn't list $archive. Nothing was changed."
        }
        $got = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $tmp $archive)).Hash.ToLowerInvariant()
        if ($got -ne $want) {
            throw "The download of $archive is damaged: its checksum doesn't match SHA256SUMS. Nothing was changed."
        }
        Expand-Archive -Path (Join-Path $tmp $archive) -DestinationPath $tmp
        $src = Join-Path $tmp "xspace-$version-$target"
        if (-not (Test-Path -Path (Join-Path $src 'xspace.exe'))) {
            throw "$archive has no xspace.exe in it."
        }

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        # A running xspace.exe can be renamed but not overwritten. Old ones go once nothing runs them.
        Get-ChildItem -Path $dir -Filter 'xspace-*.old' | Remove-Item -Force -ErrorAction SilentlyContinue
        $old = $null
        if (Test-Path -Path $exe) {
            $old = Join-Path $dir ('xspace-' + [Guid]::NewGuid().ToString('N') + '.old')
            Move-Item -Path $exe -Destination $old
        }
        try {
            Copy-Item -Path (Join-Path $src '*') -Destination $dir -Force
        } catch {
            if ($old -and -not (Test-Path -Path $exe)) {
                Move-Item -Path $old -Destination $exe
            }
            throw "Couldn't install xspace.exe in $dir"
        }
        if ($old) {
            Remove-Item -Path $old -Force -ErrorAction SilentlyContinue
        }
    } finally {
        Remove-Item -Path $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Installed XSpace ${version}: $exe"

    # The user's PATH as stored, with its %VARIABLES% unexpanded and its kind of value kept.
    $added = $false
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    try {
        $path = [string]$key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $entries = @($path.Split(';') | Where-Object { $_ })
        $present = $entries | Where-Object {
            [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') -eq $dir
        }
        if (-not $present) {
            $kind = if ($path) { $key.GetValueKind('Path') } else { [Microsoft.Win32.RegistryValueKind]::ExpandString }
            $key.SetValue('Path', (($entries + $dir) -join ';'), $kind)
            $added = $true
        }
    } finally {
        $key.Close()
    }
    if ($added) {
        # Setting a variable through .NET tells Windows that the environment changed, so new terminals get the PATH.
        [Environment]::SetEnvironmentVariable('XSPACE_INSTALL', '1', 'User')
        [Environment]::SetEnvironmentVariable('XSPACE_INSTALL', [NullString]::Value, 'User')
    }
    if (-not ($env:Path.Split(';') | Where-Object { $_.TrimEnd('\') -eq $dir })) {
        $env:Path = "$env:Path;$dir"
    }

    $other = Get-Command -Name xspace -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($other -and $other.Source -ne $exe) {
        Write-Host "Another xspace is at $($other.Source). Remove one of them, so you know which one runs."
    }
    if ($added) {
        Write-Host "Added $dir to your PATH. Open a new terminal, then run: xspace"
    } else {
        Write-Host 'Run: xspace'
    }
}
