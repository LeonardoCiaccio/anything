#!/bin/bash
# Drags files out of the window the way a hand does, into windows of other
# programs, and looks at what arrives there. Once under X11 (where the
# program speaks the drag protocol itself) and once under Wayland (where the
# compositor carries the drag).
#
#   scripts/drag/linux-test.sh <folder of the built programs> <folder for screenshots and logs>
#
# Everything happens on screens of its own that nobody sees, with files and
# an index in a folder of its own. Needs:
#   X11:      Xvfb, openbox, xdotool, xwininfo, Python 3 with GTK 3 and Qt 5
#             (python3-gi, gir1.2-gtk-3.0, python3-pyqt5), import (ImageMagick)
#   Wayland:  sway, grim, jq, cargo (for the hand in virtual-pointer/)
# A half that lacks its tools is left out, and said to be.
set -u

bin=$(cd "${1:?the folder of the built programs}" && pwd)
out=${2:?where to put screenshots and logs}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
files="$work/home/files"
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
have() {
    local tool
    for tool in "$@"; do
        command -v "$tool" >/dev/null || {
            echo "   (there is no $tool here)"
            return 1
        }
    done
}
# The Python of the system, which is the one that the toolkits are made for.
python=
for candidate in /usr/bin/python3 /usr/bin/python3.12 python3; do
    if "$candidate" -c 'import gi, PyQt5' 2>/dev/null; then
        python=$candidate
        break
    fi
done

# What a drop target wrote down: got <name>, lines <name> <first word>.
got() { cat "$work/$1.txt" 2>/dev/null; }
lines() { got "$1" | grep -c "^$2" || true; }
# The files that were dropped, as paths, in order.
dropped() { got "$1" | sed -n 's|^uri file://||p' | sort | tr '\n' ' '; }
show() { got "$1" | sort | uniq -c | sed 's/^/   /'; }
fresh() { rm -f "$work/$1.txt"; }
running() { pgrep -f "$bin/anything --data-dir $work" > /dev/null; }
stop() { pkill -f "$bin/anything --data-dir $work" 2>/dev/null; pkill -f "drop_target_.*$work" 2>/dev/null; }

# ours <command>...: run with a home of its own, so that nothing of whoever
# runs this is read or written, and drawn without a graphics card.
ours() {
    HOME="$work/home" XDG_DATA_HOME="$work/xdg-data" XDG_CONFIG_HOME="$work/xdg-config" \
        LIBGL_ALWAYS_SOFTWARE=1 "$@"
}
# A home with three files to find, and an index of them.
setup() {
    mkdir -p "$files"
    for name in one two three; do echo "dragged out, $name" > "$files/dragme-$name.txt"; done
    ours "$bin/anything-cli" --data-dir "$work/data-$1" index "$files" > /dev/null 2>&1 || bad "indexing failed"
}
# What the program remembers of files that were used.
used() { cat "$work/data-$1/opened.json" 2>/dev/null; }

# --------------------------------------------------------------------- X11

