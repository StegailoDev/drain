# Helpers for the tests against real servers. Needs Docker, and `drain` in $DRAIN.
# Every test works in a new directory, and removes its own containers.
set -eu
DRAIN=${DRAIN:-target/debug/drain}
DRAIN=$(readlink -f "$DRAIN")
WORK=$(mktemp -d)
export DRAIN_CACHE=${DRAIN_CACHE:-$WORK/cache}
STARTED=""
FAILED=0

cleanup() {
  for c in $STARTED; do docker rm -f -v "$c" >/dev/null 2>&1 || true; done
  rm -rf "${WORK:?}"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

start() { # NAME, arguments of docker run
  name=drain-live-$1-$$
  shift
  STARTED="$STARTED $name"
  docker run -d --name "$name" "$@" >/dev/null
  CONTAINER=$name
}

port() { docker port "$CONTAINER" "$1" | head -1 | sed 's/.*://'; }

until_ok() { # SECONDS COMMAND…
  left=$1
  shift
  until "$@" >/dev/null 2>&1; do
    left=$((left - 1))
    [ "$left" -gt 0 ] || { echo "timed out: $*" >&2; docker logs "$CONTAINER" 2>&1 | tail -5 >&2; exit 1; }
    sleep 1
  done
}

ok() { echo "ok    $LABEL: $1"; }
bad() { echo "FAIL  $LABEL: $1"; FAILED=1; }

works() { # WHAT COMMAND…
  what=$1
  shift
  if "$@" >"$WORK/out" 2>&1; then ok "$what"; else bad "$what"; sed 's/^/      /' "$WORK/out"; fi
}

fails() { # WHAT CODE COMMAND…: the command has to fail with this code
  what=$1 code=$2
  shift 2
  if "$@" --json >"$WORK/out" 2>&1; then bad "$what: did not fail"
  elif grep -q "\"code\":\"$code\"" "$WORK/out"; then ok "$what: $code"
  else bad "$what: not $code"; tail -3 "$WORK/out" | sed 's/^/      /'; fi
}

same() { # WHAT A B
  if [ "$2" = "$3" ] && [ -n "$2" ]; then ok "$1"; else bad "$1"; echo "      $2" | head -c 300; echo; echo "      $3" | head -c 300; echo; fi
}

stored() { "$DRAIN" list "$1" --json | head -1 | sed 's/.*"stored":\([0-9]*\).*/\1/'; }

certificates() { # DIRECTORY: ca.crt, server.crt and server.key for localhost, other.crt
  mkdir -p "$1"
  (
    cd "$1"
    for ca in ca other; do
      openssl req -x509 -newkey rsa:2048 -nodes -days 30 -keyout $ca.key -out $ca.crt -subj "/CN=$ca" \
        -addext basicConstraints=critical,CA:TRUE 2>/dev/null
    done
    openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj /CN=localhost 2>/dev/null
    printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n' >ext
    openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 30 -extfile ext -out server.crt 2>/dev/null
    cat server.crt server.key >server.pem
    chmod 644 ./*
  )
}

finish() { [ "$FAILED" = 0 ] || exit 1; }
