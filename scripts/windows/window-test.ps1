# Closes the window on Windows while the program keeps running, asks for the
# window again, and looks whether it comes back: several times over.
#
#   scripts\windows\window-test.ps1 <folder of the built programs> <folder for screenshots and logs>
#
# The window is asked to close the way its cross asks it, and asked for
# again by a second start, which is also what the icon next to the clock
# and the shortcut come to. Everything the programs index and write is in a
# folder of its own that this makes.
param(
    [Parameter(Mandatory = $true)][string]$Programs,
    [Parameter(Mandatory = $true)][string]$Out
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Desk {
    public delegate bool Each(IntPtr window, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool EnumWindows(Each each, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr first, IntPtr second);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr window, System.Text.StringBuilder text, int most);
    // The window of the program that people see: the one that is shown
    // and called Anything. (It has others that nobody sees, for its icon
    // next to the clock and for its shortcut; and a build that is not a
    // release has a console, which Windows counts as a window of the
    // program, and which stays when the window goes.)
    public static IntPtr WindowOf(uint process) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate(IntPtr window, IntPtr extra) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            if (owner == process && IsWindowVisible(window)) {
                System.Text.StringBuilder text = new System.Text.StringBuilder(64);
                GetWindowTextW(window, text, text.Capacity);
                if (text.ToString() == "Anything") { found = window; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    // What the cross in the corner of a window comes to.
    public static void Close(IntPtr window) {
        PostMessageW(window, 0x0010, IntPtr.Zero, IntPtr.Zero);
    }
}
"@

$Programs = (Resolve-Path $Programs).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$base = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$work = Join-Path $base ("anything-window-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
$files = Join-Path $work "files"
$data = Join-Path $work "data"
New-Item -ItemType Directory -Force $files | Out-Null
$script:failures = 0
# How often the window is closed and asked for again.
$rounds = 5

function Say($what) { Write-Host ""; Write-Host "== $what" }
function Check($what, [bool]$so) {
    if ($so) { Write-Host "ok: $what" }
    else { Write-Host "::error::not so: $what"; $script:failures++ }
}
function Shot($name) {
    try {
        $all = [Windows.Forms.Screen]::PrimaryScreen.Bounds
        $picture = New-Object Drawing.Bitmap $all.Width, $all.Height
        $pen = [Drawing.Graphics]::FromImage($picture)
        $pen.CopyFromScreen($all.Location, [Drawing.Point]::Empty, $all.Size)
        $picture.Save((Join-Path $Out "$name.png"))
        $pen.Dispose(); $picture.Dispose()
    } catch { Write-Host "   (no screenshot ${name}: $_)" }
}
# Shown <seconds>: the window is to be seen within that time.
function Shown($seconds) {
    foreach ($try in 1..($seconds * 4)) {
        if ([Desk]::WindowOf($program.Id) -ne [IntPtr]::Zero) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}
# Gone <seconds>: no window of the program is to be seen within that time.
function Gone($seconds) {
    foreach ($try in 1..($seconds * 4)) {
        if ([Desk]::WindowOf($program.Id) -eq [IntPtr]::Zero) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}
function Running {
    $program.Refresh()
    return (-not $program.HasExited)
}
$anything = Join-Path $Programs "anything.exe"

Say "Files to find, and the window with them"
foreach ($name in "one", "two", "three") { Set-Content (Join-Path $files "findme-$name.txt") "looked for, $name" }
& (Join-Path $Programs "anything-cli.exe") --data-dir $data index $files | Out-Null
Check "the files are indexed" ($LASTEXITCODE -eq 0)
# The answer to what closing the window is to do: keep running. (Written
# without a mark in front of it, which the program would not read past.)
[IO.File]::WriteAllText((Join-Path $data "background.json"),
    '{"keep_running":true,"asked_about_closing":true,"hotkey":""}')
$program = Start-Process $anything -PassThru -ArgumentList @("--data-dir", "`"$data`"", "findme") `
    -RedirectStandardError (Join-Path $Out "window-program.txt")
# Held on to, so that how the program ended can be asked afterwards.
$null = $program.Handle
Check "the window comes up" (Shown 60)
if ([Desk]::WindowOf($program.Id) -eq [IntPtr]::Zero) {
    Shot "window-0-none"
    Get-Content (Join-Path $Out "window-program.txt") -ErrorAction SilentlyContinue | Select-Object -Last 30
    Stop-Process -Id $program.Id -Force -ErrorAction SilentlyContinue
    exit 1
}
Start-Sleep -Seconds 3
Shot "window-0-first"

foreach ($round in 1..$rounds) {
    Say "Closed and asked for again, round $round"
    [Desk]::Close([Desk]::WindowOf($program.Id))
    Check "the window goes" (Gone 10)
    Start-Sleep -Seconds 1
    Check "the program keeps running" (Running)
    if (-not (Running)) { break }
    Start-Process $anything -Wait -NoNewWindow -ArgumentList @("--data-dir", "`"$data`"")
    Check "the window comes back" (Shown 15)
    Start-Sleep -Seconds 2
    Check "the program is still running" (Running)
    Check "the window stays" ([Desk]::WindowOf($program.Id) -ne [IntPtr]::Zero)
}
Shot "window-1-again"

Say "The end"
$said = @(Get-ChildItem $data -Filter *.log -Recurse -ErrorAction SilentlyContinue |
    ForEach-Object { Select-String -Path $_.FullName -Pattern "cannot show the window|cannot create its window|panick" })
$said | Select-Object -Last 20 | ForEach-Object { Write-Host "   $($_.Line)" }
Check "the program had nothing to complain of" ($said.Count -eq 0)
if (Running) {
    Start-Process $anything -Wait -NoNewWindow -ArgumentList @("--data-dir", "`"$data`"", "--quit")
    Check "the program ends when told to" ($program.WaitForExit(15000))
    if ($program.HasExited) {
        Check "it ends as a program that had no trouble (it says $($program.ExitCode))" ($program.ExitCode -eq 0)
    }
}
Stop-Process -Id $program.Id -Force -ErrorAction SilentlyContinue
Start-Sleep -Seconds 1
Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $work

Write-Host ""
if ($script:failures -gt 0) {
    Write-Host "$($script:failures) things were not as they should be"
    exit 1
}
Write-Host "everything was as it should be"