x11() {
    say "X11: a screen, a window manager, the window"
    export DISPLAY=:83
    unset WAYLAND_DISPLAY
    Xvfb "$DISPLAY" -screen 0 1700x900x24 -nolisten tcp > /dev/null 2>&1 &
    local screen=$!
    sleep 1
    openbox > /dev/null 2>&1 &
    local manager=$!
    sleep 0.5
    setup x11
    (cd "$work" && WINIT_X11_SCALE_FACTOR=1 ours "$bin/anything" --data-dir "$work/data-x11" dragme-one \
        > "$out/x11-program.txt" 2>&1) &
    # The window as it is shown, not as it is made: on a slow machine there
    # are seconds between the two, and a window moved before it is shown is
    # put somewhere else by the window manager afterwards.
    local window= n
    for n in $(seq 60); do
        window=$(xdotool search --onlyvisible --name '^Anything$' 2>/dev/null | head -n 1)
        [ -n "$window" ] && break
        sleep 0.5
    done
    if [ -z "$window" ]; then
        bad "the window did not come up"
        kill "$manager" "$screen" 2>/dev/null
        return
    fi
    sleep 2
    xdotool windowmove "$window" 0 0
    xdotool windowsize "$window" 1000 700
    sleep 1
    # Where the contents of the window are on the screen.
    local x y
    x=$(xwininfo -id "$window" | awk '/Absolute upper-left X/ {print $4}')
    y=$(xwininfo -id "$window" | awk '/Absolute upper-left Y/ {print $4}')
    # The first line of the list, and the box to type in.
    local row_x=$((x + 200)) row_y=$((y + ROW)) box_x=$((x + 300)) box_y=$((y + 30))
    # Where the windows to drop on come up, and the middle of them.
    local target_x=1250 target_y=150
    local drop_x=$((target_x + 150)) drop_y=$((target_y + 150))
    picture() { import -window root "$out/x11-$1.png" 2>/dev/null || true; }
    # hand <to x> <to y> [how many steps]: press on the first line, go there, let go.
    hand() {
        local steps=${3:-25} i
        xdotool mousemove "$row_x" "$row_y"
        sleep 0.3
        xdotool mousedown 1
        sleep 0.15
        for i in $(seq 1 "$steps"); do
            xdotool mousemove $((row_x + ($1 - row_x) * i / steps)) $((row_y + ($2 - row_y) * i / steps))
            sleep 0.03
        done
        sleep 0.4
        ${BEFORE_LETTING_GO:-true}
        xdotool mouseup 1
        sleep 1.5
    }
    # target <gtk|qt> <name> [nothing]: a window to drop on.
    target() {
        fresh "$2"
        "$python" "$here/drop_target_$1.py" "$work/$2.txt" "$target_x" "$target_y" ${3:-} > /dev/null 2>&1 &
        sleep 2.5
    }
    away() {
        pkill -f "drop_target_.*$work" 2>/dev/null
        sleep 0.5
    }
    # look_for <words>: type them into the box in place of what is there.
    look_for() {
        xdotool mousemove "$box_x" "$box_y" click 1
        sleep 0.3
        xdotool key --delay 60 ctrl+a
        xdotool type --delay 40 -- "$1"
        sleep 1.5
    }
    picture 1-window

    say "X11: one file, dropped on a window made with GTK"
    target gtk one
    hand "$drop_x" "$drop_y"
    picture 2-dropped
    show one
    check "the file arrives, and only that one" test "$(dropped one)" = "$files/dragme-one.txt "
    check "it is to be copied" grep -q "^action copy" "$work/one.txt"
    check "the window saw it coming" test "$(lines one over)" -ge 1
    check "the file is where it was" test -f "$files/dragme-one.txt"
    check "the program counts it as used" grep -q "dragme-one.txt" <<< "$(used x11)"

    say "X11: let go over nothing"
    fresh one
    hand 1100 800
    check "nothing arrives anywhere" test "$(lines one uri)" = 0

    say "X11: Escape on the way"
    fresh one
    BEFORE_LETTING_GO="xdotool key Escape" hand "$drop_x" "$drop_y"
    show one
    check "nothing is dropped" test "$(lines one uri)" = 0

    say "X11: a quick flick"
    fresh one
    hand "$drop_x" "$drop_y" 3
    check "the file arrives" test "$(dropped one)" = "$files/dragme-one.txt "
    away

    say "X11: three files at once"
    look_for dragme
    # Into the list, and all of it.
    xdotool mousemove "$row_x" "$row_y" click 1
    sleep 0.3
    xdotool key --delay 60 ctrl+a
    sleep 0.5
    target gtk three
    hand "$drop_x" "$drop_y"
    picture 3-three
    show three
    check "all three arrive" test "$(dropped three)" = "$files/dragme-one.txt $files/dragme-three.txt $files/dragme-two.txt "
    away

    say "X11: a file that is not among the chosen ones goes alone"
    target gtk alone
    xdotool mousemove "$row_x" "$row_y" click 1
    sleep 0.3
    # The second line is chosen; the first is dragged.
    xdotool key Down
    sleep 0.3
    hand "$drop_x" "$drop_y"
    show alone
    check "one file arrives" test "$(lines alone uri)" = 1
    away

    say "X11: dropped on a window made with Qt"
    target qt qt
    hand "$drop_x" "$drop_y"
    show qt
    check "one file arrives" test "$(lines qt uri)" = 1
    check "it is one of ours" grep -q "^uri file://$files/dragme-" "$work/qt.txt"
    away

    say "X11: a window that takes no files"
    target gtk refused nothing
    hand "$drop_x" "$drop_y"
    check "gets none" test "$(lines refused uri)" = 0
    away

    say "X11: after all that the window works as before"
    target gtk again
    hand "$drop_x" "$drop_y"
    check "a file can be dragged again" test "$(lines again uri)" = 1
    check "the program is still running" running
    if grep -i "panicked" "$out/x11-program.txt"; then bad "the program said it panicked"; fi

    stop
    kill "$manager" "$screen" 2>/dev/null
    wait 2>/dev/null
}

