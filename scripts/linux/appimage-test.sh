#!/bin/bash
# Starts an AppImage of Anything the way its user does, and looks at what
# is in it, what it does, and what it takes itself for.
#
#   scripts/linux/appimage-test.sh <AppImage> <folder for what the programs said>
#
# <AppImage> is what packaging/linux/appimage.sh writes. Everything happens
# with a home, files, an index and a folder for temporary files of its own.
# The image is started both ways that an AppImage starts: mounted, which
# takes FUSE and is left out, and said to be, where this computer has none;
# and unpacking itself, as it does for its user in such a place. No window
# is looked at (scripts/drag does that): the program is started the way it
# is when its user signs in, in the background, which takes no screen.
set -u

image=$(readlink -f "${1:?the AppImage}")
out=${2:?where to put what the programs said}
mkdir -p "$out"
out=$(cd "$out" && pwd)
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
work=$(mktemp -d)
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
# within <seconds> <command>...: try until it succeeds.
within() {
    local seconds=$1 n=0
    shift
    until "$@"; do
        n=$((n + 1))
        [ "$n" -ge "$((seconds * 5))" ] && return 1
        sleep 0.2
    done
}
# ours <command>...: run with a home of its own, so that nothing of whoever
# runs this is read or written, and without a screen.
ours() {
    env -u DISPLAY -u WAYLAND_DISPLAY HOME="$work/home" XDG_DATA_HOME="$work/xdg-data" \
        XDG_CONFIG_HOME="$work/xdg-config" TMPDIR="$work/tmp" "$@"
}
# The processes that run the program from the image, whichever way the
# image was started.
processes() { pgrep -f "^$work/tmp/[^ ]*/usr/bin/anything --data-dir $data" | tr '\n' ' '; }
stopped() { [ -z "$(processes)" ]; }
finish() {
    pkill -f "^$work/tmp/[^ ]*/usr/bin/anything " 2>/dev/null
    rm -rf "$work"
    echo
    if [ "$failures" -gt 0 ]; then
        echo "$failures things were not as they should be"
        exit 1
    fi
    echo "all is as it should be"
    exit 0
}

mkdir -p "$work/home/Applications" "$work/home/bin" "$work/tmp" "$work/files"
copy="$work/home/Applications/Anything.AppImage"
cp "$image" "$copy"
chmod 755 "$copy"
ln -s "$copy" "$work/home/bin/anything-cli"
echo "The walrus exhibition opens in March." > "$work/files/notes.txt"

say "What is in the image"
(cd "$work" && ours "$copy" --appimage-extract > /dev/null 2>&1) || bad "the image could not be unpacked"
inside="$work/squashfs-root"
for file in AppRun usr/bin/anything usr/bin/anything-cli; do
    check "$file is there, to be run" test -x "$inside/$file"
done
for file in anything.desktop anything.png usr/share/applications/anything.desktop \
    usr/share/icons/hicolor/256x256/apps/anything.png usr/share/doc/anything/LICENSE; do
    check "$file is there" test -f "$inside/$file"
done
check "the icon for file managers is the icon" test "$(readlink "$inside/.DirIcon")" = anything.png
check "the menu entry names the version" grep -qx "X-AppImage-Version=$version" "$inside/anything.desktop"
if command -v desktop-file-validate > /dev/null; then
    check "the menu entry is one" desktop-file-validate "$inside/anything.desktop"
fi
check "no libraries came along" test -z "$(find "$inside" -name '*.so*' | head -n 1)"
rm -rf "$inside"

