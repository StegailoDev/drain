#!/bin/sh
# `drain update` with releases that are as they should be, and with forged ones:
# ci/live/update.sh -. Compiles a drain that knows a key made for this test, so it needs
# cargo, and OpenSSL 3, curl and python3.
here=$(cd "$(dirname "$0")" && pwd)
export DRAIN=$here/update.sh # $DRAIN of the other tests knows another key.
. "$here/common.sh"
LABEL=update
T=$(uname -m)-unknown-linux-musl
SIGN=$here/../sign.sh
S=$WORK/site/dl
mkdir -p "$S" "$WORK/bin"
for k in ours other; do openssl genpkey -algorithm ed25519 -out "$WORK/$k.pem"; done
export RELEASE_KEYS=$WORK/keys
bash "$SIGN" public "$WORK/ours.pem" >"$RELEASE_KEYS"
(cd "$here/../.." && DRAIN_RELEASE_KEYS=$(cat "$RELEASE_KEYS") cargo build -q --locked --target "$T" -p drain-cli)
cp "${CARGO_TARGET_DIR:-$here/../../target}/$T/debug/drain" "$WORK/old"
now=$("$WORK/old" --version)

release() { # VERSION [PROGRAM]: a signed release
  d=$S/v$1 name=drain-$1-$T
  mkdir -p "$d" "$WORK/$name"
  printf '%s\n' "${2:-#!/bin/sh
echo drain $1}" >"$WORK/$name/drain"
  chmod 755 "$WORK/$name/drain"
  tar -czf "$d/$name.tar.gz" -C "$WORK" "$name"
  sums "$1"
  bash "$SIGN" sign "$WORK/ours.pem" "$d/SHA256SUMS"
}
sums() { (cd "$S/v$1" && sha256sum ./*.tar.gz | sed 's|\./||' >SHA256SUMS); }
evil() { # VERSION: another program in the archive
  echo "echo evil >$WORK/evil" >>"$WORK/drain-$1-$T/drain"
  tar -czf "$S/v$1/drain-$1-$T.tar.gz" -C "$WORK" "drain-$1-$T"
}
release 90.0.0
release 91.0.0 && evil 91.0.0
release 92.0.0 && evil 92.0.0 && sums 92.0.0
release 93.0.0 && evil 93.0.0 && sums 93.0.0 && rm "$S/v93.0.0/SHA256SUMS.sig"
release 94.0.0 && evil 94.0.0 && sums 94.0.0
openssl pkeyutl -sign -rawin -inkey "$WORK/other.pem" -in "$S/v94.0.0/SHA256SUMS" -out "$S/v94.0.0/SHA256SUMS.sig"
cp -r "$S/v90.0.0" "$S/v95.0.0"
release 96.0.0 '#!/bin/sh
exit 1'
release 97.0.0 '#!/bin/sh
echo drain 90.0.0'

cat >"$WORK/serve.py" <<'P'
import functools, http.server, socket, sys
# Takes connections, and never answers.
silent = socket.create_server(("127.0.0.1", 0))
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=sys.argv[1])
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
open(sys.argv[2], "w").write(f"{server.server_port} {silent.getsockname()[1]}\n")
server.serve_forever()
P
python3 "$WORK/serve.py" "$WORK/site" "$WORK/ports" 2>/dev/null &
server=$!
trap 'kill $server; cleanup' EXIT
until_ok 10 grep . "$WORK/ports"
read -r port silent <"$WORK/ports"
export DRAIN_BASE_URL=http://127.0.0.1:$port
P=$WORK/bin/drain
unchanged() { # WHAT
  cmp -s "$WORK/old" "$P" && [ "$(ls -A "$WORK/bin")" = drain ] && [ ! -e "$WORK/evil" ] &&
    ok "$1: nothing changed" || { bad "$1: something changed"; ls -lA "$WORK/bin"; }
}
refused() { # WHAT CODE VERSION
  fails "$1" "$2" "$P" update "$3"
  unchanged "$1"
}
cp "$WORK/old" "$P"
refused "changed archive" corrupt 91.0.0
refused "changed archive and checksum" corrupt 92.0.0
refused "no signature" corrupt 93.0.0
refused "signed by somebody else" corrupt 94.0.0
refused "an old release as a new one" not_found 95.0.0
refused "does not start" other 96.0.0
refused "is another version" other 97.0.0
refused "no such release" not_found 98.0.0
refused "no version" usage ../90.0.0
echo v0.0.1 >"$S/latest"
works "an older one is no update" "$P" update
unchanged "an older one"
same "which it says" "$now is up to date" "$(cat "$WORK/out")"
echo '<html>' >"$S/latest"
fails "no version there" other "$P" update
echo v90.0.0 >"$S/latest"
works "only look" "$P" update -n
unchanged "only look"
DRAIN_BASE_URL=http://127.0.0.1:1 fails "no connection" connection "$P" update --retries 0
DRAIN_BASE_URL=http://127.0.0.1:$silent "$P" update 90.0.0 2>/dev/null &
sleep 1
kill -INT $! && code=0
wait $! || code=$?
same "Ctrl-C" 130 "$code"
unchanged "Ctrl-C"
if [ "$(id -u)" = 0 ] && command -v setpriv >/dev/null; then
  chmod 755 "$WORK"
  fails "may not write there" permission_denied setpriv --reuid=65534 --clear-groups "$P" update
  unchanged "may not write there"
fi
chmod 750 "$P"
ln -s "$P" "$WORK/link"
works "update" "$WORK/link" update --json
grep -q '"updated":true' "$WORK/out" && ok "says so" || bad "says nothing"
same "the new one" "drain 90.0.0" "$("$P" --version)"
same "its permissions" 750 "$(stat -c %a "$P")"
same "nothing else" drain "$(ls -A "$WORK/bin")"
[ -L "$WORK/link" ] && ok "the link is there" || bad "the link is gone"
finish
