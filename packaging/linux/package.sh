#!/bin/sh
# Builds the Linux release archive from an existing release build:
#
#   cargo build --release -p anything -p anything-cli
#   packaging/linux/package.sh [output-directory]
#
# Writes anything-<version>-linux-<arch>.tar.gz and prints its path.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
out=${1:-$root/target/dist}
bin=${ANYTHING_BIN_DIR:-$root/target/release}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
arch=$(uname -m)
name="anything-$version-linux-$arch"

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name/icons" "$out"
cp "$bin/anything" "$bin/anything-cli" "$stage/$name/"
cp "$root/packaging/linux/anything.desktop" "$root/packaging/linux/install.sh" "$stage/$name/"
cp "$root"/assets/icons/anything-*.png "$stage/$name/icons/"
cp "$root/README.md" "$root/LICENSE" "$stage/$name/"
chmod 755 "$stage/$name/anything" "$stage/$name/anything-cli" "$stage/$name/install.sh"

tar -C "$stage" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
