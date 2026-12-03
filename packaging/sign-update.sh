#!/bin/sh
# Signs the description of a release, so that the Anything that is already
# installed believes it.
#
#   packaging/sign-update.sh <latest.json>
#   packaging/sign-update.sh --check        only say whether it could be done
#
# The secret key (the contents of a minisign secret key file) is taken from
# the environment variable UPDATE_SIGNING_KEY; if the key has a password,
# from UPDATE_SIGNING_KEY_PASSWORD. The signature is written next to the
# description, as <latest.json>.minisig, and checked against the public keys
# in packaging/update-key.pub, which are the ones the programs are built
# with: it has to be the signature of one of them.
#
# Key and public key belong together:
#   neither   the description stays unsigned; programs built this way only
#             announce new versions
#   both      the description is signed
#   only one  an error: either the programs would believe nothing, or the
#             signature would be of no use to them
#
# Needs minisign (https://jedisct1.github.io/minisign/).
set -eu

root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
manifest=${1:?the description to sign}
public="$root/packaging/update-key.pub"

# The keys in the file, one to a line, without the remarks around them.
public_keys() {
    grep -v -e '^[[:space:]]*#' -e '^[[:space:]]*$' -e '^untrusted comment:' "$public" 2>/dev/null |
        tr -d ' \t\r' || true
}

has_public=no
if [ -n "$(public_keys)" ]; then
    has_public=yes
fi
has_secret=no
if [ -n "${UPDATE_SIGNING_KEY:-}" ]; then
    has_secret=yes
fi

case "$has_public$has_secret" in
    nono)
        echo "sign-update: no update key; the description of the release stays unsigned" >&2
        exit 0 ;;
    yesno)
        echo "sign-update: packaging/update-key.pub holds a key, but UPDATE_SIGNING_KEY is not set." >&2
        echo "sign-update: programs built from this source would not believe the release." >&2
        exit 1 ;;
    noyes)
        echo "sign-update: UPDATE_SIGNING_KEY is set, but packaging/update-key.pub holds no key." >&2
        echo "sign-update: programs built from this source could not check the signature." >&2
        exit 1 ;;
esac
if [ "$manifest" = --check ]; then
    echo "sign-update: the description of the release will be signed" >&2
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 077
printf '%s\n' "$UPDATE_SIGNING_KEY" > "$work/key"

comment="anything $(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' "$manifest" | head -n 1)"
rm -f "$manifest.minisig"
if [ -n "${UPDATE_SIGNING_KEY_PASSWORD:-}" ]; then
    printf '%s\n' "$UPDATE_SIGNING_KEY_PASSWORD" |
        minisign -S -s "$work/key" -m "$manifest" -x "$manifest.minisig" -t "$comment" >/dev/null
else
    # A key with a password and no password given: fail, do not ask.
    minisign -S -W -s "$work/key" -m "$manifest" -x "$manifest.minisig" -t "$comment" \
        >/dev/null </dev/null
fi
# With a key that the programs hold, and in the form they accept.
for key in $(public_keys); do
    if minisign -V -H -P "$key" -m "$manifest" -x "$manifest.minisig" >&2 2>/dev/null; then
        echo "$manifest.minisig"
        exit 0
    fi
done
echo "sign-update: UPDATE_SIGNING_KEY is not the secret half of a key in packaging/update-key.pub." >&2
rm -f "$manifest.minisig"
exit 1
