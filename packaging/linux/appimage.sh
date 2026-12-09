#!/bin/sh
# Builds the AppImage for Linux from an existing release build:
#
#   cargo build --release -p anything -p anything-cli
#   packaging/linux/appimage.sh [output-directory]
#
# Writes anything-<version>-linux-<arch>.AppImage and prints its path.
#
# An AppImage is one file: a small program, the runtime, and behind it a
# file system image with the application in it. Started, the runtime mounts
# the image and runs the AppRun it finds there. The image is made with
# mksquashfs (squashfs-tools). The runtime is the one that the AppImage
# project releases (https://github.com/AppImage/type2-runtime); it is
# fetched with curl, kept under target/, and used only if it is the very
# file that is named here by its SHA-256. To use another, name the file in
# ANYTHING_APPIMAGE_RUNTIME.
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
out=${1:-$root/target/dist}
bin=${ANYTHING_BIN_DIR:-$root/target/release}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)
arch=$(uname -m)
name="anything-$version-linux-$arch"

# The release of the runtime, and what its files are. Both were compared
# with the signatures that the release carries, by the key in
# signing-pubkey.asc of that project (570C 77AC EA40 C0F1 B758 902C BF96
# CCA5 6490 F695). For a later release, change all three.
runtime_release=20251108
case "$arch" in
    x86_64) runtime_sha256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d ;;
    aarch64) runtime_sha256=00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444 ;;
    *) runtime_sha256= ;;
esac

command -v mksquashfs >/dev/null 2>&1 || {
    echo "appimage.sh: mksquashfs is not installed (it is in the package squashfs-tools)" >&2
    exit 1
}
for program in anything anything-cli; do
    [ -f "$bin/$program" ] || {
        echo "appimage.sh: there is no $bin/$program; build the programs first" >&2
        exit 1
    }
done

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

is_the_runtime() {
    echo "$runtime_sha256  $1" | sha256sum -c - >/dev/null 2>&1
}

if [ -n "${ANYTHING_APPIMAGE_RUNTIME:-}" ]; then
    runtime=$ANYTHING_APPIMAGE_RUNTIME
    [ -f "$runtime" ] || {
        echo "appimage.sh: there is no $runtime" >&2
        exit 1
    }
else
    [ -n "$runtime_sha256" ] || {
        echo "appimage.sh: no runtime is known for $arch; name one in ANYTHING_APPIMAGE_RUNTIME" >&2
        exit 1
    }
    runtime="$root/target/appimage/runtime-$arch-$runtime_release"
    if ! is_the_runtime "$runtime"; then
        url="https://github.com/AppImage/type2-runtime/releases/download/$runtime_release/runtime-$arch"
        curl -fsSL --retry 3 -o "$stage/runtime" "$url" || {
            echo "appimage.sh: $url could not be fetched" >&2
            exit 1
        }
        is_the_runtime "$stage/runtime" || {
            echo "appimage.sh: what $url gave is not the runtime that is expected:" >&2
            echo "  expected $runtime_sha256" >&2
            echo "  received $(sha256sum "$stage/runtime" | cut -d' ' -f1)" >&2
            exit 1
        }
        mkdir -p "$(dirname "$runtime")"
        mv "$stage/runtime" "$runtime"
    fi
fi

# What the image holds: the programs where a system has them, and at the top
# what the runtime and the desktops look for.
app="$stage/Anything.AppDir"
mkdir -p "$app/usr/bin" "$app/usr/share/applications" "$app/usr/share/doc/anything" "$out"
cp "$bin/anything" "$bin/anything-cli" "$app/usr/bin/"
cp "$root/packaging/linux/AppRun" "$app/AppRun"
chmod 755 "$app/AppRun" "$app/usr/bin/anything" "$app/usr/bin/anything-cli"
# The menu entry, with the version for the programs that manage AppImages.
{
    cat "$root/packaging/linux/anything.desktop"
    echo "X-AppImage-Version=$version"
} > "$app/anything.desktop"
cp "$app/anything.desktop" "$app/usr/share/applications/anything.desktop"
for size in 16 32 48 64 128 256 512; do
    mkdir -p "$app/usr/share/icons/hicolor/${size}x${size}/apps"
    cp "$root/assets/icons/anything-$size.png" "$app/usr/share/icons/hicolor/${size}x${size}/apps/anything.png"
done
cp "$root/assets/icons/anything-256.png" "$app/anything.png"
ln -s anything.png "$app/.DirIcon"
cp "$root/README.md" "$root/LICENSE" "$app/usr/share/doc/anything/"
chmod -R u+rwX,go+rX,go-w "$app"

mksquashfs "$app" "$stage/image.squashfs" \
    -root-owned -noappend -no-xattrs -comp zstd -no-progress >/dev/null

cat "$runtime" "$stage/image.squashfs" > "$out/$name.AppImage"
chmod 755 "$out/$name.AppImage"
echo "$out/$name.AppImage"
