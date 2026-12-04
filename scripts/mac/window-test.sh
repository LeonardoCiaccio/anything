#!/bin/bash
# Tries the application on a Mac the way a person would use it, and looks at
# the screen for the outcome: the window, the icon in the menu bar, coming to
# the front and stepping back, the shortcut, starting when signing in,
# quitting.
#
#   scripts/mac/window-test.sh <Anything.app> <folder for screenshots and logs>
#
# Needs a Mac with somebody signed in (a screen), and the Swift compiler.
# Everything it indexes and writes is in a folder of its own that it makes.
# Run by the CI workflow on GitHub's Macs. Pressing keys and buttons takes a
# permission (Accessibility, for the program that runs this script); where
# it is missing, the script says what it could not try.
set -u

app=$(cd "${1:?the application}" && pwd)
out=${2:?where to put screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
bin="$app/Contents/MacOS/anything"
cli="$app/Contents/MacOS/anything-cli"
work=$(cd "$(mktemp -d)" && pwd -P)
data="$work/data"
files="$work/files"
look="$work/look"
. "$here/common.sh"
agent="$HOME/Library/LaunchAgents/$id.plist"
at_login=

running() { pgrep -f "$bin" >/dev/null; }
gone_within() {
    local n=0
    while running && [ "$n" -lt "$(($1 * 5))" ]; do
        sleep 0.2
        n=$((n + 1))
    done
    ! running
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
check "its icon is in the menu bar" in_menu_bar
if menus=$(events "get name of every menu bar item of menu bar 1" 2>&1); then
    echo "menus: $menus"
    check "the menus are Anything's own" grep -q "Anything, Window" <<<"$menus"
    extras=$(events "get description of every menu bar item of menu bar 2" 2>&1)
    echo "in the menu bar: $extras"
else
    warn "the menus could not be looked at on this machine: $menus"
fi

say "Results: looked at, shown in the Finder, opened"
in_front() { [ "$(front)" = "$1" ]; }
elsewhere() { [ "$(front)" != "$id" ] && [ "$(front)" != com.apple.finder ]; }
if keys 'key code 125' >/dev/null 2>&1; then
    sleep 2
    shot 01-preview-of-text
    keys 'key code 125'
    sleep 3
    shot 01-preview-of-a-picture
    # Cmd+Return: where the file is kept.
    keys 'key code 36 using command down'
    check "Cmd+Return brings up the Finder" within 15 in_front com.apple.finder
    sleep 2
    if shown=$(limited 20 osascript -e 'tell application "Finder" to get name of front window' 2>&1); then
        check "with the folder of the file open (it shows: $shown)" test "$shown" = docs
        limited 20 osascript -e 'tell application "Finder" to close front window' >/dev/null 2>&1
    else
        warn "the Finder could not be asked what it shows: $shown"
    fi
    shot 01-shown-in-the-finder
    open "$app"
    check "Anything is in front again" within 10 in_front "$id"
    sleep 1
    # Return: the file itself, in the program for such files.
    keys 'key code 126'
    sleep 1
    keys 'key code 36'
    if within 30 elsewhere; then
        sleep 2
        ok "Return opens the file in another program: $("$look" front)"
        shot 01-opened-elsewhere
        "$look" quit "$("$look" front | cut -d' ' -f3)" >/dev/null 2>&1
        sleep 2
    else
        bad "Return did not open the file in another program"
    fi
    open "$app"
    check "Anything is in front again" within 10 in_front "$id"
    sleep 1
else
    warn "keys cannot be pressed on this machine, so no result was opened"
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
shortcut() { keys 'key code 49 using {option down, shift down}'; }
if pressed=$(shortcut 2>&1); then
    if "$look" wait-hidden anything 8; then
        ok "pressing it sends the window away"
        sleep 1
        check "and another program is in front" test "$(front)" != "$id"
        shortcut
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
check "and no second copy" test "$(copies "$bin")" = 1

say "Settings from the menu"
if events 'click menu item "Settings…" of menu 1 of menu bar item "Anything" of menu bar 1' >/dev/null 2>&1; then
    sleep 2
    shot 04-settings
    ok "the menu item was clicked (see the screenshot)"
else
    warn "menus cannot be clicked on this machine"
fi

say "Told to start when signing in"
if [ -e "$agent" ]; then
    warn "Anything starts when signing in to this computer already; that was left alone"
elif press "General" && sleep 1 && press "Start Anything when I sign in"; then
    sleep 1
    shot 05-at-login
    if [ -f "$agent" ]; then
        at_login=yes
        ok "the system has a launch agent for it"
        plutil -p "$agent"
        check "which the system can read" plutil -lint -s "$agent"
        check "it starts the program in the application" grep -qF "<string>$bin</string>" "$agent"
        check "in the background" grep -qF "<string>--background</string>" "$agent"
        check "with this index" grep -qF "<string>$data</string>" "$agent"
    else
        bad "the box was ticked and no launch agent was written"
        contents
    fi
else
    warn "the settings could not be worked on this machine"
    contents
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
check "and its icon in the menu bar" test "$(in_menu_bar; echo $?)" = 1
running && pkill -f "$bin"

"$look" watch anything 12 > "$out/watch.txt" &
watcher=$!
sleep 0.5
if [ -n "$at_login" ]; then
    say "Signing in: the system starts what its launch agents say"
    check "the system takes the launch agent" launchctl bootstrap "gui/$(id -u)" "$agent"
    launchctl print "gui/$(id -u)/$id" | grep -E "state =|program =|pid =|last exit" | sed 's/^/   /'
else
    say "Started in the background, as when signing in"
    "$bin" --data-dir "$data" --background > "$out/background.txt" 2>&1 &
fi
wait "$watcher"
seen=$?
cat "$out/watch.txt"
check "no window was to be seen at any time" test "$seen" = 0
check "the program runs" running
check "its icon is in the menu bar" in_menu_bar
check "the program in front was left alone" test "$(front)" != "$id"
state
shot 06-in-the-background
"$bin" --data-dir "$data" --toggle
check "asked for, the window comes up" "$look" wait-shown anything 10
sleep 2
check "with Anything in front" test "$(front)" = "$id"
state
shot 07-from-the-background

if [ -n "$at_login" ]; then
    say "Told not to start when signing in any more"
    if events 'click menu item "Settings…" of menu 1 of menu bar item "Anything" of menu bar 1' >/dev/null 2>&1 &&
        sleep 1 && press "General" && sleep 1 && press "Start Anything when I sign in"; then
        sleep 1
        check "the launch agent is gone" test ! -e "$agent"
        press "Cancel" || contents
        sleep 1
    else
        bad "the settings could not be worked a second time"
        contents
    fi
fi

say "The red button, the first time"
if events 'click (first button of window 1 whose subrole is "AXCloseButton")' >/dev/null 2>&1; then
    sleep 2
    shot 08-closing-question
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
if [ -n "$at_login" ]; then
    # What was started for the test is taken back, whatever became of it.
    launchctl bootout "gui/$(id -u)/$id" 2>/dev/null
    rm -f "$agent"
fi

say "The first start, and choosing a folder in the system's own dialog"
fresh="$work/fresh"
open -n "$app" --args --data-dir "$fresh"
check "the window comes up" "$look" wait-shown anything 40
sleep 3
shot 09-welcome
panel_open() {
    [ "$("$look" count anything)" -ge 2 ] ||
        [ "$(events "count of windows" 2>/dev/null || echo 0)" -ge 2 ] ||
        [ "$(events "count of sheets of window 1" 2>/dev/null || echo 0)" -ge 1 ]
}
if press "Choose another folder…"; then
    if within 15 panel_open; then
        ok "the dialog for choosing a folder opens"
        sleep 2
        state
        shot 10-choosing-a-folder
        # In the dialog: Cmd+Shift+G asks for a path; Return goes there,
        # and Return once more chooses it.
        limited 60 osascript \
            -e 'tell application "System Events"' \
            -e 'keystroke "g" using {command down, shift down}' \
            -e 'delay 2' \
            -e "keystroke \"$files/docs\"" \
            -e 'delay 2' \
            -e 'key code 36' \
            -e 'delay 2' \
            -e 'key code 36' \
            -e 'end tell' || warn "keys could not be pressed"
        chosen() { grep -qF "$files/docs" "$fresh/config.json" 2>/dev/null; }
        if within 20 chosen; then
            ok "the folder chosen there is indexed from now on"
        else
            shot 10-folder-not-chosen
            bad "the folder chosen in the dialog did not arrive"
            cat "$fresh/config.json" 2>/dev/null
        fi
        indexed() {
            grep -q "scan of .*files/docs finished" "$(find "$fresh" -name '*.log' | head -n 1)" 2>/dev/null
        }
        check "and has been gone through" within 30 indexed
        sleep 2
        shot 11-after-choosing
    else
        state
        shot 10-no-dialog
        bad "no dialog for choosing a folder came up"
    fi
else
    warn "the first screen could not be worked on this machine"
    contents
fi
"$look" quit "$(pgrep -f "$bin" | head -n 1)"
check "the program ends" gone_within 20
running && pkill -f "$bin"
sleep 1

say "What the program wrote down"
log=$(log_file)
tail -n 60 "$log"
check "nothing went badly wrong" test -z "$(grep -i "panic" "$log")"
check "the index is still good" grep -q "notes.txt" <<<"$("$cli" --data-dir "$data" search walrus)"
verdict
