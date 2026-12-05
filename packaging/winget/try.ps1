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
# Meant for a machine that is thrown away afterwards, such as GitHub's:
# for the time of the trial it turns SmartScreen off (and on again). winget
# trusts what it installs from the catalogue once the SHA-256 is right, and
# hands it to Windows as trusted; a manifest from a folder it does not
# trust, and Windows then asks "Windows protected your PC" about a setup
# program without a signature - in a window, where nobody is, for ever.
param(
    [Parameter(Mandatory)] [string] $Version,
    [Parameter(Mandatory)] [string] $Folder
)
$ErrorActionPreference = "Stop"
$setup = "anything-$Version-windows-x64-setup.exe"
$where = "$env:LOCALAPPDATA\Programs\Anything"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$policy = "HKLM:\SOFTWARE\Policies\Microsoft\Windows\System"
$asked = $false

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
    New-Item -Path $policy -Force | Out-Null
    $before = (Get-ItemProperty -Path $policy -Name EnableSmartScreen -ErrorAction SilentlyContinue).EnableSmartScreen
    Set-ItemProperty -Path $policy -Name EnableSmartScreen -Value 0 -Type DWord
    $asked = $true
    Invoke-Patiently "winget install" 300 winget @(
        "install", "--manifest", $manifest, "--silent", "--accept-package-agreements",
        "--accept-source-agreements", "--disable-interactivity")
    & "$where\anything-cli.exe" --version
    if ($LASTEXITCODE -ne 0) { throw "the installed program does not start" }
    # winget has to know what it installed by what the setup program wrote
    # among the installed programs, or it could never update it.
    Invoke-Patiently "winget list" 120 winget @("list", "--id", "prash-p.Anything", "--exact", "--disable-interactivity")
    Invoke-Patiently "winget uninstall" 300 winget @("uninstall", "--manifest", $manifest, "--silent", "--disable-interactivity")
    Start-Sleep -Seconds 5
    if (Test-Path "$where\anything.exe") { throw "the program is still there after winget removed it" }
    Write-Host "winget installed it, found it and removed it"
} finally {
    Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    if ($asked) {
        if ($null -eq $before) { Remove-ItemProperty -Path $policy -Name EnableSmartScreen -ErrorAction SilentlyContinue }
        else { Set-ItemProperty -Path $policy -Name EnableSmartScreen -Value $before -Type DWord }
    }
}
