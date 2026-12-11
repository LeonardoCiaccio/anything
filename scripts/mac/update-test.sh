#!/bin/bash
# Lets an installed Anything on a Mac replace itself by a newer one, from
# the click on "Install and restart" to the new version running, and looks
# at what there is afterwards.
#
#   scripts/mac/update-test.sh <Anything.app> <newer .tar.gz> <its version> <folder for screenshots and logs>
#
# <Anything.app> is a debug build (only those can be pointed at a release
# other than the real one); <newer .tar.gz> is a download as
# packaging/macos/package.sh writes it, of a version higher than that of
# the application. The release is served from this computer over https,
# with a certificate that the system is told to trust for the time of the
# test (which takes the rights of an administrator: sudo without a
# password, as on the CI machines), and is signed with a key made here.
#
# Needs minisign (brew install minisign) and the Swift compiler.
set -u

app=$(cd "${1:?the application}" && pwd)
archive=${2:?the newer download}
version=${3:?its version}
out=${4:?where to put screenshots}
mkdir -p "$out"
out=$(cd "$out" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# The folder by its real name (/private/var/…): the name that programs are
# started under.
work=$(cd "$(mktemp -d)" && pwd -P)
installed="$work/Applications/Anything.app"
bin="$installed/Contents/MacOS/anything"
data="$work/data"
look="$work/look"
. "$here/common.sh"
server=
trusted=

log_file() { find "$data" -name '*.log' | head -n 1; }
# The processes that run the installed program (not this script, and not
# the shell that waits to replace it).
processes() { pgrep -f "^$bin" | tr '\n' ' '; }
finish() {
    [ -n "$server" ] && kill "$server" 2>/dev/null
    pkill -f "^$bin" 2>/dev/null
    if [ -n "$trusted" ]; then
        # (It is good for two days, for a key that goes with this folder.)
        limited 30 sudo -n security remove-trusted-cert -d "$work/server.crt" >/dev/null 2>&1 ||
            limited 30 sudo -n security delete-certificate -c localhost \
                /Library/Keychains/System.keychain >/dev/null 2>&1 ||
            echo "the certificate of the test is still trusted by this computer"
        # (Later systems ask for a password here, in a window that waits.)
        unasked
    fi
    verdict
}
give_up() {
    bad "$*"
    finish
}

say "The tools"
swiftc -O -o "$look" "$here/look.swift" || exit 1
command -v minisign >/dev/null || give_up "minisign is not installed"

say "An installed copy, and something in its index"
mkdir -p "$work/Applications" "$work/files"
cp -R "$app" "$installed"
before=$("$bin" --version)
echo "installed: $before; to be installed: anything $version"
check "the installed version is another one" test "$before" != "anything $version"
echo "The walrus exhibition opens in March." > "$work/files/notes.txt"
"$installed/Contents/MacOS/anything-cli" --data-dir "$data" index "$work/files" || bad "indexing failed"

say "A release, signed, on a server of this computer"
mkdir "$work/release"
cp "$archive" "$work/release/anything-$version-macos-universal.tar.gz"
cat > "$work/server.cnf" <<'EOF'
[req]
distinguished_name = name
x509_extensions = usage
prompt = no
[name]
CN = localhost
[usage]
keyUsage = critical, digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
basicConstraints = critical, CA:false
subjectAltName = DNS:localhost
EOF
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 2 -config "$work/server.cnf" \
    -keyout "$work/server.key" -out "$work/server.crt" 2>/dev/null ||
    give_up "no certificate could be made"
cat > "$work/serve.py" <<'EOF'
import functools, http.server, socketserver, ssl, sys
folder, certificate, key, port_file = sys.argv[1:5]


class Server(http.server.ThreadingHTTPServer):
    # Without asking for the name of this computer, which takes a Mac
    # half a minute when nobody has given it one.
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name = "localhost"
        self.server_port = self.server_address[1]


handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=folder)
server = Server(("127.0.0.1", 0), handler)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(certificate, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
with open(port_file, "w") as file:
    file.write(str(server.server_address[1]))
server.serve_forever()
EOF
python3 "$work/serve.py" "$work/release" "$work/server.crt" "$work/server.key" "$work/port" \
    > "$out/server.txt" 2>&1 &
server=$!
within 60 test -s "$work/port" || give_up "the server did not start"
base="https://localhost:$(cat "$work/port")"
python3 "$root/packaging/release-manifest.py" "$work/release" "$version" "$base" || give_up "no description"
# An Ed25519 key, which is the kind that the program checks. minisign 2
# makes another kind unless it is asked with -E; minisign before that knows
# no other kind, and no -E. Signing needs no such word: the key is named,
# and the signature is of its kind.
minisign -G -E -W -p "$work/key.pub" -s "$work/key.sec" >/dev/null 2>&1 || {
    rm -f "$work/key.pub" "$work/key.sec"
    minisign -G -W -p "$work/key.pub" -s "$work/key.sec" >/dev/null || give_up "no key could be made"
}
# Such a key starts with the two letters of its kind, "Ed", which reads RW.
tail -n 1 "$work/key.pub" | grep -q '^RW' ||
    give_up "$(minisign -v 2>&1 | head -n 1) made a key that is not an Ed25519 key"
minisign -S -W -s "$work/key.sec" -m "$work/release/latest.json" \
    -x "$work/release/latest.json.minisig" -t "anything $version" >/dev/null </dev/null ||
    give_up "the description could not be signed"
sed -n 2p "$work/release/latest.json.minisig" | grep -q '^R[WU]' ||
    give_up "$(minisign -v 2>&1 | head -n 1) made a signature that is not an Ed25519 signature"
cat "$work/release/latest.json"
check "the server answers" curl -fsS --cacert "$work/server.crt" -o /dev/null "$base/latest.json"

say "The system is told to trust the server"
sudo -n security authorizationdb write com.apple.trust-settings.admin allow >/dev/null 2>&1
if limited 60 sudo -n security add-trusted-cert -d -r trustRoot -p ssl \
    -k /Library/Keychains/System.keychain "$work/server.crt"; then
    trusted=yes
    ok "trusted"
else
    give_up "this computer could not be told to trust the certificate of the test"
fi

say "The installed copy is started and hears of the release"
ANYTHING_TRY_UPDATE_FEED="$base/latest.json" ANYTHING_TRY_UPDATE_KEY="$work/key.pub" \
    "$bin" --data-dir "$data" > "$out/old-version.txt" 2>&1 &
check "the window comes up" "$look" wait-shown anything 40
old=$(processes)
echo "process: $old"
heard() { grep -q "updates: version $version is available" "$(log_file)"; }
if ! within 40 heard; then
    grep "updates" "$(log_file)"
    shot update-not-offered
    give_up "the release was not offered"
fi
ok "version $version is offered"
grep "updates:" "$(log_file)"
sleep 2
shot 21-offered

say "The click"
if ! press "Install and restart"; then
    contents
    shot update-not-clicked
    give_up "the button could not be pressed on this machine"
fi
ok "pressed"

say "The old version ends, the new one is put in its place and started"
replaced() {
    local now
    now=$(processes)
    [ -n "$now" ] && [ "$now" != "$old" ] && [ "$("$bin" --version 2>/dev/null)" = "anything $version" ]
}
if within 90 replaced; then
    ok "another process runs from the same place: $(processes)"
else
    echo "processes: $(processes)"
    cat "$data/updates/install.log" 2>/dev/null
    shot update-not-replaced
    bad "the new version did not start"
fi
check "the program in that place is the new version" test "$("$bin" --version)" = "anything $version"
check "and the command line tool with it" \
    test "$("$installed/Contents/MacOS/anything-cli" --version)" = "anything-cli $version"
check "the application says the same of itself" \
    test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$installed/Contents/Info.plist")" = "$version"
check "its signature holds" codesign --verify --deep --strict "$installed"
check "nothing of the old one is left next to it" test "$(ls "$work/Applications")" = "Anything.app"
check "the window of the new version comes up" "$look" wait-shown anything 40
sleep 3
check "one copy runs" test "$(copies "^$bin")" = 1
# Started the way the Finder starts applications, the system knows it as one.
launchctl list | grep -i "application.$id" | sed 's/^/   known to the system as: /' ||
    echo "   (started as a program, not as an application)"
check "it was started with the index of the old one" \
    test -n "$(pgrep -f "^$bin.*--data-dir $data")"
check "its icon is in the menu bar" in_menu_bar
state
shot 22-updated
find "$data" -maxdepth 1 -type f | sed 's/^/   /'
cat "$data/update.json" 2>/dev/null
echo
check "the index is the same" grep -q "notes.txt" \
    <<<"$("$installed/Contents/MacOS/anything-cli" --data-dir "$data" search walrus)"

say "What the programs wrote down"
grep -i "updat\|panic\|version" "$(log_file)" | tail -n 40
check "nothing went badly wrong" test -z "$(grep -i "panic" "$(log_file)")"
"$look" quit "$(processes | cut -d' ' -f1)" >/dev/null 2>&1
gone() { [ -z "$(processes)" ]; }
check "asked to quit, the new version ends" within 20 gone
finish