# way <mounted|unpacked>: start the image that way and look.
way() {
    local how=$1 unpacked=false
    data="$work/data-$how"
    if [ "$how" = unpacked ]; then
        export APPIMAGE_EXTRACT_AND_RUN=1
        unpacked=true
    else
        unset APPIMAGE_EXTRACT_AND_RUN
    fi

    say "$how: both programs say which version they are"
    check "the application" test "$(ours "$copy" --version)" = "anything $version"
    check "the command line tool, through a link by its name" \
        test "$(ours "$work/home/bin/anything-cli" --version)" = "anything-cli $version"

    say "$how: the command line tool indexes and finds"
    ours "$work/home/bin/anything-cli" --data-dir "$data" index "$work/files" \
        > "$out/$how-index.txt" 2>&1 || bad "indexing failed"
    check "a word in a file is found" grep -q "notes.txt" \
        <<< "$(ours "$work/home/bin/anything-cli" --data-dir "$data" search walrus 2>&1)"

    say "$how: the application, started in the background"
    (cd "$work" && ours "$copy" --data-dir "$data" --background --verbose \
        > "$out/$how-program.txt" 2>&1) &
    took_note() { grep -q "updates: installed as" "$out/$how-program.txt"; }
    if ! within 60 took_note; then
        cat "$out/$how-program.txt"
        bad "the application did not start"
        return
    fi
    grep "updates: installed as" "$out/$how-program.txt" | sed 's/^/   /'
    check "it takes itself for this image, to be replaced where it is" \
        grep -qF "installed as AppImage(Image { path: \"$copy\", unpacked: $unpacked })" \
        "$out/$how-program.txt"
    local program
    program=$(processes | cut -d' ' -f1)
    check "it runs" test -n "$program"

    # A document arrives: the program reads it in a process of its own,
    # which stands for every program that it starts.
    cp "$root/crates/anything-core/tests/fixtures/sample.docx" "$work/files/arrived-$how.docx"
    local child="" n
    for n in $(seq 400); do
        child=$(pgrep -P "${program:-0}" | head -n 1)
        [ -n "$child" ] && break
        sleep 0.05
    done
    if [ -n "$child" ] && [ -r "/proc/$child/environ" ]; then
        check "what it starts is not told about the image" test -z \
            "$(tr '\0' '\n' < "/proc/$child/environ" | grep -E '^(APPIMAGE|APPDIR|ARGV0|OWD)=')"
        check "nor given a hold on where the image is mounted" test -z \
            "$(find "/proc/$child/fd" -lname "$work/tmp/*" 2> /dev/null)"
    else
        warn "$how: no process that the application started was seen"
    fi
    found() { ours "$work/home/bin/anything-cli" --data-dir "$data" search "arrived-$how" 2>&1 | grep -q "arrived-$how.docx"; }
    check "and the document is found" within 30 found

    say "$how: a second start reaches the first, and stops it"
    check "asked to quit" ours "$copy" --data-dir "$data" --quit
    check "the application ends" within 30 stopped
    if [ "$how" = mounted ]; then
        unmounted() { let_go && [ -z "$(find "$work/tmp" -maxdepth 1 -name '.mount_*')" ]; }
        check "and nothing stays mounted" within 20 unmounted
    fi
}

# Is this a computer on which an image can be mounted? An image that is
# asked to mount itself and no more stays until it is stopped, and then
# leaves the folder that it was mounted on, empty.
(cd "$work" && ours "$copy" --appimage-mount > "$work/mounted.txt" 2> "$out/mount.txt") &
mounting=$!
answered() { [ -s "$work/mounted.txt" ] || ! kill -0 "$mounting" 2> /dev/null; }
within 20 answered
tried=$(head -n 1 "$work/mounted.txt")
can_mount=false
[ -x "$tried/AppRun" ] && can_mount=true
pkill -f "^$copy --appimage-mount" 2> /dev/null
wait "$mounting" 2> /dev/null
let_go() { ! grep -qF " $work/tmp/" /proc/mounts; }
within 20 let_go || bad "what was mounted to see whether it can be stays mounted"
case "$tried" in "$work/tmp/".mount_*) rmdir "$tried" 2> /dev/null ;; esac
if $can_mount; then
    way mounted
else
    say "mounted: left out"
    sed 's/^/   /' "$out/mount.txt"
    echo "   (an image cannot be mounted on this computer)"
fi
way unpacked
finish
