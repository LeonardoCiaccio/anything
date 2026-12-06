# Drags files out of the window on Windows the way a hand does, into the
# window of another program, and looks at what arrives there.
#
#   scripts\drag\windows-test.ps1 <folder of the built programs> <folder for screenshots and logs>
#
# It moves the real pointer and presses its button: not for a computer that
# somebody is working at. Everything it indexes and writes is in a folder of
# its own that it makes.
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
public static class Hand {
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr window, int x, int y, int wide, int high, bool repaint);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int wide, int high, uint how);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int which);
    public delegate bool Each(IntPtr window, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool EnumWindows(Each each, IntPtr extra);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    // The window of a program that people see: the largest one that is
    // shown. (It has others, for its icon next to the clock and for its
    // shortcut, which nobody sees.)
    public static IntPtr WindowOf(uint process) {
        IntPtr found = IntPtr.Zero;
        long largest = 0;
        EnumWindows(delegate(IntPtr window, IntPtr extra) {
            uint owner;
            GetWindowThreadProcessId(window, out owner);
            Rect rect;
            if (owner == process && IsWindowVisible(window) && GetWindowRect(window, out rect)) {
                long area = (long)(rect.Right - rect.Left) * (rect.Bottom - rect.Top);
                if (area > largest) { largest = area; found = window; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
"@
[void][Hand]::SetProcessDPIAware()

$Programs = (Resolve-Path $Programs).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$base = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$work = Join-Path $base ("anything-drag-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
$files = Join-Path $work "files"
$data = Join-Path $work "data"
New-Item -ItemType Directory -Force $files | Out-Null
$script:failures = 0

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

# The hand. Places are pixels of the screen.
$wide = [Hand]::GetSystemMetrics(0)
$high = [Hand]::GetSystemMetrics(1)
function Move-To($x, $y) {
    # MOVE | ABSOLUTE: the screen is 65536 steps wide and high.
    [Hand]::mouse_event(0x8001, [uint32][Math]::Round($x * 65535 / ($wide - 1)), [uint32][Math]::Round($y * 65535 / ($high - 1)), 0, [UIntPtr]::Zero)
}
function Press { [Hand]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero) }
function Let-Go { [Hand]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero) }
# Key <codes of keys>: all pressed in turn, then let go of the other way round.
function Key([byte[]]$keys) {
    foreach ($key in $keys) { [Hand]::keybd_event($key, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40 }
    [Array]::Reverse($keys)
    foreach ($key in $keys) { [Hand]::keybd_event($key, 0, 2, [UIntPtr]::Zero); Start-Sleep -Milliseconds 40 }
    Start-Sleep -Milliseconds 300
}
$keyEscape = 0x1B; $keyControl = 0x11; $keyA = 0x41
function Click($x, $y) {
    Move-To $x $y; Start-Sleep -Milliseconds 200
    Press; Start-Sleep -Milliseconds 80; Let-Go
    Start-Sleep -Milliseconds 400
}
# Drag <from> <to> [-Picture name] [-Escape] [-Hold ms]: press, go there in
# steps, stay a while, let go.
function Drag($x1, $y1, $x2, $y2, $Picture = $null, [switch]$Escape, $Hold = 500) {
    Move-To $x1 $y1; Start-Sleep -Milliseconds 300
    Press; Start-Sleep -Milliseconds 150
    $steps = 25
    foreach ($step in 1..$steps) {
        Move-To ($x1 + ($x2 - $x1) * $step / $steps) ($y1 + ($y2 - $y1) * $step / $steps)
        Start-Sleep -Milliseconds 30
    }
    Start-Sleep -Milliseconds $Hold
    if ($Picture) { Shot $Picture }
    if ($Escape) { Key @($keyEscape) }
    Let-Go
    Start-Sleep -Milliseconds 1500
}

# The window to drop on: a program of its own, which writes down what it gets.
$targetScript = Join-Path $work "drop-target.ps1"
@'
param($Notes, [int]$X, [int]$Y, $Takes)
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = "DropTarget"
$form.StartPosition = "Manual"
$form.Location = New-Object Drawing.Point $X, $Y
$form.Size = New-Object Drawing.Size 280, 280
$form.TopMost = $true
$form.BackColor = [Drawing.Color]::Teal
$form.AllowDrop = ($Takes -ne "nothing")
$files = [Windows.Forms.DataFormats]::FileDrop
$form.add_DragEnter({ param($from, $drag)
    Add-Content $Notes "over"
    if ($drag.Data.GetDataPresent($files)) { $drag.Effect = [Windows.Forms.DragDropEffects]::Copy }
})
$form.add_DragOver({ param($from, $drag)
    if ($drag.Data.GetDataPresent($files)) { $drag.Effect = [Windows.Forms.DragDropEffects]::Copy }
})
$form.add_DragLeave({ Add-Content $Notes "left" })
$form.add_DragDrop({ param($from, $drag)
    foreach ($path in $drag.Data.GetData($files)) { Add-Content $Notes "path $path" }
    Add-Content $Notes "offered $($drag.AllowedEffect)"
})
$form.add_Shown({ Add-Content $Notes "ready" })
[Windows.Forms.Application]::Run($form)
'@ | Set-Content $targetScript
$script:target = $null
function Notes($name) { Join-Path $work "$name.txt" }
function Got($name) { if (Test-Path (Notes $name)) { @(Get-Content (Notes $name)) } else { @() } }
function Dropped($name) { @(Got $name | Where-Object { $_ -like "path *" } | ForEach-Object { Split-Path -Leaf $_.Substring(5) } | Sort-Object) -join " " }
function Show($name) { Got $name | Group-Object | ForEach-Object { Write-Host "   $($_.Count) $($_.Name)" } }
function Target($name, $takes = "files") {
    Remove-Item -Force -ErrorAction SilentlyContinue (Notes $name)
    # (Its console hides itself; the window does not.)
    $script:target = Start-Process powershell.exe -PassThru -ArgumentList @(
        "-NoProfile", "-STA", "-WindowStyle", "Hidden", "-ExecutionPolicy", "Bypass", "-File", "`"$targetScript`"",
        "`"$(Notes $name)`"", $targetX, $targetY, $takes)
    foreach ($try in 1..60) {
        if ((Got $name) -contains "ready") { break }
        Start-Sleep -Milliseconds 250
    }
    Check "the window to drop on is there" ((Got $name) -contains "ready")
    Start-Sleep -Milliseconds 800
}
function Away {
    if ($script:target) { Stop-Process -Id $script:target.Id -Force -ErrorAction SilentlyContinue }
    $script:target = $null
    Start-Sleep -Milliseconds 500
}

Say "Files to find, and the window with them"
Write-Host "the screen: ${wide}x${high}"
foreach ($name in "one", "two", "three") { Set-Content (Join-Path $files "dragme-$name.txt") "dragged out, $name" }
& (Join-Path $Programs "anything-cli.exe") --data-dir $data index $files | Out-Null
Check "the files are indexed" ($LASTEXITCODE -eq 0)
$program = Start-Process (Join-Path $Programs "anything.exe") -PassThru -ArgumentList @("--data-dir", "`"$data`"", "dragme") `
    -RedirectStandardError (Join-Path $Out "program.txt")
$window = [IntPtr]::Zero
foreach ($try in 1..120) {
    $program.Refresh()
    if ($program.HasExited) { break }
    $window = [Hand]::WindowOf($program.Id)
    if ($window -ne [IntPtr]::Zero) { break }
    Start-Sleep -Milliseconds 500
}
Check "the window comes up" ($window -ne [IntPtr]::Zero)
if ($window -eq [IntPtr]::Zero) {
    Shot "drag-0-no-window"
    Get-Content (Join-Path $Out "program.txt") -ErrorAction SilentlyContinue | Select-Object -Last 30
    exit 1
}
Start-Sleep -Seconds 3
[void][Hand]::MoveWindow($window, 0, 0, [Math]::Min(700, $wide - 320), [Math]::Min(600, $high - 60), $true)
# Above every other window, whoever is in front: the hand has to reach it.
[void][Hand]::SetWindowPos($window, [IntPtr](-1), 0, 0, 0, 0, 3)
[void][Hand]::SetForegroundWindow($window)
Start-Sleep -Seconds 1
# (Asked for again: the largest window may have been another a moment ago.)
$window = [Hand]::WindowOf($program.Id)
[void][Hand]::MoveWindow($window, 0, 0, [Math]::Min(700, $wide - 320), [Math]::Min(600, $high - 60), $true)
[void][Hand]::SetWindowPos($window, [IntPtr](-1), 0, 0, 0, 0, 3)
Start-Sleep -Seconds 1
$place = New-Object Hand+Rect
[void][Hand]::GetWindowRect($window, [ref]$place)
Write-Host "the window: $($place.Right - $place.Left)x$($place.Bottom - $place.Top) at $($place.Left),$($place.Top)"
$corner = New-Object Hand+Point
[void][Hand]::ClientToScreen($window, [ref]$corner)
$inside = New-Object Hand+Rect
[void][Hand]::GetClientRect($window, [ref]$inside)
$scale = [Hand]::GetDpiForWindow($window) / 96.0
Write-Host "the window's contents: $($inside.Right)x$($inside.Bottom) at $($corner.X),$($corner.Y), drawn at $scale times"
# The first line of the list, and where the window to drop on comes up.
$rowX = $corner.X + [int](200 * $scale)
$rowY = $corner.Y + [int](113 * $scale)
$targetX = $corner.X + $inside.Right + 20
$targetY = 150
$dropX = $targetX + 140
$dropY = $targetY + 160
Shot "drag-1-window"

Say "One file, dropped on the window of another program"
Target "one"
Drag $rowX $rowY $dropX $dropY -Picture "drag-2-on-the-way"
Shot "drag-3-dropped"
Show "one"
$first = Dropped "one"
Check "one file arrives, the one that was dragged ($first)" ($first -match "^dragme-(one|two|three)\.txt$")
$arrived = Got "one" | Where-Object { $_ -like "path *" } | Select-Object -First 1
Check "under its whole name ($arrived)" ($arrived -and (Test-Path -LiteralPath $arrived.Substring(5)))
Check "the window saw it coming" ((Got "one") -contains "over")
$offered = "$(Got "one" | Where-Object { $_ -like "offered *" })"
Check "it may be copied ($offered)" ($offered -match "Copy")
Check "it may not be moved" ($offered -notmatch "Move")
Check "the files are where they were" (@(Get-ChildItem $files).Count -eq 3)
$usedFile = Join-Path $data "opened.json"
Check "the program counts it as used" ((Test-Path $usedFile) -and $first -and ((Get-Content -Raw $usedFile) -match [regex]::Escape($first)))

Say "Let go over nothing that takes files"
Remove-Item -Force -ErrorAction SilentlyContinue (Notes "one")
Drag $rowX $rowY ($corner.X + [int]($inside.Right / 2)) ($corner.Y + $inside.Bottom - 40)
Check "nothing arrives anywhere" ((Dropped "one") -eq "")

Say "Escape on the way"
Drag $rowX $rowY $dropX $dropY -Escape
Show "one"
Check "nothing is dropped" ((Dropped "one") -eq "")
Away

Say "Three files at once"
# Into the list, and all of it.
Click $rowX $rowY
Key @($keyControl, $keyA)
Start-Sleep -Milliseconds 500
Target "three"
Drag $rowX $rowY $dropX $dropY -Picture "drag-4-three"
Show "three"
Check "all three arrive" ((Dropped "three") -eq "dragme-one.txt dragme-three.txt dragme-two.txt")
Away

Say "A file that is not among the chosen ones goes alone"
# The second line is chosen; the first is dragged.
Click $rowX ($rowY + [int](30 * $scale))
Target "alone"
Drag $rowX $rowY $dropX $dropY
Show "alone"
Check "one file arrives" ((Dropped "alone") -eq $first)
Away

Say "A window that takes no files"
Target "refused" "nothing"
Drag $rowX $rowY $dropX $dropY
Check "gets none" ((Dropped "refused") -eq "")
Away

Say "After all that the window works as before"
Target "again"
# Held for a while this time. While the system carries the files the
# program has nothing to do, and must not be busy doing it: begun from
# within the drawing of a frame, the drag kept one thread asking for that
# frame for as long as it lasted.
function Work {
    $program.Refresh()
    $threads = @{}
    foreach ($thread in $program.Threads) {
        try { $threads[$thread.Id] = $thread.TotalProcessorTime.TotalMilliseconds } catch {}
    }
    @{ All = $program.TotalProcessorTime.TotalMilliseconds; Threads = $threads }
}
function Since($before) {
    $now = Work
    $by = foreach ($id in $now.Threads.Keys) {
        $was = if ($before.Threads.ContainsKey($id)) { $before.Threads[$id] } else { 0 }
        [pscustomobject]@{ Thread = $id; Worked = [int]($now.Threads[$id] - $was) }
    }
    $busiest = @($by | Sort-Object Worked -Descending | Select-Object -First 4 | ForEach-Object { $_.Worked })
    Write-Host "   $([int]($now.All - $before.All)) ms of work; its busiest threads: $($busiest -join ", ") ms"
    $busiest[0]
}
# With the pointer at rest over the other window, for comparison. (A
# computer without a graphics card, as these are, draws every frame with
# all its processors: that is work, but it is spread evenly.)
Move-To $dropX $dropY
Start-Sleep -Seconds 2
$before = Work
Start-Sleep -Seconds 5
Write-Host "at rest for 5 s:"
[void](Since $before)
$before = Work
Drag $rowX $rowY $dropX $dropY -Hold 4000
Write-Host "a drag of about 7 s, held for 4 s:"
$busiest = Since $before
Check "files can be dragged again" ((Dropped "again") -ne "")
Check "no thread of the program was busy while they were held (the busiest worked $busiest ms)" ($busiest -lt 2000)
Away
$program.Refresh()
Check "the program is still running" (-not $program.HasExited)
Get-ChildItem $data -Filter *.log -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
    Select-String -Path $_.FullName -Pattern "drag|panick" | Select-Object -Last 20 | ForEach-Object { Write-Host "   $($_.Line)" }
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
