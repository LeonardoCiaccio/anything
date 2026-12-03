#!/bin/sh
# Signs programs and application bundles for macOS, and has Apple notarize
# them, when the environment says with what. Runs on a Mac.
#
#   packaging/macos/sign.sh <program or bundle>...      sign in place
#   packaging/macos/sign.sh --notarize <bundle or .dmg> have Apple check it
#   packaging/macos/sign.sh --configured                exit 0 if a certificate is set up
#   packaging/macos/sign.sh --notary-configured         exit 0 if notarizing is set up
#
# Without a certificate everything is signed "ad hoc": a signature that
# names nobody. Programs for Apple's processors do not run without at
# least that. Such a release is one that macOS refuses to open the first
# time; the README says how it is opened all the same.
#
# With a "Developer ID Application" certificate (from a membership in the
# Apple Developer Program) and notarization, the downloads open without
# that:
#
#   MACOS_CERTIFICATE            the certificate with its key, as a .p12
#                                file, base64-encoded
#   MACOS_CERTIFICATE_PASSWORD   the password of that file
#   MACOS_SIGN_IDENTITY          optional: the name of the certificate, if
#                                the file holds more than one
#                                ("Developer ID Application: … (TEAMID)");
#                                alone, without MACOS_CERTIFICATE, it names
#                                a certificate that is in a keychain already
#
#   MACOS_NOTARY_KEY             a key for the App Store Connect API (.p8),
#                                base64-encoded
#   MACOS_NOTARY_KEY_ID          its key id
#   MACOS_NOTARY_ISSUER          the issuer id of the team
#
# A certificate that Apple did not issue (one made for trying this out) is
# used the same way; only notarizing is not possible with it.
set -eu

have_certificate=false
if [ -n "${MACOS_CERTIFICATE:-}" ] || [ -n "${MACOS_SIGN_IDENTITY:-}" ]; then
    have_certificate=true
fi
have_notary=false
if [ -n "${MACOS_NOTARY_KEY:-}" ]; then
    have_notary=true
fi

case "${1:-}" in
    --configured)
        [ "$have_certificate" = true ]
        exit
        ;;
    --notary-configured)
        [ "$have_notary" = true ]
        exit
        ;;
    "")
        sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//' >&2
        exit 2
        ;;
esac

work=$(mktemp -d)
keychain=
keychains_before=
cleanup() {
    if [ -n "$keychain" ]; then
        # The list of keychains as it was, and the one made here gone.
        if [ -n "$keychains_before" ]; then
            printf '%s\n' "$keychains_before" | tr '\n' '\0' \
                | xargs -0 security list-keychains -d user -s >/dev/null 2>&1 || true
        fi
        security delete-keychain "$keychain" >/dev/null 2>&1 || true
    fi
    rm -rf "${work:?}"
}
trap cleanup EXIT
umask 077

if [ "$1" = --notarize ]; then
    target=${2:?what to notarize}
    if [ "$have_notary" != true ]; then
        echo "sign: notarizing is not configured; not notarized: $target" >&2
        exit 0
    fi
    printf '%s' "$MACOS_NOTARY_KEY" | base64 -D > "$work/key.p8"
    case "$target" in
        *.dmg) upload=$target ;;
        *)
            # Bundles are sent as an archive.
            upload="$work/upload.zip"
            ditto -c -k --keepParent "$target" "$upload"
            ;;
    esac
    xcrun notarytool submit "$upload" \
        --key "$work/key.p8" \
        --key-id "${MACOS_NOTARY_KEY_ID:?}" \
        --issuer "${MACOS_NOTARY_ISSUER:?}" \
        --wait >&2
    # Attached to the download, so that it opens without asking Apple.
    xcrun stapler staple "$target" >&2
    echo "sign: notarized $target" >&2
    exit 0
fi

identity=-
if [ -n "${MACOS_CERTIFICATE:-}" ]; then
    # A keychain of its own for the time of signing, so that nothing is
    # left on the computer and nothing has to be asked.
    keychain="$work/signing.keychain-db"
    password=$(uuidgen)
    printf '%s' "$MACOS_CERTIFICATE" | base64 -D > "$work/certificate.p12"
    security create-keychain -p "$password" "$keychain"
    security set-keychain-settings -lut 3600 "$keychain"
    security unlock-keychain -p "$password" "$keychain"
    security import "$work/certificate.p12" -k "$keychain" \
        -P "${MACOS_CERTIFICATE_PASSWORD:-}" -T /usr/bin/codesign >/dev/null
    security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
    # Searched along with the keychains that are there already.
    keychains_before=$(security list-keychains -d user | sed 's/^ *"\(.*\)"$/\1/')
    { printf '%s\n' "$keychain"; printf '%s\n' "$keychains_before"; } | tr '\n' '\0' \
        | xargs -0 security list-keychains -d user -s
    identity=${MACOS_SIGN_IDENTITY:-}
    if [ -z "$identity" ]; then
        # The certificate in the file, by its fingerprint. (Also one that
        # this computer has no reason to trust: it is named, not judged.)
        identity=$(security find-identity -p codesigning "$keychain" \
            | sed -n 's/^ *1) \([0-9A-F]\{40\}\) .*/\1/p' | head -n 1)
    fi
    if [ -z "$identity" ]; then
        echo "sign: the certificate file holds no certificate for signing programs" >&2
        exit 1
    fi
elif [ -n "${MACOS_SIGN_IDENTITY:-}" ]; then
    identity=$MACOS_SIGN_IDENTITY
fi

for target in "$@"; do
    if [ ! -e "$target" ]; then
        echo "sign: no such file: $target" >&2
        exit 1
    fi
    if [ "$identity" = - ]; then
        codesign --force --sign - "$target"
        echo "sign: signed without a name (no certificate is configured): $target" >&2
    else
        # The hardened runtime and a timestamp are what notarizing asks for.
        codesign --force --options runtime --timestamp \
            ${keychain:+--keychain "$keychain"} --sign "$identity" "$target"
        echo "sign: signed $target" >&2
    fi
done
