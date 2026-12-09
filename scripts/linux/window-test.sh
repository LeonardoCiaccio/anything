#!/bin/bash
# Closes the window while the program keeps running, asks for the window
# again, and looks whether it comes back: several times over, once under
# X11 (where the window is hidden and shown again) and once under Wayland
# (where it is closed for real, and the next one is a new window).
#
#   scripts/linux/window-test.sh <folder of the built programs> <folder for screenshots and logs>
#
# Everything happens on screens of its own that nobody sees, with files and
# an index in a folder of its own. Needs:
#   X11:      Xvfb, openbox, xdotool, import (ImageMagick)
#   Wayland:  sway, grim, jq, wtype, wl-copy (wl-clipboard)
# A half that lacks its tools is left out, and said to be.
#
# The Wayland half has a keyboard and something on the clipboard, as a
# desk has: a program that is given the keyboard is told what is on the
# clipboard, and it was what a window that had been closed was still told
# that kept the next windows from coming (see dragout/wayland.rs).
set -u

bin=$(cd "${1:?the folder of the built programs}" && pwd)
out=${2:?where to put screenshots and logs}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
files="$work/home/files"
failures=0
# How often the window is closed and asked for again.
rounds=${ROUNDS:-5}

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
# within <seconds> <command>...: try until it succeeds.
within() {
    local seconds=$1 n=0
    shift
    while ! "$@"; do
        n=$((n + 1))
        [ "$n" -ge $((seconds * 4)) ] && return 1
        sleep 0.25
    done
}

# ours <command>...: run with a home of its own, so that nothing of whoever
# runs this is read or written, and drawn without a graphics card.
ours() {
    HOME="$work/home" XDG_DATA_HOME="$work/xdg-data" XDG_CONFIG_HOME="$work/xdg-config" \
        LIBGL_ALWAYS_SOFTWARE=1 "$@"
}
# A home with three files to find, an index of them, and the answer to
# what closing the window is to do: keep running.
setup() {
    mkdir -p "$files"
    for name in one two three; do echo "looked for, $name" > "$files/findme-$name.txt"; done
    ours "$bin/anything-cli" --data-dir "$work/data-$1" index "$files" > /dev/null 2>&1 || bad "indexing failed"
    echo '{"keep_running":true,"asked_about_closing":true,"hotkey":""}' > "$work/data-$1/background.json"
}
running() { pgrep -f "$bin/anything --data-dir $work/data-$1" > /dev/null; }
# start <x11|wayland>: the program with its window, saying what it does.
start() {
    (
        cd "$work" && ours "$bin/anything" --data-dir "$work/data-$1" --verbose findme \
            > "$out/$1-program.txt" 2>&1
        echo "ended with $?" >> "$out/$1-program.txt"
    ) &
}
# again <x11|wayland>: a second start, which asks the first for its window.
again() { ours "$bin/anything" --data-dir "$work/data-$1" > "$out/$1-second.txt" 2>&1; }
# What must not be in what the program said.
said_nothing_bad() {
    if grep -i "cannot show the window\|cannot create its window\|panicked" "$out/$1-program.txt"; then
        return 1
    fi
}
# quit <x11|wayland>: the program ends when told to, by itself and well.
quit() {
    ours "$bin/anything" --data-dir "$work/data-$1" --quit
    not_running() { ! running "$1"; }
    check "the program ends when told to" within 10 not_running "$1"
    pkill -9 -f "$bin/anything --data-dir $work/data-$1" 2>/dev/null
    ended_well() { grep -q "^ended with 0$" "$out/$1-program.txt"; }
    check "it ends as a program that had no trouble" within 5 ended_well "$1"
}

# --------------------------------------------------------------------- X11

