#!/bin/sh
# Writes the text for the page of a release to standard output:
#
#   packaging/release-notes.sh <version>
#
# What is new is the part of CHANGELOG.md about that version; the rest is
# packaging/release-notes.md, and a word about the warning that Windows
# shows when no certificate is configured (see windows/sign.sh).
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
version=${1:?the version}

new=$(awk -v version="$version" '
    /^## / { on = ($2 == version); next }
    on' "$root/CHANGELOG.md")
if [ -z "$new" ]; then
    echo "release-notes: CHANGELOG.md says nothing about version $version" >&2
    exit 1
fi

echo "## What is new"
echo "$new"
echo
cat "$root/packaging/release-notes.md"
if ! "$root/packaging/windows/sign.sh" --configured; then
    cat <<'NOTE'

The Windows programs of this release are not code-signed, so Windows may
show a "Windows protected your PC" notice the first time: choose **More
info**, then **Run anyway**.
NOTE
fi
