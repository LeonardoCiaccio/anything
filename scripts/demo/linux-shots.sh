#!/bin/bash
# Takes the pictures of Anything on Linux that the demo video shows: the
# program searching the home folder of scripts/demo/make_corpus.py, one
# picture of its window after every key.
#
#   scripts/demo/linux-shots.sh <folder with anything and anything-cli> <the home folder> <folder for the pictures>
#
# The program runs on a screen of its own that nobody sees (Xvfb), at twice
# the size, so that the video can go close. Needs Xvfb, xdotool and
# ImageMagick's import, and Tesseract for the scans.
set -u

bin=$(cd "${1:?folder with the programs}" && pwd)
home=$(cd "${2:?the home folder to search}" && pwd)
out=${3:?where to put the pictures}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
data="$work/data"
screen=:${DEMO_DISPLAY:-87}

"$bin/anything-cli" --data-dir "$data" index "$home" || exit 1
"$bin/anything-cli" --data-dir "$data" status

Xvfb "$screen" -screen 0 2560x1600x24 -nolisten tcp > /dev/null 2>&1 &
xvfb=$!
export DISPLAY=$screen
sleep 2
# (With HOME set, folders in it are shown as ~/…, as for the person whose
# home it is.)
HOME=$home WINIT_X11_SCALE_FACTOR=2 LIBGL_ALWAYS_SOFTWARE=1 \
    "$bin/anything" --data-dir "$data" > "$out/program.txt" 2>&1 &
program=$!
finish() {
    kill "$program" "$xvfb" 2> /dev/null
    rm -rf "${work:?}"
}
trap finish EXIT

window=
for _ in $(seq 60); do
    window=$(xdotool search --name '^Anything$' 2> /dev/null | head -n 1)
    [ -n "$window" ] && break
    sleep 0.5
done
[ -n "$window" ] || { echo "the window did not come up"; exit 1; }
sleep 3
# There is nothing on this screen that manages windows, so the window has
# to be told that the keys are its own.
xdotool windowfocus "$window"
# The pointer out of the way, and a key and its undoing, so that the window
# is drawn again without a row that is pointed at.
xdotool mousemove 2550 1590
xdotool key x BackSpace
sleep 1
eval "$(xdotool getwindowgeometry --shell "$window")"
echo "the window: ${WIDTH}x${HEIGHT} at $X,$Y"

number=0
# picture <name>: of the window, numbered in the order they are taken.
picture() {
    number=$((number + 1))
    import -window root -crop "${WIDTH}x${HEIGHT}+$X+$Y" +repage \
        "$out/$(printf '%02d' "$number")-$1.png"
}
# typed <name> <text>: letter by letter, with a picture after each.
typed() {
    local name=$1 text=$2 i
    for ((i = 0; i < ${#text}; i++)); do
        xdotool type --delay 0 -- "${text:i:1}"
        sleep 0.3
        picture "$name-$((i + 1))"
    done
}
cleared() {
    xdotool key ctrl+a BackSpace
    sleep 0.5
}

picture start
typed budget budget
xdotool key Down Down Down
sleep 2.5
picture budget-page
# From match to match on the page.
for match in 2 3 4 5; do
    xdotool key F3
    sleep 0.8
    picture "budget-match-$match"
done
cleared
typed receipt "pastel de nata"
xdotool key Down
sleep 3
picture receipt-picture
cleared
typed mistake recieve
xdotool key Down Down
sleep 3
picture mistake-scan
cleared
typed filter "northwind type:pdf"
xdotool key Down
sleep 2.5
picture filter-page
cleared
typed phrase '"card readers" -invoice'
cleared
typed wildcard "*.xlsx | *.ods"
cleared
typed date "apollo modified:thisweek"
cleared
picture end
ls "$out" | wc -l