x11() {
    say "X11: a screen, a window manager, the window"
    export DISPLAY=:84
    unset WAYLAND_DISPLAY
    Xvfb "$DISPLAY" -screen 0 1700x900x24 -nolisten tcp > /dev/null 2>&1 &
    local screen=$!
    sleep 1
    openbox > /dev/null 2>&1 &
    local manager=$!
    sleep 0.5
    setup x11
    start x11
    # The window, while it is to be seen.
    shown() { xdotool search --onlyvisible --name '^Anything$' 2>/dev/null | grep -q .; }
    hidden() { ! shown; }
    picture() { import -window root "$out/x11-$1.png" 2>/dev/null || true; }
    # As the cross in the corner does it: the window manager asks the
    # window to close. It is asked with its key for that, which it does
    # not always hear on a machine that is busy: then the key is pressed
    # again.
    close() {
        local try
        for try in 1 2 3; do
            xdotool search --onlyvisible --name '^Anything$' | head -n 1 \
                | xargs -r xdotool windowactivate --sync
            xdotool key alt+F4
            within 4 hidden && return 0
        done
        return 1
    }
    if ! within 30 shown; then
        bad "the window did not come up"
        kill "$manager" "$screen" 2>/dev/null
        return
    fi
    sleep 2
    local round
    for round in $(seq "$rounds"); do
        say "X11: closed and asked for again, round $round"
        check "the window goes" close
        sleep 1
        check "the program keeps running" running x11
        again x11
        check "the window comes back" within 15 shown
        sleep 2
        check "the program is still running" running x11
        check "the window stays" shown
    done
    picture 1-again
    check "the program had nothing to complain of" said_nothing_bad x11
    quit x11
    kill "$manager" "$screen" 2>/dev/null
    wait 2>/dev/null
}

# ----------------------------------------------------------------- Wayland

wayland() {
    say "Wayland: a compositor, a keyboard, a clipboard, the window"
    unset DISPLAY
    export XDG_RUNTIME_DIR="$work/run" WAYLAND_DISPLAY=wayland-1
    mkdir -p "$XDG_RUNTIME_DIR"
    chmod 700 "$XDG_RUNTIME_DIR"
    cat > "$work/sway.conf" <<EOF
output HEADLESS-1 resolution 1700x900 position 0,0
xwayland disable
default_border none
focus_follows_mouse no
EOF
    WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
        sway -c "$work/sway.conf" > "$out/wayland-sway.txt" 2>&1 &
    local compositor=$!
    socket() { [ -S "$XDG_RUNTIME_DIR/wayland-1" ]; }
    if ! within 10 socket; then
        warn "the compositor (sway) did not start here, so nothing was tried under Wayland"
        tail -n 20 "$out/wayland-sway.txt"
        failures=$((failures + 1))
        return
    fi
    SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.* | head -n 1)
    export SWAYSOCK
    # A screen that nobody sees has no keyboard either, and a compositor
    # gives the keyboard to no window then. This one is there for as long
    # as its program waits before it types (an hour, which it is not given).
    wtype -s 3600000 -k a > /dev/null 2>&1 &
    local keyboard=$!
    sleep 0.5
    echo "on the clipboard" | wl-copy
    sleep 0.5
    setup wayland
    start wayland
    # How many windows of the program there are.
    windows() { swaymsg -t get_tree | jq -r '[.. | objects | select(.app_id? == "anything")] | length'; }
    shown() { [ "$(windows)" = 1 ]; }
    gone() { [ "$(windows)" = 0 ]; }
    picture() { grim "$out/wayland-$1.png" 2>/dev/null || true; }
    if ! within 30 shown; then
        bad "the window did not come up under Wayland"
        kill "$keyboard" "$compositor" 2>/dev/null
        return
    fi
    sleep 2
    picture 0-window
    local round
    for round in $(seq "$rounds"); do
        say "Wayland: closed and asked for again, round $round"
        # As the cross in the corner does it: the compositor asks the
        # window to close.
        swaymsg '[app_id="anything"] kill' > /dev/null
        check "the window goes" within 10 gone
        sleep 1
        check "the program keeps running" running wayland
        # Something else is put on the clipboard meanwhile, now and then.
        [ $((round % 2)) = 0 ] && echo "on the clipboard, round $round" | wl-copy
        again wayland
        check "the window comes back" within 15 shown
        # Long enough for the window to be given the keyboard, and told
        # of the clipboard.
        sleep 3
        check "the program is still running" running wayland
        check "the window stays" shown
        running wayland || break
    done
    picture 1-again
    check "the program had nothing to complain of" said_nothing_bad wayland
    quit wayland
    # (What holds the clipboard ends with the compositor.)
    kill "$keyboard" "$compositor" 2>/dev/null
    wait 2>/dev/null
}

# ONLY=x11 or ONLY=wayland tries one of the two.
only=${ONLY:-}
if [ "$only" = wayland ]; then
    :
elif have Xvfb openbox xdotool; then
    x11
else
    warn "nothing was tried under X11"
    failures=$((failures + 1))
fi
if [ "$only" = x11 ]; then
    :
elif have sway jq wtype wl-copy; then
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
