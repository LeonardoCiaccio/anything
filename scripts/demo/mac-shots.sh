#!/bin/bash
# Takes the pictures of Anything on a Mac that the demo video shows: the
# application searching the home folder of scripts/demo/make_corpus.py, one
# picture of the whole screen after every key.
#
#   scripts/demo/mac-shots.sh <Anything.app> <folder for the pictures>
#
# Needs what scripts/mac/window-test.sh needs (the Swift compiler, and the
# permission to press keys in other programs), Python 3 and the network,
# for the packages that write the documents. The CI workflow runs it when
# it is started by hand with "demo" ticked.
set -u

app=$(cd "${1:?the application}" && pwd)
out=${2:?where to put the pictures}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
mac="$here/../mac"
work=$(cd "$(mktemp -d)" && pwd -P)
look="$work/look"
cli="$app/Contents/MacOS/anything-cli"
data="$work/data"
. "$mac/common.sh"

say "The tools"
swiftc -O -o "$look" "$mac/look.swift" || exit 1
python3 -m venv "$work/python" || exit 1
"$work/python/bin/pip" install --quiet python-docx python-pptx openpyxl reportlab pillow || exit 1

say "A home folder to search"
# Under a name that reads well in a picture, where that is allowed.
home=/Users/demo
sudo -n mkdir -p "$home" 2>/dev/null && sudo -n chown "$(id -u)" "$home" 2>/dev/null || home="$work/demo"
"$work/python/bin/python" "$here/make_corpus.py" "$home" || exit 1
"$cli" --data-dir "$data" index "$home" || bad "indexing failed"
"$cli" --data-dir "$data" status
"$cli" --data-dir "$data" search "pastel de nata"

say "Something behind the window"
"$work/python/bin/python" - "$work/desktop.png" <<'PYTHON'
import sys
from PIL import Image, ImageDraw, ImageFilter

# The colours of the icon, as soft patches of light.
picture = Image.new("RGB", (960, 540), (18, 16, 46))
draw = ImageDraw.Draw(picture)
for box, colour in [((-200, -260, 520, 340), (63, 160, 255)), ((480, 180, 1180, 800), (122, 47, 232)),
                    ((260, 330, 620, 640), (79, 91, 240))]:
    draw.ellipse(box, fill=colour)
picture = picture.filter(ImageFilter.GaussianBlur(120)).resize((3840, 2160), Image.BICUBIC)
picture.save(sys.argv[1])
PYTHON
limited 30 osascript -e "tell application \"System Events\" to tell every desktop to set picture to \"$work/desktop.png\"" ||
    warn "the picture behind the windows stays as it is"
sleep 2

say "The application"
# (Nothing of an earlier test in front of it.)
unasked
open -n "$app" --args --data-dir "$data"
check "the window comes up" "$look" wait-shown anything 40
sleep 3

say "The window as large as the screen allows, and what is in it larger with it"
# (The screens of these machines have one dot to the point; larger letters
# are letters of more dots, which the video can go close to.)
screen=$(limited 20 osascript -e 'tell application "Finder" to get bounds of window of desktop' | tr -d ' ')
wide=$(echo "$screen" | cut -d, -f3)
high=$(echo "$screen" | cut -d, -f4)
echo "the screen: ${wide:-?} x ${high:-?}"
if [ "${wide:-0}" -ge 1400 ]; then
    events "set position of window 1 to {110, 44}" || warn "the window stays where it is"
    events "set size of window 1 to {$((wide - 220)), $((high - 150))}" || warn "the window stays as large as it is"
    sleep 1
    # A tenth larger with every press of Command and +.
    for ((i = 10; i < (wide - 220) * 10 / 1180; i++)); do
        keys 'key code 24 using command down'
        sleep 0.3
    done
fi
sleep 1
events "get {position, size} of window 1" | tee "$out/window.txt"
# Where the icon is in the Dock, for the video to go close to it.
limited 20 osascript -e 'tell application "System Events" to tell process "Dock" to get {position, size} of (first UI element of list 1 whose name is "Anything")' |
    tee "$out/dock.txt" || warn "the Dock does not say where the icon is"
state
number=0
# picture <name>: of the whole screen, numbered in the order they are taken.
picture() {
    number=$((number + 1))
    shot "$(printf '%02d' "$number")-$1"
}
# typed <name> <text>: letter by letter, with a picture after each.
typed() {
    local name=$1 text=$2 i
    for ((i = 0; i < ${#text}; i++)); do
        keys "keystroke \"${text:i:1}\"" || bad "a key could not be pressed"
        sleep 0.4
        picture "$name-$((i + 1))"
    done
}
down() { keys 'key code 125'; }
# Back to the search box (Command+A in the list selects all results), and
# empty it.
cleared() {
    keys 'keystroke "l" using command down'
    keys 'keystroke "a" using command down'
    keys 'key code 51'
    sleep 0.5
}
searches() {
    local kind=$1
    picture "$kind-start"
    typed "$kind-budget" budget
    down
    down
    down
    sleep 2.5
    picture "$kind-budget-page"
    cleared
    typed "$kind-receipt" "pastel de nata"
    down
    sleep 3
    picture "$kind-receipt-picture"
    cleared
    typed "$kind-mistake" recieve
    down
    down
    sleep 3
    picture "$kind-mistake-scan"
    cleared
}

say "Searching, in the light appearance"
searches light

say "The icon in the menu bar"
if events "click menu bar item 1 of menu bar 2" >/dev/null 2>&1; then
    sleep 1
    picture menu
    keys 'key code 53'
    sleep 0.5
else
    warn "the menu of the icon in the menu bar could not be opened"
fi

say "Searching, in the dark appearance"
if limited 30 osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to true'; then
    sleep 3
    # (The click on the menu bar may have taken the keys away.)
    open "$app"
    sleep 2
    searches dark
    limited 30 osascript -e 'tell application "System Events" to tell appearance preferences to set dark mode to false'
else
    warn "the appearance could not be changed"
fi

say "What was taken"
"$look" quit "$(pgrep -f "^$app/Contents/MacOS/anything " | head -n 1)" >/dev/null 2>&1
ls -l "$out"
check "there are pictures" test "$(ls "$out" | wc -l)" -gt 20
verdict
