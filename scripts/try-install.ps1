# Copyright 2026 Debi Kurnia
# SPDX-License-Identifier: GPL-3.0-only
# Additional terms under GPL section 7 apply: see NOTICE.md.
#
# Tries <dist>\install.ps1, as packed, with the Windows archive in <dist>, served from a local web server, under
# Windows PowerShell 5.1 and PowerShell 7: a new install, a second one while xspace.exe runs, a damaged, a missing and
# an unlisted download, another xspace on PATH, and a user PATH of the other kind or none at all. It installs into a
# LOCALAPPDATA of its own, but it sets the user's PATH in the registry, so it's for CI's runners; it puts PATH back as
# it was when it ends. Prints a line for the run's summary.
#
#   scripts/try-install.ps1 <dist>
param([Parameter(Mandatory = $true)] [string] $Dist)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0

$Dist = (Resolve-Path -Path $Dist).Path
$written = '^\s*\$version = ''(\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?)''$'
$found = Select-String -Path (Join-Path $Dist 'install.ps1') -Pattern $written
if (-not $found) {
    throw "$Dist\install.ps1 has no version written in."
}
$version = $found.Matches[0].Groups[1].Value
$archive = "xspace-$version-x86_64-pc-windows-msvc.zip"

$work = Join-Path ([IO.Path]::GetTempPath()) ('try-install-' + [Guid]::NewGuid().ToString('N'))
$appdata = Join-Path $work 'appdata'
$dir = Join-Path $appdata 'Programs\XSpace'
$exe = Join-Path $dir 'xspace.exe'
$unexpanded = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
$script:checks = 0
$script:said = ''

# The release as packed, and the same with the archive damaged, missing or missing from SHA256SUMS.
$web = Join-Path $work 'web'
foreach ($where in 'good', 'damaged', 'missing', 'unlisted') {
    New-Item -ItemType Directory -Path (Join-Path $web $where) | Out-Null
}
Copy-Item -Path (Join-Path $Dist 'install.ps1'), (Join-Path $Dist 'SHA256SUMS'), (Join-Path $Dist $archive) `
    -Destination (Join-Path $web 'good')
Copy-Item -Path (Join-Path $web 'good\*') -Destination (Join-Path $web 'damaged')
Add-Content -Path (Join-Path $web "damaged\$archive") -Value 'x'
Copy-Item -Path (Join-Path $Dist 'install.ps1'), (Join-Path $Dist 'SHA256SUMS') -Destination (Join-Path $web 'missing')
Copy-Item -Path (Join-Path $Dist 'install.ps1'), (Join-Path $Dist $archive) -Destination (Join-Path $web 'unlisted')
Get-Content -Path (Join-Path $Dist 'SHA256SUMS') | Where-Object { -not $_.Contains($archive) } |
    Set-Content -Path (Join-Path $web 'unlisted\SHA256SUMS')

function Assert-That([string] $About, [bool] $Holds) {
    $script:checks++
    if (-not $Holds) {
        Write-Host $script:said
        throw "try-install: $About"
    }
}

# Runs the README's command in a new <shell>, with <first> at the front of PATH if given, and keeps what it said.
# The command is wrapped so a failure shows as FAILED, and SESSION GOES ON shows that the script didn't end the
# session.
function Install-XSpace([string] $Shell, [string] $Where, [string] $First = '') {
    $savedAppData = $env:LOCALAPPDATA
    $savedPath = $env:Path
    try {
        $env:LOCALAPPDATA = $appdata
        $env:XSPACE_INSTALL_URL = "$base/$Where"
        if ($First) {
            $env:Path = "$First;$env:Path"
        }
        $command = "try { irm $base/$Where/install.ps1 | iex } catch { 'FAILED: ' + `$_ }; 'SESSION GOES ON'"
        $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
        $ErrorActionPreference = 'Continue'
        $script:said = & $Shell -NoProfile -NonInteractive -EncodedCommand $encoded 2>&1 | Out-String
        $ErrorActionPreference = 'Stop'
    } finally {
        $env:LOCALAPPDATA = $savedAppData
        $env:Path = $savedPath
        Remove-Item -Path Env:XSPACE_INSTALL_URL -ErrorAction SilentlyContinue
    }
    Assert-That "$Shell ${Where}: the session goes on" ($script:said -match 'SESSION GOES ON')
}

function Get-Said([string] $Text) {
    return $script:said.Contains($Text)
}

function Get-Version {
    $out = & $exe --version
    return @($out)[0]
}

# The user's PATH as stored, and how many of its entries are the install folder.
function Get-UserPath {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment')
    try {
        return [pscustomobject]@{
            Value = [string]$key.GetValue('Path', '', $unexpanded)
            Kind = $key.GetValueKind('Path')
            Temporary = $key.GetValue('XSPACE_INSTALL')
        }
    } finally {
        $key.Close()
    }
}