# ----------------------------------------------------------------- Wayland

wayland() {
    say "Wayland: the hand"
    local hand="$here/virtual-pointer/target/release/virtual-pointer"
    (cd "$here/virtual-pointer" && cargo build --release --quiet) || {
        bad "the hand for Wayland did not build"
        return
    }

    say "Wayland: a compositor, the window"
    unset DISPLAY
    export XDG_RUNTIME_DIR="$work/run" WAYLAND_DISPLAY=wayland-1
    mkdir -p "$XDG_RUNTIME_DIR"
    chmod 700 "$XDG_RUNTIME_DIR"
    local wide=1700 high=900
    cat > "$work/sway.conf" <<EOF
output HEADLESS-1 resolution ${wide}x${high} position 0,0
xwayland disable
default_border none
focus_follows_mouse no
EOF
    WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
        sway -c "$work/sway.conf" > "$out/wayland-sway.txt" 2>&1 &
    local compositor=$! n
    for n in $(seq 40); do
        [ -S "$XDG_RUNTIME_DIR/wayland-1" ] && break
        sleep 0.25
    done
    if [ ! -S "$XDG_RUNTIME_DIR/wayland-1" ]; then
        warn "the compositor (sway) did not start here, so nothing was tried under Wayland"
        tail -n 20 "$out/wayland-sway.txt"
        return
    fi
    SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.* | head -n 1)
    export SWAYSOCK
    setup wayland
    # Closing the window, further down, is to leave the program running.
    echo '{"keep_running":true,"asked_about_closing":true,"hotkey":""}' > "$work/data-wayland/background.json"
    (cd "$work" && ours "$bin/anything" --data-dir "$work/data-wayland" dragme-one \
        > "$out/wayland-program.txt" 2>&1) &
    # rect <name or app id>: where a window is, as RX RY RW RH.
    rect() {
        RX=
        eval "$(swaymsg -t get_tree | jq -r --arg n "$1" \
            '[.. | objects | select((.name? == $n) or (.app_id? == $n))] | .[0].rect
             | "RX=\(.x) RY=\(.y) RW=\(.width) RH=\(.height)"' 2>/dev/null)"
        [ -n "$RX" ] && [ "$RX" != null ]
    }
    for n in $(seq 60); do
        rect Anything && break
        sleep 0.5
    done
    if ! rect Anything; then
        bad "the window did not come up under Wayland"
        swaymsg -t get_tree | jq -r '.. | objects | select(.name? != null) | .name' | head -n 20
        kill "$compositor" 2>/dev/null
        return
    fi
    sleep 2
    picture() { grim "$out/wayland-$1.png" 2>/dev/null || true; }
    # target <name> [nothing]: a window to drop on, next to ours.
    target() {
        fresh "$1"
        GDK_BACKEND=wayland "$python" "$here/drop_target_gtk.py" "$work/$1.txt" 0 0 ${2:-} > /dev/null 2>&1 &
        local n
        for n in $(seq 40); do
            rect DropTarget && break
            sleep 0.25
        done
        sleep 1.5
    }
    away() {
        pkill -f "drop_target_.*$work" 2>/dev/null
        sleep 1
    }
    # drag_to <x> <y>: from the first line of the list to there.
    drag_to() {
        rect Anything
        local from_x=$((RX + 200)) from_y=$((RY + ROW))
        "$hand" "$wide" "$high" move "$from_x" "$from_y" wait 300 down wait 150 \
            glide "$1" "$2" 25 30 wait 400 ${MIDWAY:-} up wait 300
        sleep 1.5
    }

    say "Wayland: one file, dropped on a window made with GTK"
    target one
    if ! rect DropTarget; then
        bad "the window to drop on did not come up"
    else
        local drop_x=$((RX + RW / 2)) drop_y=$((RY + RH / 2))
        picture 1-windows
        drag_to "$drop_x" "$drop_y"
        picture 2-dropped
        show one
        check "the file arrives, and only that one" test "$(dropped one)" = "$files/dragme-one.txt "
        check "it is to be copied" grep -q "^action copy" "$work/one.txt"
        check "the file is where it was" test -f "$files/dragme-one.txt"
        check "the program counts it as used" grep -q "dragme-one.txt" <<< "$(used wayland)"

        say "Wayland: let go over our own window"
        fresh one
        rect Anything
        drag_to $((RX + RW / 2)) $((RY + RH - 60))
        check "nothing arrives anywhere" test "$(lines one uri)" = 0

        say "Wayland: and once more, which shows that the button was let go of"
        rect DropTarget
        drag_to "$drop_x" "$drop_y"
        check "the file arrives again" test "$(dropped one)" = "$files/dragme-one.txt "
    fi
    away

    say "Wayland: a window that takes no files"
    target refused nothing
    if rect DropTarget; then
        drag_to $((RX + RW / 2)) $((RY + RH / 2))
        check "gets none" test "$(lines refused uri)" = 0
    fi
    away

    # Under Wayland a window that is closed is gone, and the next one is a
    # new window: what listens for the press that begins a drag has to
    # know the new one.
    say "Wayland: the window closed and asked for again"
    swaymsg '[app_id="anything"] kill' > /dev/null
    for n in $(seq 40); do
        rect Anything || break
        sleep 0.25
    done
    sleep 1
    check "the program keeps running without its window" running
    ours "$bin/anything" --data-dir "$work/data-wayland" dragme-one > /dev/null 2>&1
    for n in $(seq 60); do
        rect Anything && break
        sleep 0.5
    done
    if ! rect Anything; then
        bad "the window did not come back"
    else
        sleep 2
        target again
        if rect DropTarget; then
            drag_to $((RX + RW / 2)) $((RY + RH / 2))
            picture 3-again
            show again
            check "a file is dragged out of the new window" test "$(dropped again)" = "$files/dragme-one.txt "
        else
            bad "the window to drop on did not come up"
        fi
        away
    fi
    check "the program is still running" running
    if grep -i "panicked" "$out/wayland-program.txt"; then bad "the program said it panicked"; fi

    stop
    kill "$compositor" 2>/dev/null
    wait 2>/dev/null
}

# Where the first line of the list is, from the top of the window's contents.
ROW=${ROW:-113}

if [ -z "$python" ]; then
    warn "no Python with GTK 3 and Qt 5 here (python3-gi, gir1.2-gtk-3.0, python3-pyqt5): there is nothing to drop on"
    exit 1
fi
# ONLY=x11 or ONLY=wayland tries one of the two.
only=${ONLY:-}
if [ "$only" = wayland ]; then
    :
elif have Xvfb openbox xdotool xwininfo; then
    x11
else
    warn "nothing was tried under X11"
    failures=$((failures + 1))
fi
if [ "$only" = x11 ]; then
    :
elif have sway jq cargo; then
    wayland
else
    warn "nothing was tried under Wayland"
    failures=$((failures + 1))
fi
rm -rf "$work"

echo
if [ "$failures" -gt 0 ]; then
    echo "$failures things were not as they should be"
    exit 1
fi
echo "everything was as it should be"
