#!/bin/bash
# Takes the pictures of Anything on Linux that the demo video shows: the
# program searching the home folder of scripts/demo/make_corpus.py, one
# picture of its window after every key.
#
#   scripts/demo/linux-shots.sh <folder with anything and anything-cli> <the home folder> <folder for the pictures>
#
# The program runs on a screen of its own that nobody sees (Xvfb), at twice
# the size, so that the video can go close. Needs Xvfb, openbox, xdotool
# and ImageMagick's import, Tesseract for the scans, and PCManFM, the file
# manager that files are dragged into at the end.
set -u

bin=$(cd "${1:?folder with the programs}" && pwd)
home=$(cd "${2:?the home folder to search}" && pwd)
out=${3:?where to put the pictures}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
data="$work/data"
screen=:${DEMO_DISPLAY:-87}
# The folder the files are dragged into, made only for that, and not
# where the program searches: what arrives there would change the list.
folder="$work/For the accountant"

"$bin/anything-cli" --data-dir "$data" index "$home" || exit 1
"$bin/anything-cli" --data-dir "$data" status

# Room for the window, and for another one beside it.
Xvfb "$screen" -screen 0 3840x2160x24 -nolisten tcp > /dev/null 2>&1 &
xvfb=$!
export DISPLAY=$screen
sleep 2
# A window manager, for the drag between two windows; without frames
# around the windows, as the video draws its own.
cat > "$work/openbox.xml" <<'EOF'
<?xml version="1.0"?>
<openbox_config xmlns="http://openbox.org/3.4/rc">
  <applications><application class="*"><decor>no</decor></application></applications>
</openbox_config>
EOF
openbox --config-file "$work/openbox.xml" > /dev/null 2>&1 &
manager=$!
sleep 1
# What a result is opened with: nothing, so that no other program comes up
# on the screen. (The program says so to xdg-open.)
mkdir -p "$work/bin"
printf '#!/bin/sh\nexit 0\n' > "$work/bin/xdg-open"
chmod +x "$work/bin/xdg-open"
# (With HOME set, folders in it are shown as ~/…, as for the person whose
# home it is.) What the programs keep for themselves (a cache of shaders,
# the settings of the file manager, its thumbnails) goes elsewhere: written
# into the home that is searched, it would be indexed while the pictures
# are taken, the list would be searched again and come in another order.
export XDG_CACHE_HOME="$work/cache" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/share"
HOME=$home PATH="$work/bin:$PATH" WINIT_X11_SCALE_FACTOR=2 LIBGL_ALWAYS_SOFTWARE=1 \
    "$bin/anything" --data-dir "$data" > "$out/program.txt" 2>&1 &