function Get-Entries {
    return @((Get-UserPath).Value.Split(';') | Where-Object { $_.TrimEnd('\') -eq $dir }).Count
}

$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
$savedPath = $key.GetValue('Path', $null, $unexpanded)
$savedKind = if ($null -ne $savedPath) { $key.GetValueKind('Path') } else { $null }
$server = $null
$running = $null
try {
    # A PATH with a variable in it, which has to stay unexpanded, in a value of the kind that allows that.
    $key.SetValue('Path', '%USERPROFILE%\xspace-try;C:\xspace-try', [Microsoft.Win32.RegistryValueKind]::ExpandString)

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()
    $server = Start-Process -FilePath python -PassThru -WindowStyle Hidden `
        -ArgumentList '-m', 'http.server', '--bind', '127.0.0.1', '--directory', "`"$web`"", "$port"
    $base = "http://127.0.0.1:$port"
    for ($i = 0; ; $i++) {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$base/good/SHA256SUMS" | Out-Null
            break
        } catch {
            if ($i -ge 100) {
                throw "The local web server didn't start."
            }
            Start-Sleep -Milliseconds 100
        }
    }

    # A new install, under Windows PowerShell.
    Install-XSpace powershell good
    Assert-That 'new: installs' (-not (Get-Said 'FAILED'))
    Assert-That 'new: runs' ((Get-Version) -eq "xspace $version")
    foreach ($name in 'LICENSE', 'NOTICE.md', 'TRADEMARKS.md', 'README.md', 'THIRD_PARTY_LICENSES.html') {
        Assert-That "new: $name" (Test-Path -Path (Join-Path $dir $name))
    }
    $path = Get-UserPath
    Assert-That 'new: on PATH once' ((Get-Entries) -eq 1)
    Assert-That 'new: PATH keeps its kind' ($path.Kind -eq [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Assert-That 'new: PATH keeps its variable' ($path.Value.StartsWith('%USERPROFILE%\xspace-try;C:\xspace-try;'))
    Assert-That 'new: no variable left behind' ($null -eq $path.Temporary)
    Assert-That 'new: says so' (Get-Said "Added $dir to your PATH")
    $mark = Get-Item -Path $exe -Stream 'Zone.Identifier' -ErrorAction SilentlyContinue
    Assert-That 'new: no Mark of the Web' ($null -eq $mark)

    # Again under PowerShell 7, while a program runs as xspace.exe.
    Copy-Item -Path (Join-Path $env:SystemRoot 'System32\PING.EXE') -Destination $exe -Force
    $running = Start-Process -FilePath $exe -ArgumentList '-n', '60', '127.0.0.1' -PassThru -WindowStyle Hidden
    Install-XSpace pwsh good
    Assert-That 'again: installs' (-not (Get-Said 'FAILED'))
    Assert-That 'again: replaced' ((Get-Version) -eq "xspace $version")
    Assert-That 'again: still on PATH once' ((Get-Entries) -eq 1)
    Assert-That 'again: says run' (Get-Said 'Run: xspace')
    Assert-That 'again: no copy left half way' (-not (Test-Path -Path "$exe.new"))
    Stop-Process -Id $running.Id -Force
    $running.WaitForExit()
    $running = $null

    # A download that fails changes nothing.
    $before = (Get-FileHash -Algorithm SHA256 -Path $exe).Hash
    $failures = @{ Folder = 'damaged'; Says = 'is damaged' }, @{ Folder = 'missing'; Says = "Couldn't download" },
        @{ Folder = 'unlisted'; Says = "doesn't list" }
    foreach ($case in $failures) {
        Install-XSpace powershell $case.Folder
        Assert-That "$($case.Folder): fails" (Get-Said 'FAILED')
        Assert-That "$($case.Folder): says why" (Get-Said $case.Says)
        Assert-That "$($case.Folder): keeps xspace.exe" ((Get-FileHash -Algorithm SHA256 -Path $exe).Hash -eq $before)
    }

    # Another xspace.exe in front on PATH. This install also clears what the one above left while xspace.exe ran.
    $other = Join-Path $work 'other'
    New-Item -ItemType Directory -Path $other | Out-Null
    Copy-Item -Path (Join-Path $env:SystemRoot 'System32\PING.EXE') -Destination (Join-Path $other 'xspace.exe')
    Install-XSpace pwsh good $other
    Assert-That 'another xspace: installs' (-not (Get-Said 'FAILED'))
    Assert-That 'another xspace: says so' (Get-Said "Another xspace is at $(Join-Path $other 'xspace.exe')")
    Assert-That 'another xspace: old copies cleared' (-not (Get-ChildItem -Path $dir -Filter 'xspace-*.old'))
    Assert-That 'another xspace: still on PATH once' ((Get-Entries) -eq 1)

    # A user PATH of the plain kind keeps it.
    $key.SetValue('Path', 'C:\xspace-try', [Microsoft.Win32.RegistryValueKind]::String)
    Install-XSpace powershell good
    $path = Get-UserPath
    Assert-That 'plain PATH: installs' (-not (Get-Said 'FAILED'))
    Assert-That 'plain PATH: keeps its kind' ($path.Kind -eq [Microsoft.Win32.RegistryValueKind]::String)
    Assert-That 'plain PATH: added to' ($path.Value -eq "C:\xspace-try;$dir")

    # Without a user PATH, it makes one.
    $key.DeleteValue('Path')
    Install-XSpace pwsh good
    $path = Get-UserPath
    Assert-That 'no PATH: installs' (-not (Get-Said 'FAILED'))
    $expandable = [Microsoft.Win32.RegistryValueKind]::ExpandString
    Assert-That 'no PATH: of the kind that allows variables' ($path.Kind -eq $expandable)
    Assert-That 'no PATH: holds the folder' ($path.Value -eq $dir)
} finally {
    if ($running) {
        Stop-Process -Id $running.Id -Force -ErrorAction SilentlyContinue
    }
    if ($server) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    if ($null -eq $savedPath) {
        $key.DeleteValue('Path', $false)
    } else {
        $key.SetValue('Path', $savedPath, $savedKind)
    }
    $key.Close()
}
Write-Output "- install.ps1 on Windows: $script:checks checks passed"
