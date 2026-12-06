#!/bin/bash
# Drags files out of the window on a Mac the way a hand does, into the window
# of another program, and looks at what arrives there.
#
#   scripts/drag/mac-test.sh <Anything.app> <folder for screenshots and logs>
#
# Needs a Mac with somebody signed in (a screen), the Swift compiler, and
# the permission to move the pointer (Accessibility, for the program that
# runs this script), which the CI machines have. Without it the script says
# so and tries nothing. It moves the real pointer: not for a Mac that
# somebody is working at. Everything it indexes and writes is in a folder of
# its own that it makes.
set -u

app=$(cd "${1:?the application}" && pwd)
out=${2:?where to put screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
bin="$app/Contents/MacOS/anything"
cli="$app/Contents/MacOS/anything-cli"
work=$(cd "$(mktemp -d)" && pwd -P)
data="$work/data"
files="$work/files"
look="$work/look"
hand="$work/hand"
target="$work/drop-target"
. "$here/../mac/common.sh"

got() { cat "$work/$1.txt" 2>/dev/null; }
lines() { got "$1" | grep -c "^$2" || true; }
dropped() { got "$1" | sed -n 's|^path ||p' | sort | tr '\n' ' '; }
show() { got "$1" | sort | uniq -c | sed 's/^/   /'; }
ready() { grep -q "^ready" "$work/$1.txt" 2>/dev/null; }
# target_at <name> <x> <y> [nothing]: a window to drop on.
target_at() {
    rm -f "$work/$1.txt"
    "$target" "$work/$1.txt" "$2" "$3" ${4:-} &
    target_process=$!
    within 15 ready "$1" || bad "the window to drop on did not come up"
    sleep 1
}
away() {
    kill "$target_process" 2>/dev/null
    wait "$target_process" 2>/dev/null
    sleep 0.5
}
# place_of <words>: where in the window something is written, as the system
# tells a screen reader: lines of "x y width height role".
place_of() {
    limited 60 osascript - "$1" <<EOF
on run arguments
    set wanted to item 1 of arguments
    set found to ""
    tell application "System Events" to tell (first process whose bundle identifier is "$id")
        set everything to entire contents of window 1
        repeat with element in everything
            set said to ""
            try
                set said to said & (name of element as text)
            end try
            try
                set said to said & " " & (description of element as text)
            end try
            try
                set said to said & " " & (value of element as text)
            end try
            if said contains wanted then
                try
                    set place to position of element
                    set extent to size of element
                    set found to found & (item 1 of place) & " " & (item 2 of place) & " " & (item 1 of extent) & " " & (item 2 of extent) & " " & (role of element as text) & linefeed
                end try
            end if
        end repeat
    end tell
    return found
end run
EOF
}

say "The tools"
swiftc -O -o "$look" "$here/../mac/look.swift" || exit 1
swiftc -O -o "$hand" "$here/hand.swift" || exit 1
swiftc -O -o "$target" "$here/drop-target.swift" || exit 1
sw_vers
if ! "$hand" allowed; then
    warn "the pointer cannot be moved on this machine, so no drag was tried"
    exit 0
fi
read -r wide high <<< "$("$hand" screen)"
echo "the screen: ${wide}x${high}"

say "Files to find, and the window with them"
mkdir -p "$files"
for name in one two three; do echo "dragged out, $name" > "$files/dragme-$name.txt"; done
"$cli" --data-dir "$data" index "$files" > /dev/null || bad "indexing failed"
open -n "$app" --args --data-dir "$data" dragme
check "the window comes up" "$look" wait-shown anything 40
sleep 3
# To the top left, and no larger than leaves room next to it.
events "set position of window 1 to {0, 40}" > /dev/null 2>&1
events "set size of window 1 to {$((wide > 1300 ? 900 : wide - 320)), $((high > 800 ? 640 : high - 120))}" > /dev/null 2>&1
sleep 1
state
bounds=$("$look" list anything | grep 'layer=0 onscreen=true' | head -n 1 | sed -n 's/.* \([0-9]*\)x\([0-9]*\)+\([0-9-]*\)+\([0-9-]*\) .*/\1 \2 \3 \4/p')
read -r window_wide window_high window_x window_y <<< "$bounds"
echo "the window: ${window_wide}x${window_high} at $window_x,$window_y"
shot drag-1-window

# The first line of the list: asked for, and where it is as a rule if
# nothing answers.
row_x=$((window_x + 200))
row_y=$((window_y + 28 + 113))
# (The window says what is in it only once it has been asked, so the first
# answers may be empty ones.)
places=
for attempt in 1 2 3 4; do
    places=$(place_of "dragme-one.txt" 2>&1)
    grep -qE '^[0-9-]+ [0-9-]+ [0-9]+ [0-9]+ ' <<< "$places" && break
    sleep 1.5
done
echo "\"dragme-one.txt\" is written at:"
echo "$places" | sed 's/^/   /'
# The one furthest up is the line of the list (what is shown of the file
# when it is chosen is below or beside it).
line=$(echo "$places" | grep -E '^[0-9-]+ [0-9-]+ [0-9]+ [0-9]+ ' | sort -n -k2 | head -n 1)
# Which file the line is of: this one if the window said where it is, and
# otherwise whichever is listed first.
expected=
if [ -n "$line" ]; then
    read -r x y w h _ <<< "$line"
    row_x=$((x + (w > 80 ? 40 : w / 2)))
    row_y=$((y + h / 2))
    expected="$files/dragme-one.txt "
else
    echo "   (the window did not say where; the first line of the list is at its usual place)"
fi
echo "the line to drag: $row_x,$row_y"
# Where the window to drop on is: right of ours.
target_x=$((window_x + window_wide + 30))
target_y=120
drop_x=$((target_x + 130))
drop_y=$((target_y + 130))

say "One file, dropped on the window of another program"
target_at one "$target_x" "$target_y"
# A picture on the way: the hand stays a while before it lets go.
"$hand" drag "$row_x" "$row_y" "$drop_x" "$drop_y" 3000 &
sleep 3.2
shot drag-2-on-the-way
wait $!
sleep 1.5
shot drag-3-dropped
show one
first=$(dropped one)
check "one file arrives, and it is one of ours ($first)" grep -qE "^$files/dragme-(one|two|three)\.txt $" <<< "$first"
if [ -n "$expected" ]; then
    check "it is the one that was dragged" test "$first" = "$expected"
fi
check "the window saw it coming" test "$(lines one over)" -ge 1
check "it may be copied" grep -q "^offered.*copy" "$work/one.txt"
check "it may not be moved" test -z "$(got one | grep '^offered.* move')"
check "the files are where they were" test "$(ls "$files" | wc -l | tr -d ' ')" = 3
used() { grep -q "$(basename "${first% }")" "$data/opened.json" 2>/dev/null; }
check "the program counts it as used" within 5 used
echo "in front now: $("$look" front)"

say "Let go over nothing"
rm -f "$work/one.txt"
"$hand" drag "$row_x" "$row_y" "$drop_x" $((drop_y + 400 < high ? drop_y + 400 : high - 20))
sleep 1.5
check "nothing arrives anywhere" test "$(lines one path)" = 0
away

say "Three files at once"
"$hand" click "$row_x" "$row_y"
if keys 'keystroke "a" using command down' > /dev/null 2>&1; then
    sleep 1
    target_at three "$target_x" "$target_y"
    "$hand" drag "$row_x" "$row_y" "$drop_x" "$drop_y"
    sleep 1.5
    shot drag-4-three
    show three
    check "all three arrive" test "$(dropped three)" = "$files/dragme-one.txt $files/dragme-three.txt $files/dragme-two.txt "
    away
else
    warn "keys cannot be pressed on this machine, so three files at once were not tried"
fi

say "A window that takes no files"
target_at refused "$target_x" "$target_y" nothing
"$hand" drag "$row_x" "$row_y" "$drop_x" "$drop_y"
sleep 1.5
check "gets none" test "$(lines refused path)" = 0
away

say "After all that the window works as before"
target_at again "$target_x" "$target_y"
"$hand" drag "$row_x" "$row_y" "$drop_x" "$drop_y"
sleep 1.5
check "files can be dragged again" test "$(lines again path)" -ge 1
away
check "the program is still running" pgrep -f "$bin" > /dev/null
find "$data" -name '*.log' -exec grep -iE "drag|panick" {} + | tail -n 20

say "Quit"
"$bin" --data-dir "$data" --quit
sleep 2
pkill -f "$bin" 2>/dev/null
rm -rf "$work"
verdict
