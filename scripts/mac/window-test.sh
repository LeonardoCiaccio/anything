#!/bin/bash
# Tries the application on a Mac the way a person would use it, and looks at
# the screen for the outcome: the window, the icon in the menu bar, coming to
# the front and stepping back, the shortcut, starting in the background,
# quitting.
#
#   scripts/mac/window-test.sh <Anything.app> <folder for screenshots and logs>
#
# Needs a Mac with somebody signed in (a screen), and the Swift compiler.
# Everything it indexes and writes is in a folder of its own that it makes.
# Run by the CI workflow on GitHub's Macs; what cannot be tried there (keys
# and clicks need a permission that a machine may not have) is reported as a
# warning rather than passed over in silence.
set -u

app=$(cd "${1:?the application}" && pwd)
out=${2:?where to put screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
bin="$app/Contents/MacOS/anything"
cli="$app/Contents/MacOS/anything-cli"
id=io.github.prash-p.anything
work=$(mktemp -d)
data="$work/data"
files="$work/files"
look="$work/look"
failures=0

say() { printf '\n== %s\n' "$*"; }
ok() { echo "ok: $*"; }
bad() {
    echo "::error::$*"
    failures=$((failures + 1))
}
warn() { echo "::warning::$*"; }
check() {
    local what=$1
    shift
    if "$@"; then ok "$what"; else bad "not so: $what"; fi
}
shot() { screencapture -x "$out/$1.png" 2>/dev/null || echo "(no screenshot $1)"; }
front() { "$look" front | cut -d' ' -f1; }
state() {
    "$look" list anything | sed 's/^/   window: /'
    echo "   in front: $("$look" front)"
}
running() { pgrep -f "$bin" >/dev/null; }
gone_within() {
    local n=0
    while running && [ "$n" -lt "$(($1 * 5))" ]; do
        sleep 0.2
        n=$((n + 1))
    done
    ! running
}
# Run a command, but not for longer than so many seconds.
limited() {
    local seconds=$1
    shift
    perl -e 'alarm shift; exec @ARGV' "$seconds" "$@"
}
events() {
    limited 30 osascript -e "tell application \"System Events\" to tell (first process whose bundle identifier is \"$id\") to $1"
}
log_file() { find "$data" -name '*.log' | head -n 1; }

say "The tools"
swiftc -O -o "$look" "$here/look.swift" || exit 1
sw_vers
echo "in front before anything is started: $("$look" front)"

say "Files to find"
mkdir -p "$files/docs" "$files/Library"
echo "The walrus exhibition opens in March." > "$files/docs/notes.txt"
# A name the way the Finder writes accents: the letter, then the accent.
decomposed=$(printf 'Cafe\xcc\x81 re\xcc\x81sume\xcc\x81.txt')
echo "about a narwhal" > "$files/docs/$decomposed"
echo "a walrus that is hidden" > "$files/docs/secret.txt"
chflags hidden "$files/docs/secret.txt"
echo "a walrus in the library" > "$files/Library/settings.txt"
chflags hidden "$files/Library"
touch "$files/docs/.DS_Store"
cp "$root/crates/anything-core/tests/fixtures/ocr/note.png" "$files/docs/scan.png"

say "The command line in the application indexes and finds them"
"$cli" --data-dir "$data" index "$files" || bad "indexing failed"
found=$("$cli" --data-dir "$data" search walrus)
echo "$found"
check "the text file is found by what is in it" grep -q "notes.txt" <<<"$found"
check "the picture is found by the text in it (read by macOS)" grep -q "scan.png" <<<"$found"
check "a file hidden in the Finder is not indexed" test -z "$(grep "secret.txt" <<<"$found")"
check "nor a folder hidden in the Finder" test -z "$(grep "settings.txt" <<<"$found")"
# Typed the way a keyboard types accents: one character each.
composed=$(printf 're\xcc\x81sume\xcc\x81' | iconv -f UTF-8-MAC -t UTF-8)
found=$("$cli" --data-dir "$data" search "$composed")
echo "$found"
check "a name with accents is found however the accents are written" grep -qi "sume" <<<"$found"

say "Opened as from the Finder, with something to look for"
open -n "$app" --args --data-dir "$data" walrus
check "the window comes up" "$look" wait-shown anything 40
sleep 3
state
shot 01-opened
check "Anything is the program in front" test "$(front)" = "$id"
check "its icon is in the menu bar" "$look" menu-bar anything
if menus=$(events "get name of every menu bar item of menu bar 1" 2>&1); then
    echo "menus: $menus"
    check "the menus are Anything's own" grep -q "Anything, Window" <<<"$menus"
    extras=$(events "get description of every menu bar item of menu bar 2" 2>&1)
    echo "in the menu bar: $extras"
else
    warn "the menus could not be looked at on this machine: $menus"
fi

say "Stepping back and coming forward, asked for by a second start"
"$bin" --data-dir "$data" --toggle
check "the window goes away" "$look" wait-hidden anything 10
sleep 1
state
check "another program is in front again" test "$(front)" != "$id"
shot 02-stepped-back
"$bin" --data-dir "$data" --toggle
check "the window comes back" "$look" wait-shown anything 10
sleep 1
check "Anything is in front again" test "$(front)" = "$id"
shot 03-back

say "The shortcut (Option+Shift+Space)"
grep "global shortcut" "$(log_file)" | tail -n 2
check "the system took the shortcut" grep -q "global shortcut: Active" "$(log_file)"
press() { limited 20 osascript -e 'tell application "System Events" to key code 49 using {option down, shift down}'; }
if pressed=$(press 2>&1); then
    if "$look" wait-hidden anything 8; then
        ok "pressing it sends the window away"
        sleep 1
        check "and another program is in front" test "$(front)" != "$id"
        press
        check "pressing it again brings the window back" "$look" wait-shown anything 8
        sleep 1
        check "with Anything in front" test "$(front)" = "$id"
    else
        bad "the shortcut was pressed and the window stayed"
    fi
else
    warn "keys cannot be pressed on this machine, so the shortcut was not tried: $pressed"
fi
state

say "Opened again while it runs (what a click on its icon in the Dock does)"
"$bin" --data-dir "$data" --toggle
check "the window goes away" "$look" wait-hidden anything 10
sleep 1
open "$app"
check "opening it again brings the window back" "$look" wait-shown anything 10
sleep 1
check "with Anything in front" test "$(front)" = "$id"
check "and no second copy" test "$(pgrep -f "$bin" | wc -l | tr -d ' ')" = 1

say "Settings from the menu"
if events 'click menu item "Settings…" of menu 1 of menu bar item "Anything" of menu bar 1' >/dev/null 2>&1; then
    sleep 2
    shot 04-settings
    ok "the menu item was clicked (see the screenshot)"
else
    warn "menus cannot be clicked on this machine"
fi

say "Quit from the menu"
if events 'click menu item "Quit Anything" of menu 1 of menu bar item "Anything" of menu bar 1' >/dev/null 2>&1; then
    check "the program ends" gone_within 20
else
    warn "menus cannot be clicked on this machine; asked to quit by a second start instead"
    "$bin" --data-dir "$data" --quit
    check "the program ends" gone_within 20
fi
check "its window is gone" "$look" wait-hidden anything 5
check "and its icon in the menu bar" test "$("$look" menu-bar anything; echo $?)" = 1
running && pkill -f "$bin"

say "Started in the background, as when signing in"
"$look" watch anything 10 > "$out/watch.txt" &
watcher=$!
sleep 0.5
"$bin" --data-dir "$data" --background > "$out/background.txt" 2>&1 &
wait "$watcher"
seen=$?
cat "$out/watch.txt"
check "no window was to be seen at any time" test "$seen" = 0
check "the program runs" running
check "its icon is in the menu bar" "$look" menu-bar anything
check "the program in front was left alone" test "$(front)" != "$id"
state
shot 05-in-the-background
"$bin" --data-dir "$data" --toggle
check "asked for, the window comes up" "$look" wait-shown anything 10
sleep 2
check "with Anything in front" test "$(front)" = "$id"
state
shot 06-from-the-background

say "The red button, the first time"
if events 'click (first button of window 1 whose subrole is "AXCloseButton")' >/dev/null 2>&1; then
    sleep 2
    shot 07-closing-question
    ok "the button was clicked (see the screenshot)"
    check "the window stays until the question is answered" "$look" shown anything
else
    warn "buttons cannot be clicked on this machine"
fi

say "Asked to quit by the system (as the Dock does, and signing out)"
"$look" quit "$(pgrep -f "$bin" | head -n 1)"
check "the program ends" gone_within 20
running && pkill -f "$bin"
sleep 1

say "What the program wrote down"
log=$(log_file)
tail -n 60 "$log"
check "nothing went badly wrong" test -z "$(grep -i "panic" "$log")"
check "the index is still good" grep -q "notes.txt" <<<"$("$cli" --data-dir "$data" search walrus)"

echo
if [ "$failures" -gt 0 ]; then
    echo "$failures things were not as they should be"
    exit 1
fi
echo "everything was as it should be"
