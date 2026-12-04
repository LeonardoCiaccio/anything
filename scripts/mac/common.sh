# What the tests of the application on a Mac have in common. Read by the
# scripts next to it, which set
#   out   the folder for screenshots and logs
#   look  where the compiled look.swift is
# before they use any of this.

id=io.github.prash-p.anything
failures=0

say() { printf '\n== %s\n' "$*"; }
ok() { echo "ok: $*"; }
bad() {
    echo "::error::$*"
    failures=$((failures + 1))
}
warn() { echo "::warning::$*"; }
# check <what should be so> <command>...
check() {
    local what=$1
    shift
    if "$@"; then ok "$what"; else bad "not so: $what"; fi
}
shot() { screencapture -x "$out/$1.png" 2>/dev/null || echo "(no screenshot $1)"; }
# Run a command, but not for longer than so many seconds.
limited() {
    local seconds=$1
    shift
    perl -e 'alarm shift; exec @ARGV' "$seconds" "$@"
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
front() { "$look" front | cut -d' ' -f1; }
# copies <pattern for pgrep -f>: how many copies of a program run. The
# processes that one of them started itself (it reads documents in
# processes of their own) are not copies.
copies() {
    local all pid parent n=0
    all=" $(pgrep -f "$1" | tr '\n' ' ')"
    for pid in $all; do
        parent=$(ps -o ppid= -p "$pid" | tr -d ' ')
        case "$all" in
            *" $parent "*) ;;
            *) n=$((n + 1)) ;;
        esac
    done
    echo "$n"
}
state() {
    "$look" list anything | sed 's/^/   window: /'
    echo "   in front: $("$look" front)"
}

# What follows asks the system about the application the way a screen
# reader does, and presses things the same way. That takes a permission
# (Accessibility, for the program that runs this script), which the CI
# machines have.
events() {
    limited 30 osascript -e "tell application \"System Events\" to tell (first process whose bundle identifier is \"$id\") to $1"
}
# keys <what to press, in AppleScript>: goes to the program in front.
keys() { limited 20 osascript -e "tell application \"System Events\" to $1"; }
# The icon in the menu bar. Up to macOS 15 it is a window of the program
# on a level of its own; later systems draw it elsewhere, and it can only
# be asked for.
in_menu_bar() {
    "$look" menu-bar anything && return 0
    local items
    items=$(events "count of menu bar items of menu bar 2" 2>/dev/null) || return 1
    [ "${items:-0}" -ge 1 ]
}
press_once() {
    limited 60 osascript - "$1" <<EOF
on run arguments
    set wanted to item 1 of arguments
    tell application "System Events" to tell (first process whose bundle identifier is "$id")
        set everything to entire contents of window 1
        repeat with element in everything
            set called to ""
            try
                set called to name of element as text
            end try
            if called is not wanted then
                try
                    set called to description of element as text
                end try
            end if
            if called is wanted then
                click element
                return "pressed"
            end if
        end repeat
    end tell
    return "nothing is called that"
end run
EOF
}
# press <what is written on it>: a button, a tab, a tick box of the window.
# The window says what is in it only once it has been asked, so the first
# answer may be an empty one.
press() {
    local answer attempt
    for attempt in 1 2 3 4; do
        answer=$(press_once "$1" 2>&1)
        [ "$answer" = pressed ] && return 0
        sleep 1.5
    done
    echo "   pressing \"$1\": $answer"
    return 1
}
# Everything in the window, for when something was not found.
contents() {
    limited 60 osascript <<EOF 2>&1 | head -c 6000
tell application "System Events" to tell (first process whose bundle identifier is "$id")
    set everything to entire contents of window 1
    set found to "windows: " & (count of windows) & ", in the first: " & (count of everything) & linefeed
    repeat with element in everything
        set said to ""
        try
            set said to said & (role of element as text)
        on error problem
            set said to said & "(" & problem & ")"
        end try
        try
            set said to said & " name=\"" & (name of element as text) & "\""
        end try
        try
            set said to said & " description=\"" & (description of element as text) & "\""
        end try
        try
            set said to said & " value=\"" & (value of element as text) & "\""
        end try
        try
            set place to position of element
            set said to said & " at " & (item 1 of place) & "," & (item 2 of place)
        end try
        set found to found & said & linefeed
    end repeat
    return found
end tell
EOF
}
# A question of the system about its security that nobody answered stays
# on the screen, in front of everything that comes after: say no to it.
unasked() {
    limited 20 osascript -e 'tell application "System Events" to tell process "SecurityAgent"
        repeat while (count of windows) > 0
            click button "Cancel" of window 1
            delay 0.5
        end repeat
    end tell' > /dev/null 2>&1
}
# The last lines of a test: says how it went, and ends with that.
verdict() {
    echo
    if [ "$failures" -gt 0 ]; then
        echo "$failures things were not as they should be"
        exit 1
    fi
    echo "everything was as it should be"
    exit 0
}
