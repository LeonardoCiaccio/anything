#!/bin/sh
# Signs Windows programs (Authenticode), when the environment says with what.
#
#   packaging/windows/sign.sh <program.exe>...   sign the files in place
#   packaging/windows/sign.sh --configured       exit 0 if signing is set up, 1 if not
#
# Without a configuration nothing is signed, and that is not an error: the
# release is then unsigned, as a release without a certificate has to be.
# With a configuration, a file that cannot be signed is an error.
#
# A key in a signing service or on a token — which is where the keys of all
# certificates sold today are — is used through jsign
# (https://ebourg.github.io/jsign/), which knows many of them:
#
#   WINDOWS_SIGNING_STORETYPE   the kind of key store, as jsign names it,
#                               such as TRUSTEDSIGNING, ESIGNER, DIGICERTONE,
#                               AZUREKEYVAULT, AWS, GOOGLECLOUD
#   WINDOWS_SIGNING_KEYSTORE    the store: an endpoint, a vault, a region …
#   WINDOWS_SIGNING_ALIAS       the key or certificate in the store
#   WINDOWS_SIGNING_STOREPASS   the secret that opens the store
#   WINDOWS_SIGNING_CERTFILE    optional: a file with the certificate chain,
#                               for stores that do not hold it
#   JSIGN_JAR                   the jsign jar, unless `jsign` is installed
#
# For Azure Artifact Signing (formerly Trusted Signing), for one:
#   WINDOWS_SIGNING_STORETYPE=TRUSTEDSIGNING
#   WINDOWS_SIGNING_KEYSTORE=weu.codesigning.azure.net     (the endpoint of the account)
#   WINDOWS_SIGNING_ALIAS=<account>/<certificate profile>
#   WINDOWS_SIGNING_STOREPASS='<tenant id>|<client id>|<client secret>'
#
# A certificate with its key in a file (PKCS#12, .pfx or .p12) — one's own
# certificate authority, or a certificate made for trying this out — is used
# through osslsigncode:
#
#   WINDOWS_CERTIFICATE            the file, base64-encoded
#   WINDOWS_CERTIFICATE_PASSWORD   its password
#
# Either way:
#   WINDOWS_SIGNING_TSAURL   the timestamp server (RFC 3161). The default is
#                            DigiCert's; Azure Artifact Signing brings its own.
set -eu

method=none
if [ -n "${WINDOWS_SIGNING_STORETYPE:-}" ]; then
    method=jsign
elif [ -n "${WINDOWS_CERTIFICATE:-}" ]; then
    method=file
fi

if [ "${1:-}" = --configured ]; then
    [ "$method" != none ]
    exit
fi
if [ "$#" -eq 0 ]; then
    sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
fi
if [ "$method" = none ]; then
    echo "sign: no certificate is configured; not signed: $*" >&2
    exit 0
fi

tsa=${WINDOWS_SIGNING_TSAURL:-http://timestamp.digicert.com}
name="Anything"
url="https://github.com/prash-p/anything"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
umask 077

sign_with_jsign() {
    if command -v jsign >/dev/null 2>&1; then
        set -- jsign "$@"
    elif [ -n "${JSIGN_JAR:-}" ]; then
        set -- java -jar "$JSIGN_JAR" "$@"
    else
        echo "sign: jsign is not installed and JSIGN_JAR is not set" >&2
        return 1
    fi
    "$@"
}

for file in "$@"; do
    if [ ! -f "$file" ]; then
        echo "sign: no such file: $file" >&2
        exit 1
    fi
    case "$method" in
        jsign)
            # The secret goes by the name of its variable, not by its value.
            if [ "$WINDOWS_SIGNING_STORETYPE" = TRUSTEDSIGNING ]; then
                sign_with_jsign \
                    --storetype "$WINDOWS_SIGNING_STORETYPE" \
                    --keystore "${WINDOWS_SIGNING_KEYSTORE:?}" \
                    --alias "${WINDOWS_SIGNING_ALIAS:?}" \
                    --storepass env:WINDOWS_SIGNING_STOREPASS \
                    --name "$name" --url "$url" --replace \
                    "$file"
            else
                sign_with_jsign \
                    --storetype "$WINDOWS_SIGNING_STORETYPE" \
                    ${WINDOWS_SIGNING_KEYSTORE:+--keystore "$WINDOWS_SIGNING_KEYSTORE"} \
                    ${WINDOWS_SIGNING_ALIAS:+--alias "$WINDOWS_SIGNING_ALIAS"} \
                    ${WINDOWS_SIGNING_STOREPASS:+--storepass env:WINDOWS_SIGNING_STOREPASS} \
                    ${WINDOWS_SIGNING_CERTFILE:+--certfile "$WINDOWS_SIGNING_CERTFILE"} \
                    --tsaurl "$tsa" --tsmode RFC3161 \
                    --name "$name" --url "$url" --replace \
                    "$file"
            fi
            ;;
        file)
            if [ ! -f "$work/certificate.p12" ]; then
                printf '%s' "$WINDOWS_CERTIFICATE" | base64 -d > "$work/certificate.p12"
                printf '%s' "${WINDOWS_CERTIFICATE_PASSWORD:-}" > "$work/password"
            fi
            rm -f "$work/signed"
            osslsigncode sign \
                -pkcs12 "$work/certificate.p12" -readpass "$work/password" \
                -h sha256 -n "$name" -i "$url" \
                -ts "$tsa" \
                -in "$file" -out "$work/signed" >&2
            # In place, keeping the file's permissions.
            cat "$work/signed" > "$file"
            ;;
    esac
    echo "sign: signed $file" >&2
done
