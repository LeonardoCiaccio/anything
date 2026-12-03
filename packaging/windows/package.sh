#!/bin/sh
# Builds the Windows downloads from existing executables:
#
#   packaging/windows/package.sh <folder with anything.exe and anything-cli.exe> [output-directory]
#
# Writes anything-<version>-windows-x64.zip (portable) and
# anything-<version>-windows-x64-setup.exe (installer). Needs `zip` and
# `makensis` (NSIS 3); runs on Linux as well as on Windows.
#
# When a certificate is configured (see sign.sh), the programs, the
# uninstaller and the installer are signed with it.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
bin=$(CDPATH= cd -- "${1:?folder with the executables}" && pwd)
out=${2:-$root/target/dist}
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
name="anything-$version-windows-x64"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name"
cp "$bin/anything.exe" "$bin/anything-cli.exe" "$stage/$name/"
cp "$root/README.md" "$root/LICENSE" "$stage/$name/"
sign="$root/packaging/windows/sign.sh"
"$sign" "$stage/$name/anything.exe" "$stage/$name/anything-cli.exe"
rm -f "$out/$name.zip"
(cd "$stage" && zip -q -r -9 "$out/$name.zip" "$name")
echo "$out/$name.zip"

# makensis resolves relative paths in the script against its own folder.
if "$sign" --configured; then
    signing="-DSIGN=$sign"
else
    signing="-DUNSIGNED"
fi
(cd "$root/packaging/windows" && makensis -V2 -NOCD \
    "-DVERSION=$version" \
    "-DBIN_DIR=$stage/$name" \
    "-DOUT_FILE=$out/$name-setup.exe" \
    "$signing" \
    installer.nsi)
"$sign" "$out/$name-setup.exe"
echo "$out/$name-setup.exe"
