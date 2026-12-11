# Indexes a folder on Windows as a user who is not an administrator, with
# the index where that user's programs keep their data, and looks whether
# the contents of every file can be found afterwards.
#
#   scripts\windows\standard-user-test.ps1 <folder of the built programs> <folder for what was said>
#
# Run by an administrator: it makes a user for the occasion (not an
# administrator) and removes that user again. The files are
# indexed in several rounds, so that the index is committed to, and its
# files are replaced, more than once.
param(
    [Parameter(Mandatory = $true)][string]$Programs,
    [Parameter(Mandatory = $true)][string]$Out
)
$ErrorActionPreference = "Stop"

$Programs = (Resolve-Path $Programs).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path

# Where every user may read: the folders of the build are the builder's.
# (Without spaces in its path, which is handed to the task scheduler.)
$work = Join-Path $env:PUBLIC ("anything-standard-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
$bin = Join-Path $work "bin"
$docs = Join-Path $work "docs"
$said = Join-Path $work "said"
foreach ($folder in $bin, $docs, $said) { New-Item -ItemType Directory -Force $folder | Out-Null }
Copy-Item (Join-Path $Programs "anything-cli.exe") $bin
$cli = Join-Path $bin "anything-cli.exe"

$name = "anytest" + (Get-Random -Maximum 99999)
$chars = [char[]]"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789"
$plain = "Aa1!" + -join (1..20 | ForEach-Object { $chars | Get-Random })
$password = ConvertTo-SecureString $plain -AsPlainText -Force
New-LocalUser -Name $name -Password $password -AccountNeverExpires | Out-Null
Add-LocalGroupMember -Group "Users" -Member $name
# May run scheduled tasks, which is how this script has the user run
# things. It gives no rights over files or over the system.
Add-LocalGroupMember -Group "Performance Log Users" -Member $name
# What the user says is written where this script can read it.
icacls $said /grant "${name}:(OI)(CI)M" | Out-Null

$failed = $false
function Fail([string]$message) {
    Write-Host "FAILED: $message"
    $script:failed = $true
}

# Run a command line as the user and wait for it. Returns its exit code;
# what it said is in <step>.txt.
function As-User([string]$step, [string]$command, [int]$seconds = 300) {
    $script = Join-Path $said "$step.cmd"
    $text = Join-Path $said "$step.txt"
    $code = Join-Path $said "$step.code"
    Set-Content -Path $script -Encoding Ascii -Value @(
        "@echo off",
        "$command > `"$text`" 2>&1",
        "echo %errorlevel% > `"$code`""
    )
    # As a scheduled task: a process started straight from here with the
    # user's name and password has no desktop to start on, and never runs.
    $task = "anything-$name-$step"
    schtasks /create /f /tn $task /sc once /st 00:00 /ru "$env:COMPUTERNAME\$name" /rp $plain `
        /tr "cmd.exe /d /c $script" 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "cannot make the task for $step" }
    schtasks /run /tn $task | Out-Null
    $deadline = (Get-Date).AddSeconds($seconds)
    while (-not (Test-Path $code)) {
        if ((Get-Date) -gt $deadline) {
            schtasks /query /tn $task /v /fo list | ForEach-Object { Write-Host "    $_" }
            throw "$step did not end within $seconds seconds"
        }
        Start-Sleep -Milliseconds 200
    }
    schtasks /delete /f /tn $task | Out-Null
    Start-Sleep -Milliseconds 200
    Write-Host "--- $step"
    if (Test-Path $text) { Get-Content $text | Select-Object -Last 25 | ForEach-Object { Write-Host "    $_" } }
    return [int]((Get-Content $code | Select-Object -First 1).Trim())
}

function Write-Files([int]$from, [int]$to) {
    foreach ($i in $from..$to) {
        $folder = Join-Path $docs ("part" + [int]($i / 200))
        if (-not (Test-Path $folder)) { New-Item -ItemType Directory $folder | Out-Null }
        Set-Content -Path (Join-Path $folder "note$i.txt") -Value "The heron ledger, entry number$i. Kept by the standard user."
    }
}

try {
    # Who is this, really? Not an administrator, and not running as one.
    As-User "whoami" "whoami /groups" | Out-Null
    $groups = Get-Content (Join-Path $said "whoami.txt") -Raw
    if ($groups -match "S-1-5-32-544") { Fail "the user is a member of Administrators" }
    if ($groups -notmatch "S-1-16-8192") { Fail "the user does not run at the medium integrity level" }

    $rounds = 4
    $each = 1500
    foreach ($round in 1..$rounds) {
        Write-Files (($round - 1) * $each + 1) ($round * $each)
        $exit = As-User "index$round" "`"$cli`" index `"$docs`""
        if ($exit -ne 0) { Fail "indexing round $round ended with $exit" }
        $total = $round * $each
        $summary = Get-Content (Join-Path $said "index$round.txt") -Raw
        $wanted = "contents of {0:N0} files searchable" -f $total
        if ($summary -notmatch [regex]::Escape($wanted)) { Fail "round ${round}: expected '$wanted'" }
    }

    $total = $rounds * $each
    $exit = As-User "search" "`"$cli`" search --contents --paths-only --limit 0 heron"
    $found = @(Get-Content (Join-Path $said "search.txt") | Where-Object { $_ -match "note\d+\.txt" }).Count
    if ($exit -ne 0 -or $found -ne $total) { Fail "search found $found of $total files (exit $exit)" }
    $exit = As-User "one" "`"$cli`" search --contents --paths-only number4321"
    $one = @(Get-Content (Join-Path $said "one.txt") | Where-Object { $_ -match "note4321\.txt" }).Count
    if ($one -ne 1) { Fail "the file with 'number4321' was not found" }

    $exit = As-User "status" "`"$cli`" status"
    $status = Get-Content (Join-Path $said "status.txt") -Raw
    if ($status -match "Index problem") { Fail "the status reports a problem with the index" }
    # The index is where the user's programs keep their data.
    $index = ($status -split "`n" | Where-Object { $_ -match "^Index:" } | Select-Object -First 1) -replace "^Index:\s*", ""
    $index = $index.Trim()
    Write-Host "index folder: $index"
    if ($index -notmatch [regex]::Escape("\$name\AppData\Local\Anything")) {
        Fail "the index is not in the user's own folder: $index"
    }
    $log = Join-Path $index "anything.log"
    if (Test-Path $log) {
        Copy-Item $log (Join-Path $Out "anything.log")
        $errors = @(Get-Content $log | Where-Object { $_ -match " ERROR " })
        if ($errors.Count -gt 0) {
            Fail "the log has $($errors.Count) errors"
            $errors | Select-Object -First 10 | ForEach-Object { Write-Host "    $_" }
        }
    }
}
finally {
    Copy-Item (Join-Path $said "*.txt") $Out -ErrorAction SilentlyContinue
    Remove-LocalUser -Name $name -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
if ($failed) { exit 1 }
Write-Host "A user without the rights of an administrator indexed and found $total files."