program=$!
files=
finish() {
    kill "$program" "$xvfb" "$manager" $files 2> /dev/null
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
xdotool windowmove "$window" 0 0
xdotool windowactivate "$window" 2> /dev/null || xdotool windowfocus "$window"
# The pointer out of the way, and a key and its undoing, so that the window
# is drawn again without a row that is pointed at.
away() { xdotool mousemove 3830 2150; }
away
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
# Back to the search box (Ctrl+A in the list selects all results), and
# empty it.
cleared() {
    xdotool key ctrl+l ctrl+a BackSpace
    sleep 0.5
}
down() {
    xdotool key "${1:-Down}"
    sleep 0.4
}
# row <n>: where the name of the n-th result is, on the screen.
row() { echo $((X + 300)) $((Y + 226 + (${1} - 1) * 100)); }

# The first searches after a start read parts of the index for the first
# time. A few others before the ones that are photographed, as for
# anybody who has had the program open a while (too short to be
# remembered as recent searches).
for word in notes plan travel; do
    xdotool type --delay 40 "$word"
    sleep 0.8
    cleared
done
picture start
typed budget budget
down
down
down
sleep 2.1
picture budget-page
# From match to match on the page.
for match in 2 3 4 5; do
    xdotool key F3
    sleep 0.8
    picture "budget-match-$match"
done
cleared
picture blank-receipt
typed receipt "pastel de nata"
down
sleep 2.6
picture receipt-picture
cleared
picture blank-mistake
typed mistake recieve
down
down
sleep 2.6
picture mistake-scan
cleared
picture blank-filter
typed filter "northwind type:pdf"
down
sleep 2.1
picture filter-page
cleared
typed phrase '"card readers" -invoice'
cleared
typed wildcard "*.xlsx | *.ods"
cleared
typed date "apollo modified:thisweek"
cleared

# What is opened comes first: of two names that match as well as each
# other, the second is opened, and is the first the next time.
picture blank-rank
typed rank report
down
down
sleep 1.5
picture rank-chosen
xdotool key Return
sleep 1.5
cleared
picture blank-again
typed again report
sleep 1
picture again-shown
cleared

# Several results at once, chosen as in a file manager, and what can be
# done with all of them.
picture blank-several
typed several budget
sleep 1
read -r x y <<< "$(row 1)"
xdotool mousemove "$x" "$y" click 1
sleep 0.4
for n in 3 7; do
    read -r x y <<< "$(row "$n")"
    xdotool keydown ctrl mousemove "$x" "$y" click 1 keyup ctrl
    sleep 0.4
done
away
sleep 1
picture several-chosen
read -r x y <<< "$(row 3)"
xdotool mousemove "$x" "$y" click 3
sleep 1
picture several-menu
xdotool key Escape
away
sleep 0.5
xdotool key ctrl+c
sleep 0.6
picture several-copied
sleep 3

# The same three dragged into a folder, in a file manager beside the
# window. (Copied, they were used: the list would be in another order if
# it were searched for again, so they stay selected as they are.)
mkdir -p "$folder"
cp "$home/Documents/Finance/Expenses March.ods" "$folder/"
HOME=$home GDK_SCALE=2 GTK_THEME=Adwaita:dark NO_AT_BRIDGE=1 \
    pcmanfm --new-win "$folder" > "$out/pcmanfm.txt" 2>&1 &
files=$!
manager_window=
for _ in $(seq 40); do
    manager_window=$(xdotool search --name '^For the accountant$' 2> /dev/null | head -n 1)
    [ -n "$manager_window" ] && break
    sleep 0.5
done
[ -n "$manager_window" ] || { echo "the file manager did not come up"; exit 1; }
FX=2480 FY=220 FW=1240 FH=1000
xdotool windowmove "$manager_window" "$FX" "$FY"
xdotool windowsize "$manager_window" "$FW" "$FH"
sleep 1.5
xdotool windowactivate "$window" 2> /dev/null || xdotool windowfocus "$window"
away
sleep 0.5
# Both windows in one picture of the screen, cut in two.
both() {
    number=$((number + 1))
    import -window root "$work/screen.png"
    convert "$work/screen.png" -crop "${WIDTH}x${HEIGHT}+$X+$Y" +repage \
        "$out/$(printf '%02d' "$number")-drag-$1.png"
    convert "$work/screen.png" -crop "${FW}x${FH}+$FX+$FY" +repage \
        "$out/$(printf '%02d' "$number")-files-$1.png"
}
both 1
# Pressed on one of them, and taken across to the folder.
read -r x y <<< "$(row 3)"
to_x=$((FX + 620)) to_y=$((FY + 560))
echo "dragged from $x,$y to $to_x,$to_y; the file manager at $FX,$FY, ${FW}x$FH" | tee "$out/drag.txt"
xdotool mousemove "$x" "$y"
sleep 0.3
xdotool mousedown 1
sleep 0.15
steps=30
for i in $(seq 1 "$steps"); do
    xdotool mousemove $((x + (to_x - x) * i / steps)) $((y + (to_y - y) * i / steps))
    sleep 0.03
done
sleep 0.6
both 2
xdotool mouseup 1
sleep 2.5
away
sleep 0.5
both 3
ls "$folder"
xdotool windowactivate "$window" 2> /dev/null || xdotool windowfocus "$window"
sleep 0.5
cleared

# Recent searches, one of them saved, and searched for again.
picture blank-recent
xdotool key Up
sleep 1
picture recent
for _ in 1 2 3 4; do down; done
sleep 0.4
picture recent-chosen
xdotool key ctrl+d
sleep 0.8
picture recent-saved
xdotool key Return
sleep 2
picture recent-again
cleared
picture end
ls "$out" | wc -l
