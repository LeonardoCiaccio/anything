# Has winget do with a setup program what Microsoft's catalogue will have it
# do: install it by its manifest, find it among the installed programs, and
# remove it. On a Windows machine with winget and Python, as an
# administrator (for the one setting that lets winget read a manifest from
# a folder):
#
#   packaging\winget\try.ps1 <version> <folder with the setup program>
#
# The setup program is served from this machine, so nothing has to be
# published first.
#
# winget trusts what it installs from the catalogue once the SHA-256 is
# right, and hands it to Windows as trusted. A manifest from a folder it
# does not trust, and Windows then asks about a setup program without a
# signature before running it ("Windows protected your PC", or "The
# publisher could not be verified") - in a window, where on a machine like
# GitHub's nobody is, for ever. SEE_MASK_NOZONECHECKS tells Windows not to
# ask, for what this script starts and nothing else.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Folder
)
$ErrorActionPreference = "Stop"
$setup = "anything-$Version-windows-x64-setup.exe"
$where = "$env:LOCALAPPDATA\Programs\Anything"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

# What is running, when something does not end: who started what.
function Show-Processes {
    Get-CimInstance Win32_Process |
        Where-Object { $_.Name -notmatch '^(svchost|conhost|csrss|System|Registry|smss|wininit|services|lsass|fontdrvhost|dwm)' } |
        Sort-Object ParentProcessId |
        ForEach-Object { "{0,6} <- {1,6}  {2}  {3}" -f $_.ProcessId, $_.ParentProcessId, $_.Name, $_.CommandLine } |
        Out-Host
}
# Runs a program and waits for it, but not for ever.
function Invoke-Patiently([string] $What, [int] $Seconds, [string] $Program, [string[]] $Arguments) {
    Write-Host "--- $What"
    $process = Start-Process $Program -ArgumentList $Arguments -PassThru -NoNewWindow
    if (-not $process.WaitForExit($Seconds * 1000)) {
        Write-Host "$What has not ended after $Seconds seconds. Running now:"
        Show-Processes
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        throw "$What did not end"
    }
    if ($process.ExitCode -ne 0) { throw "$What failed ($($process.ExitCode))" }
}

# First without winget: the setup program by itself, as winget runs it.
Invoke-Patiently "the setup program, silently" 120 (Join-Path $Folder $setup) @("/S")
if (-not (Test-Path "$where\anything.exe")) { throw "the setup program installed nothing" }
Invoke-Patiently "the uninstaller, silently" 120 "$where\uninstall.exe" @("/S", "_?=$where")
if (Test-Path "$where\anything.exe") { throw "the uninstaller left the program" }

$server = Start-Process python -ArgumentList "-m", "http.server", "8765", "--bind", "127.0.0.1", "--directory", $Folder -PassThru -WindowStyle Hidden
try {
    $manifest = Join-Path ([IO.Path]::GetTempPath()) "winget-try-$Version"
    python "$here\manifest.py" $Version (Join-Path $Folder $setup) "http://127.0.0.1:8765/$setup" $manifest
    if ($LASTEXITCODE -ne 0) { throw "no manifest" }
    winget --version
    Invoke-Patiently "winget validate" 120 winget @("validate", "--manifest", $manifest)
    winget settings --enable LocalManifestFiles
    $env:SEE_MASK_NOZONECHECKS = "1"
    Invoke-Patiently "winget install" 300 winget @(
        "install", "--manifest", $manifest, "--silent", "--accept-package-agreements",
        "--accept-source-agreements", "--disable-interactivity")
    & "$where\anything-cli.exe" --version
    if ($LASTEXITCODE -ne 0) { throw "the installed program does not start" }
    # winget knows a program it installed again by what the setup program
    # wrote among the installed programs; the manifest says what that is,
    # and it has to be so, or winget could never update it.
    $listed = Get-ItemProperty "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Anything"
    "listed as: $($listed.DisplayName), $($listed.DisplayVersion), by $($listed.Publisher)"
    if ($listed.DisplayName -ne "Anything" -or $listed.Publisher -ne "Anything contributors" -or $listed.DisplayVersion -ne $Version) {
        throw "the installed program is not listed as the manifest says"
    }
    Invoke-Patiently "winget list" 120 winget @("list", "--name", "Anything", "--exact", "--accept-source-agreements", "--disable-interactivity")
    # (By the manifest's ProductCode, which is how it finds what to remove.)
    Invoke-Patiently "winget uninstall" 300 winget @("uninstall", "--manifest", $manifest, "--silent", "--accept-source-agreements", "--disable-interactivity")
    Start-Sleep -Seconds 5
    if (Test-Path "$where\anything.exe") { throw "the program is still there after winget removed it" }
    Write-Host "winget installed it, found it and removed it"
} finally {
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
}
